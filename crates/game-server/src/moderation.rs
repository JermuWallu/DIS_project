//! Moderator reads on the game server (SPEC S3, Part 1 Fig 3 and Table 4): an account's
//! characters, recent activity and recent chat on every realm of this region, read from each
//! realm's **asynchronous replica** so moderator queries never load the primaries.
//! (Account lookup and warn/mute/kick are on the account service: they change the global DB.)

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use common::api::{ActivityRow, ChatMessage, RealmModView};
use common::auth::Role;
use common::error::AppError;
use common::extract::AuthUser;
use sqlx::PgPool;

use crate::realms::load_characters;
use crate::state::{AppState, RealmHandle};

/// Activity rows and chat messages returned per realm.
const RECENT: i64 = 30;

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
    match tokio::time::timeout(Duration::from_secs(3), read_realm(&h.replica, account)).await {
        Ok(Ok((characters, activity, chat))) => {
            view.characters = characters;
            view.activity = activity;
            view.chat = chat;
        }
        Ok(Err(e)) => view.error = Some(e.to_string()),
        Err(_) => view.error = Some("replica did not answer in 3 s".into()),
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
