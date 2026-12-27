//! Realm list and characters (Fig 2): reads and writes the realm's own database only.

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use common::api::{
    CharacterInfo, CreateCharacterRequest, PublicCharacter, RealmStatus, SkillLevel, Sourced,
};
use common::error::{AppError, constraint};
use common::extract::AuthUser;
use sqlx::PgPool;

use crate::state::{AppState, Gate, RealmHandle};

/// A line of the realm list. **Inputs:** `h`, `status`; `population`, `mine` – numbers of characters.
/// **Output:** the line.
fn status_of(h: &RealmHandle, status: &str, population: i64, mine: i64) -> RealmStatus {
    RealmStatus {
        id: h.realm.id.clone(),
        name: h.realm.name.clone(),
        kind: h.realm.kind.clone(),
        status: status.into(),
        population,
        your_characters: mine,
        primary_node: h.primary().name,
    }
}

/// `GET /realms`: this region's realms with status, population and the caller's character count.
///
/// **Inputs:** bearer token. **Output:** one [`RealmStatus`] per realm, in topology order.
pub async fn list_realms(State(st): State<AppState>, user: AuthUser) -> Json<Vec<RealmStatus>> {
    let mut out = Vec::new();
    for h in st.realms_in_order() {
        // While it is restored, its tables are locked.
        let gate = h.gate();
        if gate == Gate::Closed {
            out.push(status_of(&h, "restoring", 0, 0));
            continue;
        }
        let primary = h.primary();
        let counts = tokio::time::timeout(
            Duration::from_secs(3),
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT count(*), count(*) FILTER (WHERE account_id = $1) FROM character",
            )
            .bind(user.account_id)
            .fetch_one(&primary.pool),
        )
        .await;
        let (status, population, mine) = match counts {
            Ok(Ok((pop, mine))) => (
                if gate == Gate::Closing {
                    "restoring"
                } else if h.is_failed_over() {
                    "failover"
                } else {
                    "online"
                },
                pop,
                mine,
            ),
            _ => ("down", 0, 0),
        };
        out.push(status_of(&h, status, population, mine));
    }
    Json(out)
}

/// Loads characters with their skills and guild from one realm DB.
///
/// **Inputs:** `pool` – realm node; `by_account` – `true` to load all characters of account `id`,
/// `false` to load the single character `id`.
/// **Output:** the characters, ordered by id. **Errors:** database errors.
pub async fn load_characters(
    pool: &PgPool,
    by_account: bool,
    id: i64,
) -> Result<Vec<CharacterInfo>, AppError> {
    let sql = if by_account {
        "SELECT c.character_id, c.realm_id, c.name, c.gold, c.total_xp, g.name
           FROM character c
           LEFT JOIN guild_member gm USING (character_id)
           LEFT JOIN guild g USING (guild_id)
          WHERE c.account_id = $1 ORDER BY c.character_id"
    } else {
        "SELECT c.character_id, c.realm_id, c.name, c.gold, c.total_xp, g.name
           FROM character c
           LEFT JOIN guild_member gm USING (character_id)
           LEFT JOIN guild g USING (guild_id)
          WHERE c.character_id = $1"
    };
    let rows = sqlx::query_as::<_, (i64, String, String, i64, i64, Option<String>)>(sql)
        .bind(id)
        .fetch_all(pool)
        .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let skills = sqlx::query_as::<_, (i64, i16, String, i16, i64)>(
        "SELECT s.character_id, s.skill_id, k.name, s.level, s.xp
           FROM character_skill s JOIN skill k USING (skill_id)
          WHERE s.character_id = ANY($1) ORDER BY s.character_id, s.skill_id",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(character_id, realm_id, name, gold, total_xp, guild)| {
            let skills: Vec<SkillLevel> = skills
                .iter()
                .filter(|s| s.0 == character_id)
                .map(|s| SkillLevel {
                    skill_id: s.1,
                    name: s.2.clone(),
                    level: s.3,
                    xp: s.4,
                })
                .collect();
            let total_level = skills.iter().map(|s| i64::from(s.level)).sum();
            CharacterInfo {
                character_id,
                realm_id,
                name,
                gold,
                total_xp,
                total_level,
                guild,
                skills,
            }
        })
        .collect())
}

/// Reads what other players may know about a character (Part 1 §2.1: "limited info").
///
/// **Inputs:** `pool` – realm node; `id`. **Output:** name, guild and total level.
/// **Errors:** 404 unknown character; database errors.
pub async fn public_character(pool: &PgPool, id: i64) -> Result<PublicCharacter, AppError> {
    let row: Option<(String, Option<String>, i64)> = sqlx::query_as(
        "SELECT c.name, g.name,
                (SELECT coalesce(sum(level), 0) FROM character_skill s
                  WHERE s.character_id = c.character_id)::bigint
           FROM character c
           LEFT JOIN guild_member gm USING (character_id)
           LEFT JOIN guild g USING (guild_id)
          WHERE c.character_id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let (name, guild, total_level) =
        row.ok_or_else(|| AppError::NotFound(format!("character {id} not found on this realm")))?;
    Ok(PublicCharacter {
        character_id: id,
        name,
        guild,
        total_level,
    })
}

/// `GET /realms/{realm}/characters`: the caller's characters on one realm (realm primary).
///
/// **Inputs:** realm id; bearer token. **Output:** the characters with their source node.
/// **Errors:** 404 realm not in this region; 503 realm DB down.
pub async fn my_characters(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
) -> Result<Json<Sourced<Vec<CharacterInfo>>>, AppError> {
    let primary = st.realm(&realm)?.primary();
    let data = load_characters(&primary.pool, true, user.account_id).await?;
    Ok(Json(Sourced {
        source: primary.name,
        data,
    }))
}

/// Validates a character name: 2–20 characters of letters, digits, spaces, `'` or `-`.
///
/// **Inputs:** `name` (already trimmed). **Output:** `Ok(())` or a 400 error.
pub fn validate_character_name(name: &str) -> Result<(), AppError> {
    let len = name.chars().count();
    let ok_chars = name
        .chars()
        .all(|c| c.is_alphanumeric() || c == ' ' || c == '\'' || c == '-');
    if (2..=20).contains(&len) && ok_chars {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "character name must be 2–20 letters, digits, spaces, ' or -".into(),
        ))
    }
}

/// `POST /realms/{realm}/characters`: creates a character with all 10 skills at level 1, in one
/// transaction on the realm primary.
///
/// The cross-database reference `account_id` → global `account_profile` can't be a foreign key,
/// so it is checked by the service (Part 1 §4.1): [`AuthUser`] has just confirmed the account
/// exists in the global DB (regional replica, or global primary for a brand-new account).
///
/// **Inputs:** realm id; JSON [`CreateCharacterRequest`]; bearer token.
/// **Output:** 201 with the new character. **Errors:** 400 bad name; 404 realm; 409 name taken.
pub async fn create_character(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
    Json(req): Json<CreateCharacterRequest>,
) -> Result<(StatusCode, Json<Sourced<CharacterInfo>>), AppError> {
    let name = req.name.trim().to_string();
    validate_character_name(&name)?;
    let primary = st.realm(&realm)?.primary();
    let mut tx = primary.pool.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO character (account_id, name) VALUES ($1, $2) RETURNING character_id",
    )
    .bind(user.account_id)
    .bind(&name)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| match constraint(&e).as_deref() {
        Some("character_realm_id_name_key") => {
            AppError::Conflict(format!("{name} is already taken on this realm"))
        }
        _ => AppError::Db(e),
    })?;
    sqlx::query(
        "INSERT INTO character_skill (character_id, skill_id) SELECT $1, skill_id FROM skill",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO activity_log (character_id, account_id, kind, detail) VALUES ($1, $2, 'created', 'character created')")
        .bind(id)
        .bind(user.account_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let ch = load_characters(&primary.pool, false, id)
        .await?
        .pop()
        .ok_or_else(|| AppError::NotFound("character".into()))?;
    Ok((
        StatusCode::CREATED,
        Json(Sourced {
            source: primary.name,
            data: ch,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Character names follow the rule documented on `validate_character_name`.
    #[test]
    fn character_names() {
        for ok in ["Aria", "Ser Brannoc", "O'Malley", "Ash-veil", "Zé"] {
            assert!(validate_character_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "x",
            "",
            "This name is far too long",
            "Bad<Name>",
            "semi;colon",
        ] {
            assert!(validate_character_name(bad).is_err(), "{bad}");
        }
    }
}
