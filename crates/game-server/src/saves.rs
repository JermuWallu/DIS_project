//! Reports to admins how each save in the town goes through the databases (SPEC Decision 10): the
//! sparks between the crystals.
//!
//! Everything reported has really happened. A commit on the realm primary returns only when the
//! synchronous standby has it on disk too, and the replica counts when `pg_stat_replication` shows
//! that it has replayed the log up to the save. While no admin is in the town, nothing is
//! reported and nothing extra is asked of the databases.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::world_msg::{SaveKind, SaveState, ServerMsg};
use tokio::time::sleep;

use crate::socket::Event;
use crate::state::RealmHandle;

/// Time the replica gets to receive a save before it is no longer watched.
const REPLICA_PATIENCE: Duration = Duration::from_secs(10);

/// How often the replica's progress is read while waiting for it.
const REPLICA_POLL: Duration = Duration::from_millis(50);

/// One save on its way.
pub(crate) struct Save {
    realm: Arc<RealmHandle>,
    character_id: i64,
    kind: SaveKind,
    /// `None` if no admin was watching when it started.
    id: Option<u64>,
    started: Instant,
    /// The primary that committed it.
    committed_on: Option<String>,
}

impl Save {
    /// Reports that a save starts. Call it right before the transaction.
    ///
    /// **Inputs:** `realm`; `character_id` – whose action it is; `kind`. **Output:** the save.
    pub async fn start(realm: &Arc<RealmHandle>, character_id: i64, kind: SaveKind) -> Save {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let watched = realm.world.has_admins();
        let save = Save {
            realm: realm.clone(),
            character_id,
            kind,
            id: watched.then(|| NEXT.fetch_add(1, Ordering::Relaxed)),
            started: Instant::now(),
            committed_on: None,
        };
        save.report(SaveState::Started).await;
        save
    }

    /// Reports how the transaction ended.
    ///
    /// **Inputs:** `primary` – node it ran on; `ok` – committed. **Output:** none.
    pub async fn end(&mut self, primary: &str, ok: bool) {
        let state = if ok {
            self.committed_on = Some(primary.to_string());
            SaveState::Committed {
                nodes: self.realm.confirming_nodes(primary),
                ms: self.started.elapsed().as_millis() as u64,
            }
        } else {
            SaveState::Failed
        };
        self.report(state).await;
    }

    /// Waits until the replica has a committed save as well, and reports it. Call it when the
    /// player has been told: it can take a while, and never happens after a failover, because the
    /// replica still follows the old primary.
    ///
    /// **Inputs:** `self`. **Output:** none.
    pub async fn follow(self) {
        let (Some(_), Some(primary)) = (self.id, &self.committed_on) else {
            return;
        };
        let replica = &self.realm.realm.replica.service;
        let still_primary = || self.realm.primary().name == *primary;
        // The end of the log now, so at or after this save's commit.
        let end: Result<i64, _> =
            sqlx::query_scalar("SELECT pg_wal_lsn_diff(pg_current_wal_lsn(), '0/0')::bigint")
                .fetch_one(self.realm.primary_checks())
                .await;
        let Ok(end) = end else { return };
        while still_primary() && self.started.elapsed() < REPLICA_PATIENCE {
            let there: Result<bool, _> = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_replication
                                 WHERE application_name = $1
                                   AND pg_wal_lsn_diff(replay_lsn, '0/0') >= $2)",
            )
            .bind(replica.replace('-', "_"))
            .bind(end)
            .fetch_one(self.realm.primary_checks())
            .await;
            match there {
                Ok(true) => {
                    let node = replica.clone();
                    return self.report(SaveState::Replicated { node }).await;
                }
                Ok(false) => sleep(REPLICA_POLL).await,
                Err(_) => return,
            }
        }
    }

    /// Sends a state to the admins in the town. **Inputs:** `state`. **Output:** none.
    async fn report(&self, state: SaveState) {
        let Some(id) = self.id else { return };
        let msg = ServerMsg::Save {
            id,
            character_id: self.character_id,
            kind: self.kind,
            state,
        };
        self.realm.world.post(Event::Admins(msg)).await;
    }
}
