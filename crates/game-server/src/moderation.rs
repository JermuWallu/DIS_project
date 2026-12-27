//! Moderator reads on the game server (SPEC S3, Part 1 Fig 3 and Table 4): an account's
//! characters, recent activity and recent chat on every realm of this region, read from each
//! realm's **asynchronous replica** so moderator queries never load the primaries.
//! Players are also found here by the name of a character, since characters are stored per realm.
//! (Nickname lookup and warn/mute/kick are on the account service: they use the global DB.)

use std::collections::HashMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use common::api::{
    ActivityRow, CharacterMatch, CharacterOwner, CharacterSearch, ChatMessage, RealmModView,
};
use common::auth::Role;
use common::db::escape_like;
use common::error::AppError;
use common::extract::AuthUser;
use serde::Deserialize;
use sqlx::PgPool;

use crate::realms::load_characters;
use crate::state::{AppState, RealmHandle};

/// Activity rows and chat messages returned per realm.
const RECENT: i64 = 30;

/// Most characters returned by a search.
const MAX_MATCHES: usize = 20;

/// How long a realm replica may take to answer.
const REPLICA_TIMEOUT: Duration = Duration::from_secs(3);

/// Reads one account's characters, activity and chat from a realm replica.
///
/// **Inputs:** `pool` – realm replica; `account` – account id.
/// **Output:** `(characters, activity, chat)`, newest activity/chat first.
/// **Errors:** database errors.
async fn read_realm(
    pool: &PgPool,
    account: i64,
) -> Result<
    (
        Vec<common::api::CharacterInfo>,
        Vec<ActivityRow>,
        Vec<ChatMessage>,
    ),
    AppError,
> {
    let characters = load_characters(pool, true, account).await?;
    let activity: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'), c.name, a.kind, a.detail
           FROM activity_log a JOIN character c USING (character_id)
          WHERE a.account_id = $1 ORDER BY a.created_at DESC, a.activity_id DESC LIMIT $2",
    )
    .bind(account)
    .bind(RECENT)
    .fetch_all(pool)
    .await?;
    let chat: Vec<(i64, i64, String, String, String)> = sqlx::query_as(
        "SELECT m.message_id, m.character_id, c.name, m.body,
                to_char(m.sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS')
           FROM chat_message m JOIN character c USING (character_id)
          WHERE m.account_id = $1 ORDER BY m.message_id DESC LIMIT $2",
    )
    .bind(account)
    .bind(RECENT)
    .fetch_all(pool)
    .await?;
    Ok((
        characters,
        activity
            .into_iter()
            .map(|(time, character_name, kind, detail)| ActivityRow {
                time,
                character_name,
                kind,
                detail,
            })
            .collect(),
        chat.into_iter()
            .map(
                |(message_id, character_id, character_name, body, time)| ChatMessage {
                    message_id,
                    character_id,
                    character_name,
                    body,
                    time,
                },
            )
            .collect(),
    ))
}

/// Builds the moderator view of one realm; a replica that is down gives an `error` entry
/// instead of failing the whole request.
///
/// **Inputs:** `h` – realm; `account`. **Output:** the view.
async fn realm_view(h: &RealmHandle, account: i64) -> RealmModView {
    let mut view = RealmModView {
        realm_id: h.realm.id.clone(),
        realm_name: h.realm.name.clone(),
        source: h.realm.replica.service.clone(),
        error: None,
        characters: Vec::new(),
        activity: Vec::new(),
        chat: Vec::new(),
    };
    match tokio::time::timeout(REPLICA_TIMEOUT, read_realm(&h.replica, account)).await {
        Ok(Ok((characters, activity, chat))) => {
            view.characters = characters;
            view.activity = activity;
            view.chat = chat;
        }
        Ok(Err(e)) => view.error = Some(e.to_string()),
        Err(_) => {
            view.error = Some(format!(
                "replica did not answer in {} s",
                REPLICA_TIMEOUT.as_secs()
            ))
        }
    }
    view
}

/// `GET /mod/accounts/{id}/realms`: the account's characters, recent activity and chat on every
/// realm of this region, each from that realm's async replica. Moderator or admin only.
///
/// **Inputs:** account id; bearer token. **Output:** one [`RealmModView`] per realm.
/// **Errors:** 401/403.
pub async fn account_realms(
    State(st): State<AppState>,
    Path(account): Path<i64>,
    user: AuthUser,
) -> Result<Json<Vec<RealmModView>>, AppError> {
    user.require(Role::Moderator)?;
    let mut out = Vec::new();
    for h in st.realms_in_order() {
        out.push(realm_view(&h, account).await);
    }
    Ok(Json(out))
}

/// Reads nicknames from the region's profile replica.
///
/// **Inputs:** `pool` – profile replica; `ids` – accounts. **Output:** the nicknames by account; an
/// account that hasn't replicated yet is missing. **Errors:** database errors.
async fn nicknames(pool: &PgPool, ids: &[i64]) -> Result<HashMap<i64, String>, AppError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT account_id, nickname FROM account_profile WHERE account_id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The nickname to show for an account.
///
/// **Inputs:** `names` – from [`nicknames`]; `id`. **Output:** the nickname, or the account number.
fn nickname(names: &HashMap<i64, String>, id: i64) -> String {
    names
        .get(&id)
        .cloned()
        .unwrap_or_else(|| format!("account {id}"))
}

/// Finds out whose character it is.
///
/// **Inputs:** `realm_primary` – pool; `profiles` – the region's profile replica; `character_id`.
/// **Output:** the account. **Errors:** 404 unknown character; database errors.
pub async fn character_owner(
    realm_primary: &PgPool,
    profiles: &PgPool,
    character_id: i64,
) -> Result<CharacterOwner, AppError> {
    let account_id: i64 =
        sqlx::query_scalar("SELECT account_id FROM character WHERE character_id = $1")
            .bind(character_id)
            .fetch_optional(realm_primary)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("character {character_id} not found")))?;
    let names = nicknames(profiles, &[account_id]).await?;
    Ok(CharacterOwner {
        account_id,
        nickname: nickname(&names, account_id),
    })
}

/// Query string of `GET /mod/characters`.
#[derive(Deserialize)]
pub struct CharacterQuery {
    /// Character name or the start of one (case-insensitive).
    name: String,
}

/// `GET /mod/characters?name=`: up to [`MAX_MATCHES`] characters of this region whose name starts
/// with `name`, exact matches first, each with the account behind it. The characters come from the
/// realms' async replicas, the nicknames from the region's profile replica. Moderator or admin only.
///
/// **Inputs:** `name`; bearer token. **Output:** a [`CharacterSearch`]; a realm whose replica is
/// down is named in it, and the others are still searched.
/// **Errors:** 400 empty `name`; 401/403; 503 profile replica down.
pub async fn find_characters(
    State(st): State<AppState>,
    user: AuthUser,
    Query(q): Query<CharacterQuery>,
) -> Result<Json<CharacterSearch>, AppError> {
    user.require(Role::Moderator)?;
    let name = q.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest(
            "give a character name to search for".into(),
        ));
    }
    let mut found: Vec<(bool, CharacterMatch)> = Vec::new();
    let mut unavailable = Vec::new();
    for h in st.realms_in_order() {
        let query = sqlx::query_as::<_, (bool, i64, String, i64)>(
            "SELECT lower(name) = lower($2), character_id, name, account_id FROM character
              WHERE name ILIKE $1 || '%' ORDER BY 1 DESC, name LIMIT $3",
        )
        .bind(escape_like(name))
        .bind(name)
        .bind(MAX_MATCHES as i64)
        .fetch_all(&h.replica);
        let Ok(Ok(rows)) = tokio::time::timeout(REPLICA_TIMEOUT, query).await else {
            unavailable.push(h.realm.name.clone());
            continue;
        };
        found.extend(
            rows.into_iter()
                .map(|(exact, character_id, name, account_id)| {
                    let hit = CharacterMatch {
                        character_id,
                        name,
                        realm_id: h.realm.id.clone(),
                        realm_name: h.realm.name.clone(),
                        account_id,
                        nickname: String::new(), // filled in below
                    };
                    (exact, hit)
                }),
        );
    }
    // Stable: the same name on two realms stays in realm order.
    found.sort_by(|(e1, a), (e2, b)| e2.cmp(e1).then_with(|| a.name.cmp(&b.name)));
    let mut matches: Vec<CharacterMatch> =
        found.into_iter().take(MAX_MATCHES).map(|f| f.1).collect();
    let ids: Vec<i64> = matches.iter().map(|m| m.account_id).collect();
    let names = nicknames(&st.profile_replica, &ids).await?;
    for m in &mut matches {
        m.nickname = nickname(&names, m.account_id);
    }
    Ok(Json(CharacterSearch {
        matches,
        unavailable,
    }))
}
