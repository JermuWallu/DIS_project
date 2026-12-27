//! Staff endpoints on the global database (SPEC S3, Assumption 4; Part 1 Fig 3, Table 1).
//!
//! - `GET /mod/accounts?nick=` – look up accounts by nickname; emails are masked (§4.1).
//! - `GET /mod/accounts/{id}` – open one account, e.g. after finding one of its characters.
//! - `POST /mod/accounts/{id}/{action}` – warn, mute, unmute, kick (also under `/admin/…`,
//!   where ban and unban are added for admins).
//! - `PUT /admin/accounts/{id}/role` – player ↔ moderator.
//!
//! Every action runs in one transaction on the global primary: lock the target's profile row,
//! check the *strictly higher role* rule, change the row, and write the audit row. The change
//! then reaches the regional replicas through logical replication, so the game servers see it.

use axum::Json;
use axum::extract::{Path, Query, State};
use common::api::{ModAccount, RoleChangeRequest, Sourced, StaffActionRequest};
use common::auth::{Role, can_act_on, mask_email};
use common::db::escape_like;
use common::error::AppError;
use common::extract::AuthUser;
use serde::Deserialize;
use sqlx::PgPool;

use crate::AppState;

/// An action staff can take on an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaffAction {
    /// Adds a warning (`warning_count + 1`).
    Warn,
    /// Blocks realm chat (`status = 'muted'`).
    Mute,
    /// Lifts a mute.
    Unmute,
    /// Ends every session (`kicked_at = now()`; older tokens are rejected).
    Kick,
    /// Blocks login and every token (`status = 'banned'`). Admin only.
    Ban,
    /// Lifts a ban. Admin only.
    Unban,
}

impl StaffAction {
    /// Parses the action name from the URL.
    ///
    /// **Inputs:** `s` – e.g. `mute`. **Output:** the action, or `None` if unknown.
    pub fn parse(s: &str) -> Option<StaffAction> {
        match s {
            "warn" => Some(StaffAction::Warn),
            "mute" => Some(StaffAction::Mute),
            "unmute" => Some(StaffAction::Unmute),
            "kick" => Some(StaffAction::Kick),
            "ban" => Some(StaffAction::Ban),
            "unban" => Some(StaffAction::Unban),
            _ => None,
        }
    }

    /// Name used in URLs and in the audit log.
    ///
    /// **Inputs:** `self`. **Output:** the name.
    pub fn as_str(self) -> &'static str {
        match self {
            StaffAction::Warn => "warn",
            StaffAction::Mute => "mute",
            StaffAction::Unmute => "unmute",
            StaffAction::Kick => "kick",
            StaffAction::Ban => "ban",
            StaffAction::Unban => "unban",
        }
    }

    /// The lowest role allowed to use the action at all (Part 1 Table 1).
    ///
    /// **Inputs:** `self`. **Output:** the role.
    pub fn min_role(self) -> Role {
        match self {
            StaffAction::Ban | StaffAction::Unban => Role::Admin,
            _ => Role::Moderator,
        }
    }

    /// The UPDATE that applies the action to `account_profile` row `$1`.
    ///
    /// **Inputs:** `self`. **Output:** SQL text.
    fn update_sql(self) -> &'static str {
        match self {
            StaffAction::Warn => {
                "UPDATE account_profile SET warning_count = warning_count + 1 WHERE account_id = $1"
            }
            StaffAction::Mute => {
                "UPDATE account_profile SET status = 'muted' WHERE account_id = $1"
            }
            StaffAction::Unmute => {
                "UPDATE account_profile SET status = 'active' WHERE account_id = $1 AND status = 'muted'"
            }
            StaffAction::Kick => {
                "UPDATE account_profile SET kicked_at = now() WHERE account_id = $1"
            }
            StaffAction::Ban => {
                "UPDATE account_profile SET status = 'banned' WHERE account_id = $1"
            }
            StaffAction::Unban => {
                "UPDATE account_profile SET status = 'active' WHERE account_id = $1 AND status = 'banned'"
            }
        }
    }
}

/// Columns of [`ModAccount`], selected from `account_profile p LEFT JOIN account_login l`.
const MOD_ACCOUNT_SQL: &str =
    "SELECT p.account_id, p.nickname, coalesce(l.email, ''), p.role, p.status,
        p.warning_count, to_char(p.created_at, 'YYYY-MM-DD'),
        to_char(p.kicked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'),
        (SELECT count(*) FROM friendship f WHERE f.account_id = p.account_id)
   FROM account_profile p LEFT JOIN account_login l USING (account_id)";

/// Row type of [`MOD_ACCOUNT_SQL`].
type ModRow = (
    i64,
    String,
    String,
    String,
    String,
    i32,
    String,
    Option<String>,
    i64,
);

/// Turns a row into a [`ModAccount`], masking the email.
///
/// **Inputs:** `r` – row. **Output:** the account.
fn to_mod_account(r: ModRow) -> ModAccount {
    ModAccount {
        account_id: r.0,
        nickname: r.1,
        email_masked: mask_email(&r.2),
        role: r.3,
        status: r.4,
        warning_count: r.5,
        created: r.6,
        kicked_at: r.7,
        friends: r.8,
    }
}

/// Loads one account as staff see it.
///
/// **Inputs:** `pool` – global primary; `id`. **Output:** the account.
/// **Errors:** 404 if it doesn't exist.
pub async fn load_mod_account(pool: &PgPool, id: i64) -> Result<ModAccount, AppError> {
    let sql = format!("{MOD_ACCOUNT_SQL} WHERE p.account_id = $1");
    let row: Option<ModRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.map(to_mod_account)
        .ok_or_else(|| AppError::NotFound(format!("account {id} not found")))
}

/// Query string of `GET /mod/accounts`.
#[derive(Deserialize)]
pub struct SearchQuery {
    /// Nickname or the start of one (case-insensitive).
    nick: String,
}

/// `GET /mod/accounts?nick=`: up to 20 accounts whose nickname starts with `nick`, exact match
/// first. Moderator or admin only.
///
/// **Inputs:** `nick`; bearer token. **Output:** accounts with masked emails, source node.
/// **Errors:** 400 empty `nick`; 401/403.
pub async fn search(
    State(st): State<AppState>,
    Query(q): Query<SearchQuery>,
    user: AuthUser,
) -> Result<Json<Sourced<Vec<ModAccount>>>, AppError> {
    user.require(Role::Moderator)?;
    let nick = q.nick.trim();
    if nick.is_empty() {
        return Err(AppError::BadRequest("give a nickname to search for".into()));
    }
    let sql = format!(
        "{MOD_ACCOUNT_SQL} WHERE p.nickname ILIKE $1 || '%'
          ORDER BY lower(p.nickname) = lower($2) DESC, p.nickname LIMIT 20"
    );
    let rows: Vec<ModRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(escape_like(nick))
        .bind(nick)
        .fetch_all(&st.global)
        .await?;
    Ok(Json(Sourced {
        source: st.topo.global.primary.service.clone(),
        data: rows.into_iter().map(to_mod_account).collect(),
    }))
}

/// `GET /mod/accounts/{id}`: one account as staff see it. Moderator or admin only.
///
/// **Inputs:** account id; bearer token. **Output:** the account with a masked email, source node.
/// **Errors:** 401/403; 404 unknown account.
pub async fn open(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    user: AuthUser,
) -> Result<Json<Sourced<ModAccount>>, AppError> {
    user.require(Role::Moderator)?;
    Ok(Json(Sourced {
        source: st.topo.global.primary.service.clone(),
        data: load_mod_account(&st.global, id).await?,
    }))
}

/// Locks the target's profile row and checks the *strictly higher role* rule.
///
/// **Inputs:** `tx` – open transaction on the global primary; `actor`; `target` – account id;
/// `verb` – action name for the error message.
/// **Output:** the target's `(role, status)`, row locked until the transaction ends.
/// **Errors:** 404 unknown target; 403 if the actor may not act on it.
pub async fn lock_target(
    tx: &mut sqlx::PgConnection,
    actor: &AuthUser,
    target: i64,
    verb: &str,
) -> Result<(Role, String), AppError> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT role, status FROM account_profile WHERE account_id = $1 FOR UPDATE")
            .bind(target)
            .fetch_optional(&mut *tx)
            .await?;
    let (role, status) =
        row.ok_or_else(|| AppError::NotFound(format!("account {target} not found")))?;
    let target_role = Role::parse(&role).unwrap_or(Role::Admin);
    if !can_act_on(actor.account_id, actor.role, target, target_role) {
        return Err(AppError::Forbidden(format!(
            "a {} can't {verb} a {} (the actor's role must be strictly higher)",
            actor.role.as_str(),
            target_role.as_str()
        )));
    }
    Ok((target_role, status))
}

/// Applies a staff action in one transaction: lock target, check roles, update, audit.
///
/// **Inputs:** `pool` – global primary; `actor` – the caller; `target` – account id;
/// `action`; `reason` – audit detail.
/// **Output:** the target account after the change.
/// **Errors:** 403 role too low or not strictly higher than the target's (or self); 404 unknown
/// target; 409 muting a banned account.
pub async fn apply_action(
    pool: &PgPool,
    actor: &AuthUser,
    target: i64,
    action: StaffAction,
    reason: &str,
) -> Result<ModAccount, AppError> {
    actor.require(action.min_role())?;
    let mut tx = pool.begin().await?;
    let (_, status) = lock_target(&mut tx, actor, target, action.as_str()).await?;
    if action == StaffAction::Mute && status == "banned" {
        return Err(AppError::Conflict("account is banned".into()));
    }
    sqlx::query(action.update_sql())
        .bind(target)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, $2, $3, $4)",
    )
    .bind(actor.account_id)
    .bind(action.as_str())
    .bind(target)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        actor = actor.account_id,
        target,
        action = action.as_str(),
        "staff action"
    );
    load_mod_account(pool, target).await
}

/// `POST /mod/accounts/{id}/{action}`: warn, mute, unmute or kick an account.
///
/// **Inputs:** account id and action name; optional JSON [`StaffActionRequest`]; bearer token.
/// **Output:** the account after the change. **Errors:** see [`apply_action`]; 404 unknown action.
pub async fn act(
    State(st): State<AppState>,
    Path((target, action)): Path<(i64, String)>,
    user: AuthUser,
    body: Option<Json<StaffActionRequest>>,
) -> Result<Json<Sourced<ModAccount>>, AppError> {
    let action = StaffAction::parse(&action)
        .ok_or_else(|| AppError::NotFound(format!("unknown action {action}")))?;
    let reason = body.and_then(|b| b.0.reason).unwrap_or_default();
    let data = apply_action(&st.global, &user, target, action, reason.trim()).await?;
    Ok(Json(Sourced {
        source: st.topo.global.primary.service.clone(),
        data,
    }))
}

/// `PUT /admin/accounts/{id}/role`: makes a player a moderator or a moderator a player.
/// Admin only, strictly-higher rule; granting `admin` is refused (an admin made this way could
/// never be acted on again, so it is left to the database owner).
///
/// **Inputs:** account id; JSON [`RoleChangeRequest`]; bearer token.
/// **Output:** the account after the change.
/// **Errors:** 400 role not `player`/`moderator`; 403; 404.
pub async fn change_role(
    State(st): State<AppState>,
    Path(target): Path<i64>,
    user: AuthUser,
    Json(req): Json<RoleChangeRequest>,
) -> Result<Json<Sourced<ModAccount>>, AppError> {
    user.require(Role::Admin)?;
    let new_role = match Role::parse(&req.role) {
        Some(r @ (Role::Player | Role::Moderator)) => r,
        _ => {
            return Err(AppError::BadRequest(
                "role must be player or moderator".into(),
            ));
        }
    };
    let mut tx = st.global.begin().await?;
    let (old_role, _) = lock_target(&mut tx, &user, target, "change the role of").await?;
    sqlx::query("UPDATE account_profile SET role = $2 WHERE account_id = $1")
        .bind(target)
        .bind(new_role.as_str())
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, 'role_change', $2, $3)")
        .bind(user.account_id)
        .bind(target)
        .bind(format!("{} → {}", old_role.as_str(), new_role.as_str()))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let data = load_mod_account(&st.global, target).await?;
    Ok(Json(Sourced {
        source: st.topo.global.primary.service.clone(),
        data,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Action names round-trip; moderator actions need a moderator, ban/unban an admin.
    #[test]
    fn actions() {
        for name in ["warn", "mute", "unmute", "kick"] {
            let a = StaffAction::parse(name).unwrap();
            assert_eq!(a.as_str(), name);
            assert_eq!(a.min_role(), Role::Moderator);
        }
        for name in ["ban", "unban"] {
            let a = StaffAction::parse(name).unwrap();
            assert_eq!(a.as_str(), name);
            assert_eq!(a.min_role(), Role::Admin);
        }
        assert!(StaffAction::parse("explode").is_none());
    }
}
