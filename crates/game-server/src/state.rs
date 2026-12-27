//! Game-server state: the region it serves and a pool per database node it uses.
//!
//! A game server reads and writes only the databases of its own region (Part 1 §3.1):
//! - each realm's primary (writes and the player's own reads), standby (failover) and replica
//!   (moderator reads),
//! - the region's logical replica of the global profile tables (friends, leaderboard, profiles),
//! - the global primary only for the leaderboard push and for accounts created moments ago.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use common::auth::JwtKeys;
use common::db::connect_lazy;
use common::error::AppError;
use common::extract::AuthState;
use common::topology::{Realm, Region, Topology};
use sqlx::PgPool;

use crate::socket::WorldHandle;
use crate::udp::UdpPort;

/// Server options (from the environment in production, set directly in tests).
#[derive(Debug, Clone)]
pub struct Options {
    /// Run the background jobs (leaderboard push, failover monitor).
    pub background_jobs: bool,
    /// How often realm XP totals are pushed to the global leaderboard (Part 1 Table 4: every minute).
    pub leaderboard_interval: Duration,
    /// How often the failover monitor checks each realm primary.
    pub health_interval: Duration,
    /// Where to listen for UDP packets. The server uses its HTTP address (`main.rs`); the default is
    /// any free port on this machine, for tests.
    pub udp_listen: String,
    /// The UDP port to tell the clients, if it isn't the one above.
    pub udp_public_port: Option<u16>,
}

impl Default for Options {
    /// Defaults, overridable with `LEADERBOARD_INTERVAL` and `HEALTH_INTERVAL` (seconds).
    ///
    /// **Inputs:** environment. **Output:** the options.
    fn default() -> Options {
        let secs = |var: &str, default: u64| {
            std::env::var(var)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        Options {
            background_jobs: true,
            leaderboard_interval: Duration::from_secs(secs("LEADERBOARD_INTERVAL", 60)),
            health_interval: Duration::from_secs(secs("HEALTH_INTERVAL", 2)),
            udp_listen: "127.0.0.1:0".into(),
            udp_public_port: None,
        }
    }
}

/// The node currently acting as a realm's primary.
#[derive(Clone)]
pub struct PrimaryNode {
    pub pool: PgPool,
    /// Service name, shown to the client as the data source.
    pub name: String,
}

/// Connections to each node of a realm that can be the primary. Enough for everybody in a full
/// town (the crowd of 30 and a few people) to have a save waiting at once, e.g. while the
/// synchronous standby is away. PostgreSQL itself accepts 60 (`compose.base.yml`).
const REALM_CONNECTIONS: u32 = 40;

/// Connections per node that are kept for looking at its state.
const CHECK_CONNECTIONS: u32 = 3;

/// Everything the server knows about one realm.
pub struct RealmHandle {
    pub realm: Realm,
    primary: RwLock<PrimaryNode>,
    /// The configured primary, to switch back to after `reset_realm.sh`.
    original: PrimaryNode,
    /// Pool on the synchronous standby (the failover target).
    pub standby: PgPool,
    /// Separate pools on the configured primary and on the standby for the failover monitor and the
    /// cluster status. When saves wait for the synchronous standby they can use up the other
    /// pool, and a primary that is only waiting must not look dead.
    pub check_primary: PgPool,
    pub check_standby: PgPool,
    /// Pool on the asynchronous replica (moderator reads, Part 1 Table 4).
    pub replica: PgPool,
    /// Set once the standby has been promoted.
    failed_over: AtomicBool,
    /// Consecutive failed health checks of the current primary.
    pub failures: AtomicU32,
    /// The realm's 2D world.
    pub world: WorldHandle,
}

impl RealmHandle {
    /// The current primary (pool + node name). Cloning a pool is cheap.
    ///
    /// **Inputs:** `self`. **Output:** the primary node.
    pub fn primary(&self) -> PrimaryNode {
        self.primary.read().expect("primary lock").clone()
    }

    /// Makes the standby the realm's primary (after it was promoted).
    ///
    /// **Inputs:** `self`. **Output:** none.
    pub fn switch_to_standby(&self) {
        let node = PrimaryNode {
            pool: self.standby.clone(),
            name: self.realm.standby.service.clone(),
        };
        *self.primary.write().expect("primary lock") = node;
        self.failed_over.store(true, Ordering::SeqCst);
    }

    /// Makes the configured primary the realm's primary again (after the realm was rebuilt).
    ///
    /// **Inputs:** `self`. **Output:** none.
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
            nodes.push(self.realm.standby.service.clone());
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

    /// Whether the realm runs on its promoted standby.
    ///
    /// **Inputs:** `self`. **Output:** `true` after a failover.
    pub fn is_failed_over(&self) -> bool {
        self.failed_over.load(Ordering::SeqCst)
    }
}

/// Shared state of a game server.
#[derive(Clone)]
pub struct AppState {
    pub topo: Arc<Topology>,
    pub region: Arc<Region>,
    pub jwt: JwtKeys,
    /// Global primary (leaderboard push, fallback profile lookups).
    pub global: PgPool,
    /// This region's logical replica of the global profile tables.
    pub profile_replica: PgPool,
    /// Realms of this region, by id, in topology order.
    pub realms: Arc<BTreeMap<String, Arc<RealmHandle>>>,
    /// Realm ids in topology order (BTreeMap sorts by name).
    pub realm_order: Arc<Vec<String>>,
    /// The way for everybody's positions.
    pub udp: Arc<UdpPort>,
    pub opts: Options,
}

impl AppState {
    /// Builds the state for one region. Pools connect lazily, so the server starts even while a
    /// node is down.
    ///
    /// **Inputs:** `topo`; `region_id` – e.g. `eu`; `jwt`; `opts`.
    /// **Output:** the state.
    /// **Errors:** unknown region, malformed connection URL, or the UDP port is taken.
    pub fn new(
        topo: Topology,
        region_id: &str,
        jwt: JwtKeys,
        opts: Options,
    ) -> anyhow::Result<AppState> {
        let region = topo
            .region(region_id)
            .ok_or_else(|| anyhow::anyhow!("region {region_id} is not in the topology"))?
            .clone();
        let mut realms = BTreeMap::new();
        for realm in &region.realms {
            let original = PrimaryNode {
                pool: connect_lazy(&realm.primary, REALM_CONNECTIONS)?,
                name: realm.primary.service.clone(),
            };
            let handle = RealmHandle {
                primary: RwLock::new(original.clone()),
                original,
                failures: AtomicU32::new(0),
                standby: connect_lazy(&realm.standby, REALM_CONNECTIONS)?,
                check_primary: connect_lazy(&realm.primary, CHECK_CONNECTIONS)?,
                check_standby: connect_lazy(&realm.standby, CHECK_CONNECTIONS)?,
                replica: connect_lazy(&realm.replica, 5)?,
                failed_over: AtomicBool::new(false),
                world: WorldHandle::new(),
                realm: realm.clone(),
            };
            realms.insert(realm.id.clone(), Arc::new(handle));
        }
        Ok(AppState {
            global: connect_lazy(&topo.global.primary, 5)?,
            profile_replica: connect_lazy(&region.replica, 10)?,
            realm_order: Arc::new(region.realms.iter().map(|r| r.id.clone()).collect()),
            realms: Arc::new(realms),
            region: Arc::new(region),
            topo: Arc::new(topo),
            jwt,
            udp: Arc::new(UdpPort::bind(&opts.udp_listen, opts.udp_public_port)?),
            opts,
        })
    }

    /// Finds a realm of this region.
    ///
    /// **Inputs:** `id` – realm id from the URL.
    /// **Output:** the handle. **Errors:** 404 if the realm isn't served by this region.
    pub fn realm(&self, id: &str) -> Result<Arc<RealmHandle>, AppError> {
        self.realms.get(id).cloned().ok_or_else(|| {
            AppError::NotFound(format!(
                "realm {id} is not served by region {}",
                self.region.id
            ))
        })
    }

    /// The realms of this region in topology order.
    ///
    /// **Inputs:** `self`. **Output:** the handles.
    pub fn realms_in_order(&self) -> Vec<Arc<RealmHandle>> {
        self.realm_order
            .iter()
            .map(|id| self.realms[id].clone())
            .collect()
    }
}

impl AuthState for AppState {
    /// The JWT keys. **Inputs:** `self`. **Output:** the keys.
    fn jwt(&self) -> &JwtKeys {
        &self.jwt
    }
    /// Profiles come from the regional replica, falling back to the global primary for accounts
    /// that haven't replicated yet. **Inputs:** `self`. **Output:** the pools in order.
    fn profile_pools(&self) -> Vec<PgPool> {
        vec![self.profile_replica.clone(), self.global.clone()]
    }
}
