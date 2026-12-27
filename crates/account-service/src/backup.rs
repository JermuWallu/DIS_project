//! The daily backup of the global database (Part 1 §4.1). The realms' are made by the game servers of
//! their regions.
//!
//! It isn't in the console: restoring the accounts would leave newer characters in the realms without
//! one, so that is a matter for the scripts.

use std::sync::Arc;
use std::time::Duration;

use common::api::{BackupInfo, BackupKind};
use common::backup::{NewBackup, Vault, back_up};
use common::cluster::Cluster;
use common::error::AppError;
use common::topology::Node;

/// How often the service looks whether a backup is due.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// Makes a backup of the global database if one is due.
///
/// **Inputs:** `vault`; `node` – where to read; `every` – the interval.
/// **Output:** the backup, `None` if there is a newer one. **Errors:** 503 it could not be made.
pub async fn make_if_due(
    vault: &Vault,
    node: &Node,
    every: Duration,
) -> Result<Option<BackupInfo>, AppError> {
    if !vault.is_due(&node.db, every) {
        return Ok(None);
    }
    let new = NewBackup {
        database: node.db.clone(),
        kind: BackupKind::Daily,
        by: None,
        source: node.service.clone(),
        counted: "account_profile",
    };
    back_up(vault, node, new).await.map(Some)
}

/// Background job: makes the daily backup when it is due, and tries again a minute after a failure.
///
/// **Inputs:** `vault`, `every` – as in [`make_if_due`]; `global`. **Output:** never returns.
pub async fn run(vault: Vault, global: Arc<Cluster>, every: Duration) {
    let mut clock = tokio::time::interval(LOOK_EVERY);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        clock.tick().await;
        if let Err(e) = make_if_due(&vault, global.primary_node(), every).await {
            tracing::error!(error = %e, "daily backup of the global database failed; trying again in a minute");
        }
    }
}
