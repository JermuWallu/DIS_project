//! Realm chat (SPEC Assumption 8): one chat per realm, stored in that realm's database only
//! (`chat_message` is fragmented by realm like the other realm data). Clients poll for new
//! messages with `?after=<last message_id>`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use common::api::{ChatMessage, PostChatRequest, Sourced};
use common::error::AppError;
use common::extract::AuthUser;
use serde::Deserialize;

use crate::state::AppState;

/// Longest chat message, in characters (matches the CHECK constraint in `realm.sql`).
pub const MAX_CHAT_CHARS: usize = 200;

/// Query string of `GET /realms/{realm}/chat`.
#[derive(Deserialize)]
pub struct ChatQuery {
    /// Only messages with a larger id (for polling). Without it, the latest messages.
    after: Option<i64>,
    /// At most this many messages (1–200, default 50).
    limit: Option<i64>,
}

/// SELECT list shared by the chat queries.
const CHAT_COLUMNS: &str = "m.message_id, m.character_id, c.name, m.body,
       to_char(m.sent_at AT TIME ZONE 'UTC', 'HH24:MI:SS')";

/// Row type of [`CHAT_COLUMNS`].
type ChatRow = (i64, i64, String, String, String);

/// Turns a database row into a [`ChatMessage`].
///
/// **Inputs:** `r` – row. **Output:** the message.
fn to_message(r: ChatRow) -> ChatMessage {
    ChatMessage {
        message_id: r.0,
        character_id: r.1,
        character_name: r.2,
        body: r.3,
        time: r.4,
    }
}

/// `GET /realms/{realm}/chat?after=&limit=`: messages of one realm, oldest first, from the realm
/// primary.
///
/// **Inputs:** realm id; `after`, `limit`; bearer token (any status may read).
/// **Output:** the messages with their source node. **Errors:** 404 realm; 503 realm DB down.
pub async fn read_chat(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    Query(q): Query<ChatQuery>,
    _user: AuthUser,
) -> Result<Json<Sourced<Vec<ChatMessage>>>, AppError> {
    let primary = st.realm(&realm)?.primary();
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    // Newest `limit` messages after `after`, then returned oldest first.
    let sql = format!(
        "SELECT * FROM (
             SELECT {CHAT_COLUMNS} FROM chat_message m JOIN character c USING (character_id)
              WHERE m.message_id > $1 ORDER BY m.message_id DESC LIMIT $2) t
          ORDER BY 1"
    );
    let rows: Vec<ChatRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(q.after.unwrap_or(0))
        .bind(limit)
        .fetch_all(&primary.pool)
        .await?;
    Ok(Json(Sourced {
        source: primary.name,
        data: rows.into_iter().map(to_message).collect(),
    }))
}

/// Checks and normalises a chat body: trimmed, 1–200 characters.
///
/// **Inputs:** `body`. **Output:** the trimmed body. **Errors:** 400 if empty or too long.
pub fn clean_body(body: &str) -> Result<String, AppError> {
    let body = body.trim();
    let len = body.chars().count();
    if (1..=MAX_CHAT_CHARS).contains(&len) {
        Ok(body.to_string())
    } else {
        Err(AppError::BadRequest(format!(
            "a message is 1–{MAX_CHAT_CHARS} characters"
        )))
    }
}

/// `POST /realms/{realm}/chat`: posts a message as one of the caller's characters on that realm.
///
/// **Inputs:** realm id; JSON [`PostChatRequest`]; bearer token.
/// **Output:** 201 with the stored message.
/// **Errors:** 400 empty/too long; 403 muted, or not your character; 404 realm or character
/// not on this realm.
pub async fn post_chat(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
    Json(req): Json<PostChatRequest>,
) -> Result<(StatusCode, Json<Sourced<ChatMessage>>), AppError> {
    let body = clean_body(&req.body)?;
    if user.status == "muted" {
        return Err(AppError::Forbidden("you are muted".into()));
    }
    let primary = st.realm(&realm)?.primary();
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT account_id FROM character WHERE character_id = $1")
            .bind(req.character_id)
            .fetch_optional(&primary.pool)
            .await?;
    match owner {
        None => {
            return Err(AppError::NotFound(format!(
                "character {} is not on this realm",
                req.character_id
            )));
        }
        Some(o) if o != user.account_id => {
            return Err(AppError::Forbidden("not your character".into()));
        }
        Some(_) => {}
    }
    let sql = format!(
        "WITH m AS (INSERT INTO chat_message (character_id, account_id, body) VALUES ($1, $2, $3)
                    RETURNING *)
         SELECT {CHAT_COLUMNS} FROM m JOIN character c USING (character_id)"
    );
    let row: ChatRow = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(req.character_id)
        .bind(user.account_id)
        .bind(&body)
        .fetch_one(&primary.pool)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(Sourced {
            source: primary.name,
            data: to_message(row),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bodies are trimmed and limited to 1–200 characters (not bytes).
    #[test]
    fn body_rules() {
        assert_eq!(clean_body("  hi  ").unwrap(), "hi");
        assert!(clean_body("").is_err());
        assert!(clean_body("   ").is_err());
        assert!(clean_body(&"é".repeat(200)).is_ok());
        assert!(clean_body(&"x".repeat(201)).is_err());
    }
}
