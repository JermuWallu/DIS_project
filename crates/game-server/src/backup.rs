//! Backups of this region's realms (Part 1 §4.1, SPEC Decision 14): one a day by itself, and more when
//! an admin asks for it.
//!
//! A realm is read from its async replica, so the players' database isn't slowed down (Part 1
//! Table 4: "the extra replica serves backups"). The files are kept by the [`common::backup::Vault`].
//!
//! Endpoints, all for admins only: `GET|POST /admin/realms/{realm}/backups` and
//! `DELETE /admin/realms/{realm}/backups/{id}`.

use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use common::api::{BackupInfo, BackupKind, BackupList};
use common::auth::Role;
use common::backup::{NewBackup, dump};
use common::error::AppError;
use common::extract::AuthUser;
use common::topology::Node;

use crate::state::{AppState, RealmHandle};
use crate::world::audit;

/// How often the server looks whether a daily backup is due.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// Time the replica gets to receive what has just been saved.
const REPLICA_PATIENCE: Duration = Duration::from_secs(5);

/// What is being done to a realm's data, and how the last attempt ended.
#[derive(Debug, Default)]
pub struct Upkeep {
    now: Mutex<(Option<&'static str>, Option<String>)>,
}

/// The right to work on a realm's data. Dropping it lets the next one in.
struct Turn<'a> {
    upkeep: &'a Upkeep,
}

impl Upkeep {
    /// Starts something, if nothing else is under way.
    ///
    /// **Inputs:** `what` – for the console, e.g. `backing up`. **Output:** the turn.
    /// **Errors:** 409 something is under way.
    fn begin(&self, what: &'static str) -> Result<Turn<'_>, AppError> {
        let mut now = self.now.lock().expect("upkeep");
        if let Some(other) = now.0 {
            return Err(AppError::Conflict(format!("busy: {other}")));
        }
        now.0 = Some(what);
        Ok(Turn { upkeep: self })
    }

    /// For the console. **Inputs:** none. **Output:** what is under way, and why the last attempt
    /// failed, if it did.
    fn state(&self) -> (Option<String>, Option<String>) {
        let now = self.now.lock().expect("upkeep");
        (now.0.map(str::to_string), now.1.clone())
    }
}

impl Turn<'_> {
    /// Notes how it ended. **Inputs:** `result`. **Output:** the same result.
    fn ends<T>(self, result: Result<T, AppError>) -> Result<T, AppError> {
        self.upkeep.now.lock().expect("upkeep").1 = result.as_ref().err().map(|e| e.to_string());
        result
    }
}

impl Drop for Turn<'_> {
    /// Ends the turn. **Inputs:** none. **Output:** none.
    fn drop(&mut self) {
        self.upkeep.now.lock().expect("upkeep").0 = None;
    }
}

/// Whether the replica has everything that is saved now, after waiting for it for a moment.
///
/// **Inputs:** `realm`. **Output:** `false` if the replica is down, too far behind, or no longer
/// follows, as after a failover.
async fn replica_is_ready(realm: &RealmHandle) -> bool {
    if realm.is_failed_over() {
        return false;
    }
    let wait = async {
        let end: String = sqlx::query_scalar("SELECT pg_current_wal_lsn()::text")
            .fetch_one(realm.primary_checks())
            .await?;
        loop {
            let there: Option<bool> = sqlx::query_scalar(
                "SELECT pg_is_in_recovery() AND pg_last_wal_replay_lsn() >= $1::pg_lsn",
            )
            .bind(&end)
            .fetch_one(&realm.replica)
            .await?;
            if there == Some(true) {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    matches!(
        tokio::time::timeout(REPLICA_PATIENCE, wait).await,
        Ok(Ok(()))
    )
}

/// The node to read a backup from. **Inputs:** `realm`. **Output:** the replica if it has everything,
/// or else the node that is the primary now.
async fn source(realm: &RealmHandle) -> &Node {
    if replica_is_ready(realm).await {
        &realm.realm.replica
    } else if realm.is_failed_over() {
        &realm.realm.standby
    } else {
        &realm.realm.primary
    }
}

/// Makes a backup of a realm. It holds everything that was saved before the call.
///
/// **Inputs:** `st`, `realm`, `kind`; `by` – nickname of the admin who asked for it.
/// **Output:** its description. **Errors:** 409 another backup or a restore is under way; 503 if the
/// realm can't be read or the file not written.
pub async fn take(
    st: &AppState,
    realm: &RealmHandle,
    kind: BackupKind,
    by: Option<String>,
) -> Result<BackupInfo, AppError> {
    let turn = realm.upkeep.begin("backing up")?;
    let made = read_and_store(st, realm, kind, by).await;
    turn.ends(made)
}

/// Reads a realm and stores the backup. **Inputs/Output:** as [`take`].
/// **Errors:** 503 if the realm can't be read or the file not written.
async fn read_and_store(
    st: &AppState,
    realm: &RealmHandle,
    kind: BackupKind,
    by: Option<String>,
) -> Result<BackupInfo, AppError> {
    let node = source(realm).await;
    let text = dump(node).await?;
    let new = NewBackup {
        database: realm.realm.id.clone(),
        kind,
        by,
        source: node.service.clone(),
        counted: "character",
    };
    let vault = st.opts.vault.clone();
    // Deriving the key and writing the file would hold up everybody else on this thread.
    let info = tokio::task::spawn_blocking(move || vault.store(new, &text))
        .await
        .map_err(|e| AppError::Unavailable(format!("the backup stopped: {e}")))??;
    tracing::info!(realm = %info.database, id = %info.id, source = %info.source, bytes = info.size, ?kind, "backup made");
    Ok(info)
}

/// Background job: makes the daily backup of each realm when it is due. A server that was off at that
/// time makes it when it starts. After a failure it tries again a minute later.
///
/// **Inputs:** `st`. **Output:** never returns.
pub async fn run(st: AppState) {
    let mut clock = tokio::time::interval(LOOK_EVERY);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        clock.tick().await;
        for realm in st.realms_in_order() {
            if !st
                .opts
                .vault
                .is_due(&realm.realm.id, st.opts.backup_interval)
            {
                continue;
            }
            if let Err(e) = take(&st, &realm, BackupKind::Daily, None).await {
                tracing::error!(realm = %realm.realm.id, error = %e, "daily backup failed; trying again in a minute");
            }
        }
    }
}

/// Writes what an admin has done with a backup into the realm's audit log.
///
/// **Inputs:** `realm`, `user`, `action`; `backup`. **Output:** none. **Errors:** database errors.
async fn note(
    realm: &RealmHandle,
    user: &AuthUser,
    action: &str,
    backup: &str,
) -> Result<(), AppError> {
    let mut db = realm.primary().pool.acquire().await?;
    audit(&mut db, user.account_id, action, None, backup.to_string()).await
}

/// `GET /admin/realms/{realm}/backups`: the backups of a realm and what is under way.
///
/// **Inputs:** realm id; bearer token (admin). **Output:** the list. **Errors:** 403; 404 realm.
pub async fn list(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
) -> Result<Json<BackupList>, AppError> {
    user.require(Role::Admin)?;
    let realm = st.realm(&realm)?;
    let (doing, error) = realm.upkeep.state();
    Ok(Json(BackupList {
        backups: st.opts.vault.list(&realm.realm.id),
        doing,
        error,
    }))
}

/// `POST /admin/realms/{realm}/backups`: makes a backup now. It stays until an admin deletes it.
///
/// **Inputs:** realm id; bearer token (admin). **Output:** 201 with its description.
/// **Errors:** 403; 404 realm; 409 busy; 503 it could not be made.
pub async fn create(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
) -> Result<(StatusCode, Json<BackupInfo>), AppError> {
    user.require(Role::Admin)?;
    let realm = st.realm(&realm)?;
    let made = take(&st, &realm, BackupKind::Manual, Some(user.nickname.clone())).await?;
    note(&realm, &user, "backup_create", &made.id).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

/// `DELETE /admin/realms/{realm}/backups/{id}`: deletes a backup.
///
/// **Inputs:** realm id, backup id; bearer token (admin). **Output:** 204.
/// **Errors:** 403; 404 realm or backup; 409 busy.
pub async fn remove(
    State(st): State<AppState>,
    Path((realm, id)): Path<(String, String)>,
    user: AuthUser,
) -> Result<StatusCode, AppError> {
    user.require(Role::Admin)?;
    let realm = st.realm(&realm)?;
    let _turn = realm.upkeep.begin("deleting a backup")?;
    st.opts.vault.remove(&realm.realm.id, &id)?;
    note(&realm, &user, "backup_delete", &id).await?;
    Ok(StatusCode::NO_CONTENT)
}
