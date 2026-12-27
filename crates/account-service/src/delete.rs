//! Account deletion with two-phase commit (Part 1 §4.3, SPEC S4 and Success Criterion 6).
//!
//! An account's rows live in several databases: the global DB (`account_profile`,
//! `account_login`, friendships, leaderboard) and every realm DB that holds one of its characters
//! (`character` with its skills, guild membership, activity and chat). A guild whose leader goes is
//! passed on in the same transaction (`delete_characters`). Deleting an account must be
//! all-or-nothing across all of them, so the account service acts as the 2PC **coordinator**:
//!
//! 1. **Gather:** connect to each participant – the global primary, then the writable node of every
//!    realm – and check that its synchronous standby is there, because preparing and committing
//!    wait for it. If one is missing, the deletion is refused before anything is touched.
//! 2. **Prepare:** on each participant `BEGIN`, delete, and `PREPARE TRANSACTION '<gid>'`. A
//!    prepared transaction survives crashes and holds its locks until it is resolved.
//! 3. **Decide:** if any participant fails to prepare, `ROLLBACK PREPARED` on the ones that did
//!    and roll back the failing one: nothing changes anywhere.
//! 4. **Commit:** otherwise `COMMIT PREPARED` on the global primary – this is the decision point –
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
use common::topology::{Node, Realm, Topology};
use serde::Deserialize;
use sqlx::{AssertSqlSafe, Connection, PgConnection};

use crate::AppState;
use crate::moderation::lock_target;

/// Time allowed to connect to a participant.
const PARTICIPANT_TIMEOUT: Duration = Duration::from_secs(3);

/// Time to wait for the answer to a statement: a little longer than the `statement_timeout` set in
/// [`open`]. PostgreSQL doesn't count the wait for the synchronous standby towards that one.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(4);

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

/// Waits for a participant's answer, but not forever.
///
/// **Inputs:** `run` – the statement. **Output:** its result.
/// **Errors:** database errors; 503 after [`ANSWER_TIMEOUT`]. What became of the statement is then
/// unknown; [`recover`] resolves what it may have left.
async fn in_time<T, E>(run: impl Future<Output = Result<T, E>>) -> Result<T, AppError>
where
    AppError: From<E>,
{
    match tokio::time::timeout(ANSWER_TIMEOUT, run).await {
        Ok(done) => Ok(done?),
        Err(_) => Err(AppError::Unavailable("no answer in time".into())),
    }
}

/// Runs a statement made from server-built text only (a gid of digits and `_`).
///
/// **Inputs:** `conn`, `sql`. **Output:** none. **Errors:** see [`in_time`].
async fn exec(conn: &mut PgConnection, sql: String) -> Result<(), AppError> {
    in_time(sqlx::query(AssertSqlSafe(sql)).execute(conn)).await?;
    Ok(())
}

/// Checks that a node can commit: it has no synchronous standby (after a failover), or that one is
/// connected.
///
/// **Inputs:** `conn`. **Output:** `Ok(())`. **Errors:** 503 if its commits would wait.
async fn can_commit(conn: &mut PgConnection) -> Result<(), AppError> {
    let ready: bool = in_time(
        sqlx::query_scalar(
            "SELECT current_setting('synchronous_standby_names') = ''
                 OR EXISTS (SELECT FROM pg_stat_replication
                             WHERE state = 'streaming' AND sync_state IN ('sync', 'quorum'))",
        )
        .fetch_one(conn),
    )
    .await?;
    if ready {
        Ok(())
    } else {
        Err(AppError::Unavailable(
            "the synchronous standby is away".into(),
        ))
    }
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

/// Why a deletion stopped before the decision: the node, and the error there.
type Stopped = (String, AppError);

/// Connects to the realms and checks that every participant can commit.
///
/// **Inputs:** `topo`; `parts` – the global participant; the realms are added.
/// **Output:** `Ok(())`. **Errors:** the first node that is missing.
async fn gather(topo: &Topology, parts: &mut Vec<Participant>) -> Result<(), Stopped> {
    can_commit(&mut parts[0].conn)
        .await
        .map_err(|e| (topo.global.standby.service.clone(), e))?;
    for (_, realm) in topo.realms() {
        let (name, mut conn) = open_writable(&realm.primary, &realm.standby)
            .await
            .map_err(|e| (realm.primary.service.clone(), e))?;
        can_commit(&mut conn)
            .await
            .map_err(|e| (realm.standby.service.clone(), e))?;
        parts.push(Participant {
            name,
            conn,
            prepared: false,
        });
    }
    Ok(())
}

/// Deletes an account's characters on one realm. A guild that loses its leader gets a new one: the
/// longest-serving Warden, or else the longest-serving member. A guild that loses everybody goes too.
///
/// **Inputs:** `conn` – realm, inside a transaction; `account`. **Output:** how many characters.
/// **Errors:** see [`in_time`].
async fn delete_characters(conn: &mut PgConnection, account: i64) -> Result<i64, AppError> {
    // Locked first, like every change of a guild (game server, `guild.rs`), also those that only have
    // an invitation from or to these characters: somebody may be answering it right now.
    let guilds = sqlx::query_scalar(
        "SELECT guild_id FROM guild WHERE guild_id IN (
             SELECT m.guild_id FROM guild_member m JOIN character c USING (character_id)
              WHERE c.account_id = $1
             UNION
             SELECT i.guild_id FROM guild_invite i
               JOIN character c ON c.character_id IN (i.character_id, i.invited_by)
              WHERE c.account_id = $1)
          ORDER BY guild_id FOR UPDATE",
    );
    let guilds: Vec<i64> = in_time(guilds.bind(account).fetch_all(&mut *conn)).await?;
    // Cascades to every row derived from a character.
    let delete = sqlx::query("DELETE FROM character WHERE account_id = $1");
    let deleted = in_time(delete.bind(account).execute(&mut *conn)).await?;
    let pass_on = sqlx::query(
        "UPDATE guild_member m SET rank = 'leader'
           FROM (SELECT DISTINCT ON (guild_id) guild_id, character_id FROM guild_member
                  WHERE guild_id = ANY($1)
                  ORDER BY guild_id, rank = 'warden' DESC, joined_at, character_id) heir
          WHERE m.guild_id = heir.guild_id AND m.character_id = heir.character_id
            AND NOT EXISTS (SELECT FROM guild_member l
                             WHERE l.guild_id = m.guild_id AND l.rank = 'leader')",
    );
    in_time(pass_on.bind(&guilds).execute(&mut *conn)).await?;
    let empty = "DELETE FROM guild g
                  WHERE NOT EXISTS (SELECT FROM guild_member m WHERE m.guild_id = g.guild_id)";
    in_time(sqlx::query(empty).execute(conn)).await?;
    Ok(deleted.rows_affected() as i64)
}

/// Phase 1: deletes the account's rows on every participant and prepares each transaction.
///
/// **Inputs:** `parts` – the global one first, inside the transaction that has locked the account;
/// `actor`, `target`, `gid`; `fail_at` – test hook.
/// **Output:** the number of characters deleted. **Errors:** the first participant that failed.
async fn prepare_all(
    parts: &mut [Participant],
    actor: &AuthUser,
    target: i64,
    gid: &str,
    fail_at: Option<&str>,
) -> Result<i64, Stopped> {
    let mut characters = 0;
    for (i, p) in parts.iter_mut().enumerate() {
        let step = async {
            if i == 0 {
                // Cascades to the login, friendships and leaderboard entries.
                in_time(
                    sqlx::query(
                        "INSERT INTO audit_log (actor_id, action, target_id, detail) VALUES ($1, 'account_delete', $2, $3)",
                    )
                    .bind(actor.account_id)
                    .bind(target)
                    .bind(format!("2PC {gid}"))
                    .execute(&mut p.conn),
                )
                .await?;
                let delete = sqlx::query("DELETE FROM account_profile WHERE account_id = $1");
                in_time(delete.bind(target).execute(&mut p.conn)).await?;
            } else {
                exec(&mut p.conn, "BEGIN".into()).await?;
                characters += delete_characters(&mut p.conn, target).await?;
            }
            let fail = fail_at == Some(p.name.as_str());
            prepare(p, gid, fail).await
        };
        if let Err(e) = step.await {
            return Err((p.name.clone(), e));
        }
    }
    Ok(characters)
}

/// Runs the whole two-phase deletion.
///
/// **Inputs:** `st`; `actor` – the admin; `target` – account id; `fail_at` – test hook.
/// **Output:** the result. **Errors:** 403/404 from the role check (nothing prepared); 503 if a
/// participant is missing or could not prepare (nothing changed) or the global commit failed.
pub async fn delete_account(
    st: &AppState,
    actor: &AuthUser,
    target: i64,
    fail_at: Option<&str>,
) -> Result<DeleteAccountResult, AppError> {
    let gid = make_gid(target);
    let topo = &st.topo;
    let mut parts = vec![Participant {
        name: topo.global.primary.service.clone(),
        conn: open(&topo.global.primary).await?,
        prepared: false,
    }];
    // The role check comes first, and keeps the account's row locked until the end.
    exec(&mut parts[0].conn, "BEGIN".into()).await?;
    let locked = in_time(lock_target(&mut parts[0].conn, actor, target, "delete")).await;
    let prepared = match locked {
        Err(e @ (AppError::Forbidden(_) | AppError::NotFound(_))) => return Err(e),
        // Somebody else is changing the account and takes too long.
        Err(e) => Err((parts[0].name.clone(), e)),
        Ok(_) => match gather(topo, &mut parts).await {
            Ok(()) => prepare_all(&mut parts, actor, target, &gid, fail_at).await,
            Err(stopped) => Err(stopped),
        },
    };
    let characters = match prepared {
        Ok(n) => n,
        Err((at, e)) => {
            tracing::warn!(%gid, participant = %at, error = %e, "2PC stopped before the decision; rolling back");
            abort(&mut parts, &gid).await;
            return Err(AppError::Unavailable(format!(
                "deletion aborted at {at}; nothing was changed"
            )));
        }
    };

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
/// - the global gid is still prepared and old → no decision was made: roll it back;
/// - a realm's gid is old, but the global one is still prepared → undecided: leave it alone;
/// - the global gid is gone and the account is gone → it committed: commit the realm;
/// - the global gid is gone and the account is there → it was rolled back: roll back the realm.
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
    let global_gids: Vec<String> =
        in_time(sqlx::query_scalar(AssertSqlSafe(old.clone())).fetch_all(&mut global)).await?;
    let mut resolved = 0;
    for gid in &global_gids {
        if gid_account(gid).is_some() {
            exec(&mut global, format!("ROLLBACK PREPARED '{gid}'")).await?;
            tracing::warn!(%gid, "recovery: rolled back undecided global prepare");
            resolved += 1;
        }
    }
    for (_, realm) in topo.realms() {
        match recover_realm(&mut global, realm, &old).await {
            Ok(n) => resolved += n,
            Err(e) => tracing::warn!(realm = %realm.id, error = %e, "recovery: realm skipped"),
        }
    }
    Ok(resolved)
}

/// Resolves the abandoned prepared deletions of one realm (see [`recover`]).
///
/// **Inputs:** `global` – connection to the global primary; `realm`; `old` – the query that lists
/// the gids. **Output:** how many were resolved. **Errors:** the realm or the global primary
/// doesn't answer.
async fn recover_realm(
    global: &mut PgConnection,
    realm: &Realm,
    old: &str,
) -> Result<usize, AppError> {
    let (name, mut conn) = open_writable(&realm.primary, &realm.standby).await?;
    let gids: Vec<String> =
        in_time(sqlx::query_scalar(AssertSqlSafe(old.to_string())).fetch_all(&mut conn)).await?;
    let mut resolved = 0;
    for gid in gids {
        let Some(account) = gid_account(&gid) else {
            continue;
        };
        // Two statements, in this order: once the global part is no longer prepared, it is decided,
        // and the second one, which starts after that, sees the result.
        let undecided = "SELECT EXISTS (SELECT 1 FROM pg_prepared_xacts WHERE gid = $1)";
        let undecided: bool = in_time(
            sqlx::query_scalar(undecided)
                .bind(&gid)
                .fetch_one(&mut *global),
        )
        .await?;
        if undecided {
            continue;
        }
        let exists = "SELECT EXISTS (SELECT 1 FROM account_profile WHERE account_id = $1)";
        let account_exists: bool = in_time(
            sqlx::query_scalar(exists)
                .bind(account)
                .fetch_one(&mut *global),
        )
        .await?;
        let verb = if account_exists { "ROLLBACK" } else { "COMMIT" };
        exec(&mut conn, format!("{verb} PREPARED '{gid}'")).await?;
        tracing::warn!(%gid, participant = %name, verb, "recovery: resolved prepared deletion");
        resolved += 1;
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
