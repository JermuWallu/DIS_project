//! Account deletion with two-phase commit (Part 1 §4.3, SPEC S4 and Success Criterion 6).
//!
//! An account's rows live in several databases: the global DB (`account_profile`,
//! `account_login`, friendships, leaderboard) and every realm DB that holds one of its characters
//! (`character` with its skills, guild membership, activity and chat). Deleting it must be
//! all-or-nothing across them, so the account service acts as the 2PC **coordinator**:
//!
//! 1. **Prepare:** on each participant – the global primary first, then the writable node of every
//!    realm – open a connection, `BEGIN`, delete, and `PREPARE TRANSACTION '<gid>'`. A prepared
//!    transaction survives crashes and holds its locks until it is resolved.
//! 2. **Decide:** if any participant fails to prepare, `ROLLBACK PREPARED` on the ones that did
//!    and roll back the failing one: nothing changes anywhere.
//! 3. **Commit:** otherwise `COMMIT PREPARED` on the global primary – this is the decision point –
//!    then on every realm. A realm that fails here is left for [`recover`], which finishes it.
//!
//! The gid is `woah_del_<account>_<millis>`, built by the server from numbers only.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Path, Query, State};
use common::api::{DeleteAccountResult, Sourced};
use common::auth::Role;
use common::error::AppError;
use common::extract::AuthUser;
use common::topology::{Node, Topology};
use serde::Deserialize;
use sqlx::{AssertSqlSafe, Connection, PgConnection};

use crate::AppState;
use crate::moderation::lock_target;

/// Time allowed to connect to a participant, and for each statement.
const PARTICIPANT_TIMEOUT: Duration = Duration::from_secs(3);

/// Prepared deletions older than this are treated as abandoned by the recovery job.
pub const ABANDONED_AFTER: Duration = Duration::from_secs(60);

/// One database taking part in the distributed transaction.
struct Participant {
    /// Node name (compose service), e.g. `silverpine-primary`.
    name: String,
    conn: PgConnection,
    /// `PREPARE TRANSACTION` succeeded.
    prepared: bool,
}

/// Opens a connection to one node with short timeouts.
///
/// **Inputs:** `node`. **Output:** the connection. **Errors:** unreachable or slow node.
async fn open(node: &Node) -> Result<PgConnection, AppError> {
    let conn = tokio::time::timeout(
        PARTICIPANT_TIMEOUT,
        PgConnection::connect(&node.url_from_env()),
    )
    .await
    .map_err(|_| AppError::Unavailable(format!("{} did not answer", node.service)))?;
    let mut conn = conn.map_err(|e| {
        tracing::warn!(node = %node.service, error = %e, "2PC participant unreachable");
        AppError::Unavailable(format!("{} is unreachable", node.service))
    })?;
    sqlx::query("SET statement_timeout = '3s'")
        .execute(&mut conn)
        .await?;
    Ok(conn)
}

/// Connects to the node that currently accepts writes for a realm: its standby once that has been
/// promoted (Task 10 failover), otherwise its primary.
///
/// **Inputs:** `primary`, `standby` – the realm's nodes.
/// **Output:** `(node name, connection)`. **Errors:** 503 if neither node is writable.
async fn open_writable(primary: &Node, standby: &Node) -> Result<(String, PgConnection), AppError> {
    let mut last = String::new();
    // The standby first: if it is writable it was promoted and has the newest data, even when
    // the old primary is running again on its old timeline.
    for node in [standby, primary] {
        match open(node).await {
            Ok(mut conn) => {
                let in_recovery: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
                    .fetch_one(&mut conn)
                    .await?;
                if !in_recovery {
                    return Ok((node.service.clone(), conn));
                }
                last = format!("{} is a standby", node.service);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(AppError::Unavailable(format!(
        "no writable node for {}: {last}",
        primary.service
    )))
}

/// Runs a statement made from server-built text only (a gid of digits and `_`).
///
/// **Inputs:** `conn`, `sql`. **Output:** none. **Errors:** database errors.
async fn exec(conn: &mut PgConnection, sql: String) -> Result<(), AppError> {
    sqlx::query(AssertSqlSafe(sql)).execute(conn).await?;
    Ok(())
}

/// Builds the transaction id for deleting `account`.
///
/// **Inputs:** `account`. **Output:** e.g. `woah_del_42_1765400000000`.
pub fn make_gid(account: i64) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("woah_del_{account}_{millis}")
}

/// Reads the account id back out of a deletion gid.
///
/// **Inputs:** `gid`. **Output:** the account id, or `None` if it isn't a deletion gid.
pub fn gid_account(gid: &str) -> Option<i64> {
    let rest = gid.strip_prefix("woah_del_")?;
    let (account, millis) = rest.split_once('_')?;
    millis.parse::<u128>().ok()?;
    account.parse().ok()
}

/// Query string of `DELETE /admin/accounts/{id}`.
#[derive(Deserialize)]
pub struct DeleteQuery {
    /// Test hook: make the participant with this node name fail instead of preparing.
    /// Accepted only when the server runs with `WOAH_TEST_HOOKS=1`.
    fail_prepare: Option<String>,
}

/// Rolls back everything after a failure in phase 1.
///
/// **Inputs:** `parts` – participants so far; `gid`. **Output:** none (errors are logged; a
/// leftover prepared transaction would be removed by [`recover`]).
async fn abort(parts: &mut [Participant], gid: &str) {
    for p in parts.iter_mut() {
        let sql = if p.prepared {
            format!("ROLLBACK PREPARED '{gid}'")
        } else {
            "ROLLBACK".to_string()
        };
        if let Err(e) = exec(&mut p.conn, sql).await {
            tracing::warn!(participant = %p.name, error = %e, "rollback during 2PC abort failed");
        }
    }
}

/// Phase 1 on one participant: runs `work`, then prepares (or fails on purpose for tests).
///
/// **Inputs:** `p` – participant inside `BEGIN`; `gid`; `fail` – inject a failure instead of
/// preparing. **Output:** none. **Errors:** database errors.
async fn prepare(p: &mut Participant, gid: &str, fail: bool) -> Result<(), AppError> {
    if fail {
        // A real database error at the moment of preparing (division by zero).
        exec(&mut p.conn, "SELECT 1/0".into()).await?;
    }
    exec(&mut p.conn, format!("PREPARE TRANSACTION '{gid}'")).await?;
    p.prepared = true;
    Ok(())
}

/// Runs the whole two-phase deletion.
///
/// **Inputs:** `st`; `actor` – the admin; `target` – account id; `fail_at` – test hook.
/// **Output:** the result. **Errors:** 403/404 from the role check (nothing prepared); 503 if a
/// participant could not prepare (everything rolled back) or the global commit failed.
pub async fn delete_account(
    st: &AppState,
    actor: &AuthUser,
    target: i64,
    fail_at: Option<&str>,
) -> Result<DeleteAccountResult, AppError> {
    let gid = make_gid(target);
    let topo = &st.topo;
    let mut parts: Vec<Participant> = Vec::new();

    // Global participant: role check (row locked), audit row, delete (cascades to login,
    // friendships and leaderboard entries).
    let mut global = Participant {
        name: topo.global.primary.service.clone(),
        conn: open(&topo.global.primary).await?,
        prepared: false,
    };
    exec(&mut global.conn, "BEGIN".into()).await?;
    let step = async {
        lock_target(&mut global.conn, actor, target, "delete").await?;
        sqlx::query(
            "INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, 'account_delete', $2, $3)",
        )
        .bind(actor.account_id)
        .bind(target)
        .bind(format!("2PC {gid}"))
        .execute(&mut global.conn)
        .await?;
        sqlx::query("DELETE FROM account_profile WHERE account_id = $1")
            .bind(target)
            .execute(&mut global.conn)
            .await?;
        let fail = fail_at == Some(global.name.as_str());
        prepare(&mut global, &gid, fail).await
    }
    .await;
    parts.push(global);
    if let Err(e) = step {
        abort(&mut parts, &gid).await;
        return Err(match e {
            AppError::Forbidden(_) | AppError::NotFound(_) => e,
            other => {
                tracing::warn!(%gid, participant = %parts[0].name, error = %other, "2PC prepare failed; rolled back");
                AppError::Unavailable(format!(
                    "deletion aborted at {}; nothing was changed",
                    parts[0].name
                ))
            }
        });
    }

    // Realm participants: delete the account's characters (cascades to every derived row).
    let mut characters = 0i64;
    for (_, realm) in topo.realms() {
        let mut at = realm.primary.service.clone();
        let step: Result<(), AppError> = async {
            let (name, conn) = open_writable(&realm.primary, &realm.standby).await?;
            at = name.clone();
            parts.push(Participant {
                name,
                conn,
                prepared: false,
            });
            let p = parts.last_mut().expect("just pushed");
            exec(&mut p.conn, "BEGIN".into()).await?;
            let n = sqlx::query("DELETE FROM character WHERE account_id = $1")
                .bind(target)
                .execute(&mut p.conn)
                .await?
                .rows_affected();
            characters += n as i64;
            let fail = fail_at == Some(p.name.as_str());
            prepare(p, &gid, fail).await
        }
        .await;
        if let Err(e) = step {
            tracing::warn!(%gid, participant = %at, error = %e, "2PC prepare failed; rolling back");
            abort(&mut parts, &gid).await;
            return Err(AppError::Unavailable(format!(
                "deletion aborted at {at}; nothing was changed"
            )));
        }
    }

    // Phase 2. The global commit is the decision; after it, the deletion must complete.
    let commit = format!("COMMIT PREPARED '{gid}'");
    if let Err(e) = exec(&mut parts[0].conn, commit.clone()).await {
        tracing::error!(%gid, error = %e, "global COMMIT PREPARED failed; recovery will resolve");
        return Err(AppError::Unavailable(format!(
            "deletion {gid} is pending recovery"
        )));
    }
    let mut pending = Vec::new();
    for p in parts.iter_mut().skip(1) {
        if let Err(e) = exec(&mut p.conn, commit.clone()).await {
            tracing::error!(%gid, participant = %p.name, error = %e, "COMMIT PREPARED failed; recovery will finish it");
            pending.push(p.name.clone());
        }
    }
    tracing::info!(%gid, target, characters, "account deleted with 2PC");
    Ok(DeleteAccountResult {
        account_id: target,
        transaction: gid,
        participants: parts.iter().map(|p| p.name.clone()).collect(),
        characters_deleted: characters,
        pending,
    })
}

/// `DELETE /admin/accounts/{id}`: deletes an account everywhere with two-phase commit.
/// Admin only, strictly-higher rule.
///
/// **Inputs:** account id; `fail_prepare` (test hook); bearer token.
/// **Output:** [`DeleteAccountResult`].
/// **Errors:** 400 test hook used while disabled; 403; 404; 503 aborted (nothing changed).
pub async fn delete(
    State(st): State<AppState>,
    Path(target): Path<i64>,
    Query(q): Query<DeleteQuery>,
    user: AuthUser,
) -> Result<Json<Sourced<DeleteAccountResult>>, AppError> {
    user.require(Role::Admin)?;
    if q.fail_prepare.is_some() && !st.test_hooks {
        return Err(AppError::BadRequest("test hooks are disabled".into()));
    }
    let data = delete_account(&st, &user, target, q.fail_prepare.as_deref()).await?;
    Ok(Json(Sourced {
        source: st.topo.global.primary.service.clone(),
        data,
    }))
}

/// Resolves abandoned prepared deletions (older than a minute), e.g. after a coordinator crash
/// or a failed phase-2 commit:
/// - the global gid is still prepared → no decision was made: roll back everywhere;
/// - the global gid is gone and the account is gone → it committed: commit the realms;
/// - otherwise → roll back the realms.
///
/// **Inputs:** `topo`; `min_age` – only transactions prepared at least this long ago
/// ([`ABANDONED_AFTER`] in production, so running deletions are never touched); `only_account`
/// – restrict to one account's deletions (tests).
/// **Output:** number of prepared transactions resolved.
/// **Errors:** the global primary is unreachable (realms that are down are skipped).
pub async fn recover(
    topo: &Topology,
    min_age: Duration,
    only_account: Option<i64>,
) -> Result<usize, AppError> {
    let mut global = open(&topo.global.primary).await?;
    let pattern = match only_account {
        Some(a) => format!("woah\\_del\\_{a}\\_%"),
        None => "woah\\_del\\_%".to_string(),
    };
    let old = format!(
        "SELECT gid FROM pg_prepared_xacts WHERE gid LIKE '{pattern}' AND prepared <= now() - interval '{} milliseconds'",
        min_age.as_millis()
    );
    let global_gids: Vec<String> = sqlx::query_scalar(AssertSqlSafe(old.clone()))
        .fetch_all(&mut global)
        .await?;
    let mut resolved = 0;
    for gid in &global_gids {
        if gid_account(gid).is_some() {
            exec(&mut global, format!("ROLLBACK PREPARED '{gid}'")).await?;
            tracing::warn!(%gid, "recovery: rolled back undecided global prepare");
            resolved += 1;
        }
    }
    for (_, realm) in topo.realms() {
        let Ok((name, mut conn)) = open_writable(&realm.primary, &realm.standby).await else {
            tracing::warn!(realm = %realm.id, "recovery: realm unreachable, skipped");
            continue;
        };
        let gids: Vec<String> = sqlx::query_scalar(AssertSqlSafe(old.clone()))
            .fetch_all(&mut conn)
            .await?;
        for gid in gids {
            let Some(account) = gid_account(&gid) else {
                continue;
            };
            let account_exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM account_profile WHERE account_id = $1)",
            )
            .bind(account)
            .fetch_one(&mut global)
            .await?;
            let committed = !global_gids.contains(&gid) && !account_exists;
            let verb = if committed { "COMMIT" } else { "ROLLBACK" };
            exec(&mut conn, format!("{verb} PREPARED '{gid}'")).await?;
            tracing::warn!(%gid, participant = %name, verb, "recovery: resolved prepared deletion");
            resolved += 1;
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gids carry the account id and parse back; other gids are ignored.
    #[test]
    fn gids() {
        let gid = make_gid(42);
        assert!(gid.starts_with("woah_del_42_"));
        assert!(gid.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        assert_eq!(gid_account(&gid), Some(42));
        assert_eq!(gid_account("woah_del_x_1"), None);
        assert_eq!(gid_account("other_7_1"), None);
    }
}
