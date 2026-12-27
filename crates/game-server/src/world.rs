//! World editor (SPEC S4, Part 1 Fig 4): admins place, change and delete the entities that stand in
//! a realm's town. Writes go to the realm's current primary (so they follow a failover) and each
//! change writes an audit row in the same transaction, in that realm's `audit_log`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use common::api::{EditEntityRequest, Sourced, SpawnEntityRequest, WorldEntity};
use common::auth::Role;
use common::error::{AppError, constraint};
use common::extract::AuthUser;
use common::map::town;
use common::static_data::{entity_template, npc_role};
use common::world_msg::EntityView;
use sqlx::PgPool;

use crate::realms::validate_character_name;
use crate::state::AppState;
use crate::tick::Entity;

/// SELECT list of [`WorldEntity`] (without the spawner's nickname).
const ENTITY_SQL: &str =
    "SELECT e.entity_id, e.template_id, coalesce(e.name, t.name), t.kind, e.pos_x, e.pos_y, e.level,
        e.npc_role, e.spawned_by, to_char(e.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')
   FROM world_entity e JOIN entity_template t USING (template_id)";

/// Row type of [`ENTITY_SQL`].
type EntityRow = (
    i64,
    i32,
    String,
    String,
    i32,
    i32,
    i32,
    Option<String>,
    Option<i64>,
    String,
);

/// Turns rows into [`WorldEntity`]s, looking up spawner nicknames on the regional replica.
///
/// **Inputs:** `st`; `rows`. **Output:** the entities (`system` when not spawned by an admin).
async fn with_names(st: &AppState, rows: Vec<EntityRow>) -> Vec<WorldEntity> {
    let mut ids: Vec<i64> = rows.iter().filter_map(|r| r.8).collect();
    ids.sort_unstable();
    ids.dedup();
    let names: Vec<(i64, String)> = sqlx::query_as(
        "SELECT account_id, nickname FROM account_profile WHERE account_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&st.profile_replica)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|r| {
            let spawned_by_name = match r.8 {
                None => "system".to_string(),
                Some(id) => names
                    .iter()
                    .find(|n| n.0 == id)
                    .map(|n| n.1.clone())
                    .unwrap_or_else(|| format!("account {id}")),
            };
            WorldEntity {
                entity_id: r.0,
                template_id: r.1,
                name: r.2,
                kind: r.3,
                x: r.4,
                y: r.5,
                level: r.6,
                npc_role: r.7,
                spawned_by: r.8,
                spawned_by_name,
                updated: r.9,
            }
        })
        .collect()
}

/// A row of [`town_entities`]: id, template, name, x, y, level, NPC role.
type TownRow = (i64, i32, String, i32, i32, i32, Option<String>);

/// Reads everything that stands in a realm's town, for the 2D world.
///
/// **Inputs:** `pool` – realm primary. **Output:** the entities, by id. **Errors:** database errors.
pub async fn town_entities(pool: &PgPool) -> Result<Vec<Entity>, AppError> {
    let rows: Vec<TownRow> = sqlx::query_as(
        "SELECT e.entity_id, e.template_id, coalesce(e.name, t.name), e.pos_x, e.pos_y, e.level,
                e.npc_role
           FROM world_entity e JOIN entity_template t USING (template_id) ORDER BY e.entity_id",
    )
    .fetch_all(pool)
    .await?;
    let entity = |(entity_id, template_id, name, x, y, level, npc_role)| Entity {
        view: EntityView {
            entity_id,
            template_id,
            name,
            x,
            y,
            level,
        },
        npc_role,
    };
    Ok(rows.into_iter().map(entity).collect())
}

/// Loads one entity.
///
/// **Inputs:** `st`, `pool` – realm primary; `id`. **Output:** the entity.
/// **Errors:** 404 unknown id.
async fn load_entity(st: &AppState, pool: &PgPool, id: i64) -> Result<WorldEntity, AppError> {
    let sql = format!("{ENTITY_SQL} WHERE e.entity_id = $1");
    let row: Option<EntityRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let row = row.ok_or_else(|| AppError::NotFound(format!("entity {id} not found")))?;
    Ok(with_names(st, vec![row]).await.remove(0))
}

/// Checks what an admin wants to set; whatever isn't set is fine.
///
/// **Inputs:** `kind` – of the entity; `place`; `name` – trimmed, empty for the template's;
/// `level`; `role`. **Output:** `Ok(())`. **Errors:** 400 with the reason.
fn validate(
    kind: &str,
    place: Option<(i32, i32)>,
    name: Option<&str>,
    level: Option<i32>,
    role: Option<&str>,
) -> Result<(), AppError> {
    if let Some((x, y)) = place
        && !town().can_build(x, y)
    {
        return Err(AppError::BadRequest(format!(
            "nothing can be placed at {x}, {y}"
        )));
    }
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        validate_character_name(name).map_err(|_| {
            AppError::BadRequest("a name must be 2–20 letters, digits, spaces, ' or -".into())
        })?;
    }
    if let Some(l) = level
        && !(1..=99).contains(&l)
    {
        return Err(AppError::BadRequest("level must be 1–99".into()));
    }
    match role {
        Some(_) if kind != "npc" => Err(AppError::BadRequest("only NPCs have a role".into())),
        Some(r) if npc_role(r).is_none() => {
            Err(AppError::BadRequest(format!("unknown NPC role {r}")))
        }
        _ => Ok(()),
    }
}

/// Explains a database error of a write that puts an entity on a tile.
///
/// **Inputs:** `e`; `place` – the tile. **Output:** 409 if something stands there, else `e`.
fn taken(e: sqlx::Error, (x, y): (i32, i32)) -> AppError {
    match constraint(&e).as_deref() {
        Some("world_entity_place") => {
            AppError::Conflict(format!("something already stands at {x}, {y}"))
        }
        _ => AppError::Db(e),
    }
}

/// Writes a row in the realm's audit log inside `tx`.
///
/// **Inputs:** `tx`, `actor`, `action`, `entity`, `detail`. **Output:** none.
/// **Errors:** database errors.
async fn audit(
    tx: &mut sqlx::PgConnection,
    actor: i64,
    action: &str,
    entity: i64,
    detail: String,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, $2, $3, $4)",
    )
    .bind(actor)
    .bind(action)
    .bind(entity)
    .bind(detail)
    .execute(tx)
    .await?;
    Ok(())
}

/// `GET /admin/realms/{realm}/entities`: the realm's entities, newest change first (max 200).
///
/// **Inputs:** realm id; bearer token (admin). **Output:** entities with the source node.
/// **Errors:** 403; 404 realm.
pub async fn list(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
) -> Result<Json<Sourced<Vec<WorldEntity>>>, AppError> {
    user.require(Role::Admin)?;
    let primary = st.realm(&realm)?.primary();
    let sql = format!("{ENTITY_SQL} ORDER BY e.updated_at DESC, e.entity_id DESC LIMIT 200");
    let rows: Vec<EntityRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_all(&primary.pool)
        .await?;
    let data = with_names(&st, rows).await;
    Ok(Json(Sourced {
        source: primary.name,
        data,
    }))
}

/// `POST /admin/realms/{realm}/entities`: places an entity made from a template on a free tile.
///
/// **Inputs:** realm id; JSON [`SpawnEntityRequest`]; bearer token (admin).
/// **Output:** 201 with the entity. **Errors:** 400 unknown template, blocked tile, bad name, level
/// or role; 403; 404; 409 something already stands there.
pub async fn spawn(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
    Json(req): Json<SpawnEntityRequest>,
) -> Result<(StatusCode, Json<Sourced<WorldEntity>>), AppError> {
    user.require(Role::Admin)?;
    let template = entity_template(req.template_id)
        .ok_or_else(|| AppError::BadRequest(format!("unknown template {}", req.template_id)))?;
    let level = req.level.unwrap_or(template.base_level);
    let role = req.npc_role.as_deref().or(template.npc_role);
    let name = req.name.as_deref().unwrap_or_default().trim();
    let place = (req.x, req.y);
    validate(template.kind, Some(place), Some(name), Some(level), role)?;
    let realm = st.realm(&realm)?;
    let primary = realm.primary();
    let mut tx = primary.pool.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO world_entity (template_id, name, pos_x, pos_y, level, npc_role, spawned_by)
         VALUES ($1, nullif($2, ''), $3, $4, $5, $6, $7) RETURNING entity_id",
    )
    .bind(template.id)
    .bind(name)
    .bind(req.x)
    .bind(req.y)
    .bind(level)
    .bind(role)
    .bind(user.account_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| taken(e, place))?;
    audit(
        &mut tx,
        user.account_id,
        "entity_spawn",
        id,
        format!("{} (level {level}) at {}, {}", template.name, req.x, req.y),
    )
    .await?;
    tx.commit().await?;
    realm.world.entities_changed();
    let data = load_entity(&st, &primary.pool, id).await?;
    Ok((
        StatusCode::CREATED,
        Json(Sourced {
            source: primary.name,
            data,
        }),
    ))
}

/// `PATCH /admin/realms/{realm}/entities/{id}`: moves an entity, or changes its name, level or role.
///
/// **Inputs:** realm id, entity id; JSON [`EditEntityRequest`]; bearer token (admin).
/// **Output:** the entity. **Errors:** 400; 403; 404; 409 something already stands there.
pub async fn edit(
    State(st): State<AppState>,
    Path((realm, id)): Path<(String, i64)>,
    user: AuthUser,
    Json(req): Json<EditEntityRequest>,
) -> Result<Json<Sourced<WorldEntity>>, AppError> {
    user.require(Role::Admin)?;
    let realm = st.realm(&realm)?;
    let primary = realm.primary();
    let mut tx = primary.pool.begin().await?;
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT t.kind FROM world_entity e JOIN entity_template t USING (template_id)
          WHERE e.entity_id = $1 FOR UPDATE OF e",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let kind = kind.ok_or_else(|| AppError::NotFound(format!("entity {id} not found")))?;
    let name = req.name.as_deref().map(str::trim);
    let role = req.npc_role.as_deref();
    validate(&kind, req.place, name, req.level, role)?;
    sqlx::query(
        "UPDATE world_entity
            SET pos_x = coalesce($2, pos_x), pos_y = coalesce($3, pos_y),
                name = CASE WHEN $4 IS NULL THEN name ELSE nullif($4, '') END,
                level = coalesce($5, level), npc_role = coalesce($6, npc_role), updated_at = now()
          WHERE entity_id = $1",
    )
    .bind(id)
    .bind(req.place.map(|p| p.0))
    .bind(req.place.map(|p| p.1))
    .bind(name)
    .bind(req.level)
    .bind(role)
    .execute(&mut *tx)
    .await
    .map_err(|e| taken(e, req.place.unwrap_or_default()))?;
    let changes = [
        req.place.map(|(x, y)| format!("moved to {x}, {y}")),
        name.map(|n| format!("name {n:?}")),
        req.level.map(|l| format!("level {l}")),
        role.map(|r| format!("role {r}")),
    ];
    let detail = changes.into_iter().flatten().collect::<Vec<_>>().join(", ");
    audit(&mut tx, user.account_id, "entity_edit", id, detail).await?;
    tx.commit().await?;
    realm.world.entities_changed();
    let data = load_entity(&st, &primary.pool, id).await?;
    Ok(Json(Sourced {
        source: primary.name,
        data,
    }))
}

/// `DELETE /admin/realms/{realm}/entities/{id}`: removes an entity for every player.
///
/// **Inputs:** realm id, entity id; bearer token (admin). **Output:** 204.
/// **Errors:** 403; 404.
pub async fn remove(
    State(st): State<AppState>,
    Path((realm, id)): Path<(String, i64)>,
    user: AuthUser,
) -> Result<StatusCode, AppError> {
    user.require(Role::Admin)?;
    let realm = st.realm(&realm)?;
    let primary = realm.primary();
    let mut tx = primary.pool.begin().await?;
    let name: Option<String> = sqlx::query_scalar(
        "DELETE FROM world_entity e USING entity_template t
          WHERE e.entity_id = $1 AND t.template_id = e.template_id RETURNING coalesce(e.name, t.name)",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let name = name.ok_or_else(|| AppError::NotFound(format!("entity {id} not found")))?;
    audit(&mut tx, user.account_id, "entity_delete", id, name).await?;
    tx.commit().await?;
    realm.world.entities_changed();
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Places must be open ground, names and levels in range, and only NPCs have a known role.
    #[test]
    fn validation() {
        let check =
            |kind, place, name, level, role| validate(kind, place, name, level, role).is_ok();
        assert!(check(
            "monster",
            Some((36, 9)),
            Some("Old Fang"),
            Some(1),
            None
        ));
        assert!(check("npc", None, Some(""), None, Some("towner")));
        assert!(check("npc", None, None, None, None));
        assert!(!check("npc", Some(town().spawn), None, None, None));
        assert!(!check("npc", town().training_tile(1), None, None, None));
        assert!(!check("npc", Some((0, 0)), None, None, None));
        assert!(!check("npc", None, Some("x"), None, None));
        assert!(!check("npc", None, None, Some(0), None));
        assert!(!check("npc", None, None, Some(100), None));
        assert!(!check("npc", None, None, None, Some("king")));
        assert!(!check("object", None, None, None, Some("towner")));
    }
}
