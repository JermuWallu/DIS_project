//! A database with a synchronous standby that takes over when the primary fails (Part 1 §3.4). Every
//! realm is one, and so is the global database.
//!
//! **One service decides:** every `HEALTH_INTERVAL` it checks the primary ([`Watch::Promote`]). After
//! [`FAILS_BEFORE_PROMOTION`] failed checks in a row it promotes the standby (`pg_promote`), clears
//! the settings that make commits wait for a standby, which no longer exists, and sends all traffic
//! there. Because the standby was synchronous, every committed transaction is already on it: no data
//! is lost. For a realm this is the game server of its region, for the global database the account
//! service.
//!
//! **Others follow** ([`Watch::Follow`]): they never promote, but use the standby once it has been
//! promoted.
//!
//! A standby that is found already promoted always wins over the configured primary: an old
//! primary that is started again (e.g. by `docker compose up`) is writable but on the old timeline,
//! missing every write since the failover.
//!
//! The checks have connections of their own: while the *standby* is away every commit waits for it,
//! and a primary whose other connections are all taken by waiting commits is not dead.
//!
//! When the cluster has been rebuilt (`scripts/reset_realm.sh`, `reset_global.sh`: the configured
//! primary is writable again and the standby follows it), everybody switches back to it.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use sqlx::PgPool;

use crate::db::connect_lazy;
use crate::topology::Node;

/// Failed health checks in a row before the standby is promoted.
pub const FAILS_BEFORE_PROMOTION: u32 = 2;

/// A service that has just started waits this long before it promotes a standby whose primary it has
/// never seen: after a power cut, a primary can take longer to start than its standby.
const STARTING: Duration = Duration::from_secs(30);

/// Time allowed for one health check.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// Connections per node that are kept for looking at its state.
const CHECK_CONNECTIONS: u32 = 3;

/// What a service does when the primary is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// Promote the standby. Only one service may do this for a cluster.
    Promote,
    /// Use the standby once somebody else has promoted it.
    Follow,
}

/// The node currently acting as the primary.
#[derive(Clone)]
pub struct PrimaryNode {
    pub pool: PgPool,
    /// Service name, shown to the client as the data source.
    pub name: String,
    /// Shows that somebody is working with the data (see [`Cluster::idle`]).
    _in_use: Arc<()>,
}

/// A primary and its synchronous standby.
pub struct Cluster {
    /// Realm id, or `global`; for the log.
    name: String,
    /// The nodes as configured.
    pub nodes: (Node, Node),
    primary: RwLock<PrimaryNode>,
    /// The configured primary, to switch back to after a rebuild.
    original: PrimaryNode,
    /// Pool on the synchronous standby (the failover target).
    pub standby: PgPool,
    /// Separate pools on the configured primary and on the standby for the checks. When saves wait for
    /// the synchronous standby they can use up the other pool, and a primary that is only waiting
    /// must not look dead.
    pub check_primary: PgPool,
    pub check_standby: PgPool,
    /// Set once the standby has been promoted.
    failed_over: AtomicBool,
    /// Consecutive failed health checks of the current primary.
    failures: AtomicU32,
    /// The primary has answered at least once.
    seen: AtomicBool,
    started: Instant,
    /// One more reference for each piece of work with the data.
    in_use: Arc<()>,
}

/// Checks a node.
///
/// **Inputs:** `pool`. **Output:** `Some(in_recovery)` if it answered, `None` if down or slow.
pub async fn probe(pool: &PgPool) -> Option<bool> {
    let q = sqlx::query_scalar::<_, bool>("SELECT pg_is_in_recovery()").fetch_one(pool);
    match tokio::time::timeout(PROBE_TIMEOUT, q).await {
        Ok(Ok(in_recovery)) => Some(in_recovery),
        _ => None,
    }
}

impl Cluster {
    /// Describes a cluster. Pools connect lazily, so a service starts even while a node is down.
    ///
    /// **Inputs:** `name` – for the log; `primary`, `standby`; `connections` – to each of them for
    /// ordinary work. **Output:** the cluster. **Errors:** malformed connection URL.
    pub fn new(
        name: &str,
        primary: &Node,
        standby: &Node,
        connections: u32,
    ) -> Result<Cluster, sqlx::Error> {
        let original = PrimaryNode {
            pool: connect_lazy(primary, connections)?,
            name: primary.service.clone(),
            _in_use: Arc::default(),
        };
        Ok(Cluster {
            name: name.to_string(),
            nodes: (primary.clone(), standby.clone()),
            primary: RwLock::new(original.clone()),
            original,
            standby: connect_lazy(standby, connections)?,
            check_primary: connect_lazy(primary, CHECK_CONNECTIONS)?,
            check_standby: connect_lazy(standby, CHECK_CONNECTIONS)?,
            failed_over: AtomicBool::new(false),
            failures: AtomicU32::new(0),
            seen: AtomicBool::new(false),
            started: Instant::now(),
            in_use: Arc::default(),
        })
    }

    /// The current primary (pool + node name). Cloning a pool is cheap. Keep it as long as the work
    /// with it lasts: a restore waits until nobody has one any more.
    ///
    /// **Inputs:** `self`. **Output:** the primary node.
    pub fn primary(&self) -> PrimaryNode {
        PrimaryNode {
            _in_use: self.in_use.clone(),
            ..self.primary.read().expect("primary lock").clone()
        }
    }

    /// The configuration of the node that is the primary now. **Inputs:** `self`. **Output:** the node.
    pub fn primary_node(&self) -> &Node {
        if self.is_failed_over() {
            &self.nodes.1
        } else {
            &self.nodes.0
        }
    }

    /// Waits until nobody works with the data.
    ///
    /// **Inputs:** `patience`. **Output:** `false` if somebody still does after that time.
    pub async fn idle(&self, patience: Duration) -> bool {
        let wait = async {
            while Arc::strong_count(&self.in_use) > 1 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(patience, wait).await.is_ok()
    }

    /// Uses the standby as the primary (after it was promoted). **Inputs:** `self`. **Output:** none.
    pub fn switch_to_standby(&self) {
        let node = PrimaryNode {
            pool: self.standby.clone(),
            name: self.nodes.1.service.clone(),
            _in_use: Arc::default(),
        };
        *self.primary.write().expect("primary lock") = node;
        self.failed_over.store(true, Ordering::SeqCst);
    }

    /// Uses the configured primary again (after a rebuild). **Inputs:** `self`. **Output:** none.
    pub fn switch_to_original(&self) {
        *self.primary.write().expect("primary lock") = self.original.clone();
        self.failed_over.store(false, Ordering::SeqCst);
        self.failures.store(0, Ordering::SeqCst);
    }

    /// The nodes that have a transaction on disk when its commit returns: the primary, and the
    /// standby as long as it follows synchronously.
    ///
    /// **Inputs:** `primary` – node that ran the transaction. **Output:** their names.
    pub fn confirming_nodes(&self, primary: &str) -> Vec<String> {
        let mut nodes = vec![primary.to_string()];
        if primary == self.original.name {
            nodes.push(self.nodes.1.service.clone());
        }
        nodes
    }

    /// Pool on the current primary for looking at its state.
    ///
    /// **Inputs:** `self`. **Output:** the pool.
    pub fn primary_checks(&self) -> &PgPool {
        if self.is_failed_over() {
            &self.check_standby
        } else {
            &self.check_primary
        }
    }

    /// Whether the promoted standby is in charge. **Inputs:** `self`. **Output:** `true` after a
    /// failover.
    pub fn is_failed_over(&self) -> bool {
        self.failed_over.load(Ordering::SeqCst)
    }

    /// Promotes the standby and switches to it.
    ///
    /// **Inputs:** `self`. **Output:** `true` if the standby is in charge now. After a `false` the
    /// next check tries again, and goes on where this one stopped.
    pub async fn fail_over(&self) -> bool {
        let (cluster, standby) = (&self.name, &self.nodes.1.service);
        match probe(&self.check_standby).await {
            None => {
                tracing::error!(%cluster, "primary and standby are both down; cannot fail over");
                return false;
            }
            Some(true) => {
                tracing::warn!(%cluster, %standby, "primary is down; promoting the standby");
                // Another server may promote at the same moment; the error is then harmless.
                if let Err(e) = sqlx::query("SELECT pg_promote(true, 30)")
                    .execute(&self.standby)
                    .await
                {
                    tracing::warn!(%cluster, error = %e, "pg_promote failed; checking whether the standby was promoted anyway");
                }
            }
            Some(false) => tracing::info!(%cluster, "standby is already promoted"),
        }
        for _ in 0..60 {
            if probe(&self.check_standby).await == Some(false) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if probe(&self.check_standby).await != Some(false) {
            tracing::error!(%cluster, "standby did not leave recovery");
            return false;
        }
        // The new primary has no standby of its own: commits and the regional copies must not wait
        // for one. Until that is set, no traffic may go there, or every save would hang.
        for sql in [
            "ALTER SYSTEM SET synchronous_standby_names = ''",
            "ALTER SYSTEM SET synchronized_standby_slots = ''",
            "SELECT pg_reload_conf()",
        ] {
            if let Err(e) = sqlx::query(sql).execute(&self.standby).await {
                tracing::error!(%cluster, error = %e, sql, "could not reconfigure the promoted standby");
                return false;
            }
        }
        self.switch_to_standby();
        tracing::warn!(%cluster, primary = %standby, "failover complete");
        true
    }

    /// Uses a standby that somebody else has promoted, once commits no longer wait there.
    ///
    /// **Inputs:** `self`. **Output:** none.
    async fn follow(&self) {
        let ready = sqlx::query_scalar::<_, bool>(
            "SELECT current_setting('synchronous_standby_names') = ''",
        )
        .fetch_one(&self.check_standby);
        if matches!(
            tokio::time::timeout(PROBE_TIMEOUT, ready).await,
            Ok(Ok(true))
        ) {
            self.switch_to_standby();
            tracing::warn!(cluster = %self.name, primary = %self.nodes.1.service, "following the promoted standby");
        }
    }

    /// One round of checks.
    ///
    /// **Inputs:** `watch` – what to do about a failure. **Output:** none; may fail over or switch
    /// back.
    pub async fn check(&self, watch: Watch) {
        if self.is_failed_over() {
            // Rebuilt: the configured primary is writable and the standby follows.
            if probe(&self.check_primary).await == Some(false)
                && probe(&self.check_standby).await == Some(true)
            {
                self.switch_to_original();
                tracing::info!(cluster = %self.name, "rebuilt; back on the configured primary");
            }
            return;
        }
        // A standby that is not in recovery was promoted (by us before a restart, or by another
        // server): it has the newest data, even if the old primary is running again.
        if probe(&self.check_standby).await == Some(false) {
            match watch {
                Watch::Promote => {
                    tracing::warn!(cluster = %self.name, "standby is already promoted; using it");
                    self.fail_over().await;
                }
                Watch::Follow => self.follow().await,
            }
            return;
        }
        if probe(&self.check_primary).await == Some(false) {
            self.failures.store(0, Ordering::SeqCst);
            self.seen.store(true, Ordering::SeqCst);
            return;
        }
        let known = self.seen.load(Ordering::SeqCst) || self.started.elapsed() > STARTING;
        let fails = self.failures.fetch_add(1, Ordering::SeqCst) + 1;
        tracing::warn!(cluster = %self.name, fails, "primary health check failed");
        if known && fails >= FAILS_BEFORE_PROMOTION && watch == Watch::Promote {
            self.fail_over().await;
        }
    }
}
