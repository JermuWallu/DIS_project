//! World editor (SPEC S4, Part 1 Fig 4): admins spawn, edit and delete world entities on a
//! realm. Writes go to the realm's current primary (so they follow a failover) and each change
//! writes an audit row in the same transaction, in that realm's `audit_log`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use common::api::{EditEntityRequest, Sourced, SpawnEntityRequest, WorldEntity};
use common::auth::Role;
use common::error::AppError;
use common::extract::AuthUser;
use common::static_data::{ENTITY_TEMPLATES, ZONES};
use sqlx::PgPool;

use crate::state::AppState;

/// SELECT list of [`WorldEntity`] (without the spawner's nickname).
const ENTITY_SQL: &str =
    "SELECT e.entity_id, e.template_id, t.name, t.kind, e.zone, e.level, e.spawned_by,
        to_char(e.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')
   FROM world_entity e JOIN entity_template t USING (template_id)";

/// Row type of [`ENTITY_SQL`].
type EntityRow = (i64, i32, String, String, String, i32, Option<i64>, String);

/// Turns rows into [`WorldEntity`]s, looking up spawner nicknames on the regional replica.
///
/// **Inputs:** `st`; `rows`. **Output:** the entities (`system` when not spawned by an admin).
async fn with_names(st: &AppState, rows: Vec<EntityRow>) -> Vec<WorldEntity> {
    let mut ids: Vec<i64> = rows.iter().filter_map(|r| r.6).collect();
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
            let spawned_by_name = match r.6 {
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
                zone: r.4,
                level: r.5,
                spawned_by: r.6,
                spawned_by_name,
                updated: r.7,
            }
        })
        .collect()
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

/// Checks a zone name and a level.
///
/// **Inputs:** `zone`, `level`. **Output:** `Ok(())`. **Errors:** 400.
fn validate(zone: Option<&str>, level: Option<i32>) -> Result<(), AppError> {
    if let Some(z) = zone
        && !ZONES.contains(&z)
    {
        return Err(AppError::BadRequest(format!("unknown zone {z}")));
    }
    if let Some(l) = level
        && !(1..=99).contains(&l)
    {
        return Err(AppError::BadRequest("level must be 1–99".into()));
    }
    Ok(())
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

/// `POST /admin/realms/{realm}/entities`: spawns an entity from a template.
///
/// **Inputs:** realm id; JSON [`SpawnEntityRequest`]; bearer token (admin).
/// **Output:** 201 with the entity. **Errors:** 400 unknown template/zone, bad level; 403; 404.
pub async fn spawn(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
    Json(req): Json<SpawnEntityRequest>,
) -> Result<(StatusCode, Json<Sourced<WorldEntity>>), AppError> {
    user.require(Role::Admin)?;
    let template = ENTITY_TEMPLATES
        .iter()
        .find(|t| t.id == req.template_id)
        .ok_or_else(|| AppError::BadRequest(format!("unknown template {}", req.template_id)))?;
    let level = req.level.unwrap_or(template.base_level);
    validate(Some(&req.zone), Some(level))?;
    let primary = st.realm(&realm)?.primary();
    let mut tx = primary.pool.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO world_entity (template_id, zone, level, spawned_by) VALUES ($1, $2, $3, $4) RETURNING entity_id",
    )
    .bind(template.id)
    .bind(&req.zone)
    .bind(level)
    .bind(user.account_id)
    .fetch_one(&mut *tx)
    .await?;
    audit(
        &mut tx,
        user.account_id,
        "entity_spawn",
        id,
        format!("{} (level {level}) in {}", template.name, req.zone),
    )
    .await?;
    tx.commit().await?;
    let data = load_entity(&st, &primary.pool, id).await?;
    Ok((
        StatusCode::CREATED,
        Json(Sourced {
            source: primary.name,
            data,
        }),
    ))
}

/// `PATCH /admin/realms/{realm}/entities/{id}`: moves an entity or changes its level.
///
/// **Inputs:** realm id, entity id; JSON [`EditEntityRequest`]; bearer token (admin).
/// **Output:** the entity. **Errors:** 400; 403; 404.
pub async fn edit(
    State(st): State<AppState>,
    Path((realm, id)): Path<(String, i64)>,
    user: AuthUser,
    Json(req): Json<EditEntityRequest>,
) -> Result<Json<Sourced<WorldEntity>>, AppError> {
    user.require(Role::Admin)?;
    validate(req.zone.as_deref(), req.level)?;
    let primary = st.realm(&realm)?.primary();
    let mut tx = primary.pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE world_entity SET zone = coalesce($2, zone), level = coalesce($3, level), updated_at = now()
          WHERE entity_id = $1",
    )
    .bind(id)
    .bind(&req.zone)
    .bind(req.level)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AppError::NotFound(format!("entity {id} not found")));
    }
    audit(
        &mut tx,
        user.account_id,
        "entity_edit",
        id,
        format!("zone {:?}, level {:?}", req.zone, req.level),
    )
    .await?;
    tx.commit().await?;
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
    let primary = st.realm(&realm)?.primary();
    let mut tx = primary.pool.begin().await?;
    let name: Option<String> = sqlx::query_scalar(
        "DELETE FROM world_entity e USING entity_template t
          WHERE e.entity_id = $1 AND t.template_id = e.template_id RETURNING t.name",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let name = name.ok_or_else(|| AppError::NotFound(format!("entity {id} not found")))?;
    audit(&mut tx, user.account_id, "entity_delete", id, name).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Zones must be known and levels 1–99.
    #[test]
    fn validation() {
        assert!(validate(Some(ZONES[0]), Some(1)).is_ok());
        assert!(validate(None, None).is_ok());
        assert!(validate(Some("Narnia"), None).is_err());
        assert!(validate(None, Some(0)).is_err());
        assert!(validate(None, Some(100)).is_err());
    }
}
