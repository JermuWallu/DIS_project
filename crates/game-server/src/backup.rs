//! Backups of this region's realms (Part 1 §4.1, SPEC Decision 14): one a day by itself, and more when
//! an admin asks for it.
//!
//! A realm is read from its async replica, so the players' database isn't slowed down (Part 1
//! Table 4: "the extra replica serves backups"). The files are kept by the [`common::backup::Vault`].

use std::time::Duration;

use common::api::{BackupInfo, BackupKind};
use common::backup::{NewBackup, dump};
use common::error::AppError;
use common::topology::Node;

use crate::state::{AppState, RealmHandle};

/// How often the server looks whether a daily backup is due.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// Time the replica gets to receive what has just been saved.
const REPLICA_PATIENCE: Duration = Duration::from_secs(5);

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
/// **Output:** its description. **Errors:** 503 if the realm can't be read or the file not written.
pub async fn take(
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
