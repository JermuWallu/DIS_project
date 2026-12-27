//! Game-server state: the region it serves and a pool per database node it uses.
//!
//! A game server reads and writes only the databases of its own region (Part 1 §3.1):
//! - each realm's primary (writes and the player's own reads), standby (failover) and replica
//!   (moderator reads),
//! - the region's logical replica of the global profile tables (friends, leaderboard, profiles),
//! - the global primary only for the leaderboard push, friend requests, the online status, and
//!   accounts created moments ago.

use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use common::auth::{JwtKeys, Role};
use common::backup::Vault;
use common::cluster::Cluster;
use common::db::connect_lazy;
use common::error::AppError;
use common::extract::AuthState;
use common::map::Sight;
use common::topology::{Realm, Region, Topology};
use sqlx::PgPool;

use crate::backup::Upkeep;
use crate::presence::Presence;
use crate::socket::WorldHandle;
use crate::udp::UdpPort;

/// How far the players of each role see others in the town.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sights {
    pub player: Sight,
    pub moderator: Sight,
    /// Unlimited unless set otherwise: admins watch every save start at its player.
    pub admin: Sight,
}

impl Sights {
    /// Reads `SIGHT_PLAYER`, `SIGHT_MODERATOR` and `SIGHT_ADMIN`: tiles beyond the largest view, or
    /// `all`. A value that makes no sense is reported, and the default is used.
    ///
    /// **Inputs:** `read` – looks a variable up. **Output:** the settings.
    fn read(read: impl Fn(&str) -> Option<String>) -> Sights {
        let sight = |var: &str, default: Sight| {
            let Some(text) = read(var) else {
                return default;
            };
            Sight::parse(&text).unwrap_or_else(|| {
                tracing::warn!(%var, value = %text, ?default, "neither tiles nor `all`; using the default");
                default
            })
        };
        Sights {
            player: sight("SIGHT_PLAYER", Sight::Beyond(1)),
            moderator: sight("SIGHT_MODERATOR", Sight::Beyond(1)),
            admin: sight("SIGHT_ADMIN", Sight::All),
        }
    }

    /// The sight of a role. **Inputs:** `role`. **Output:** the sight.
    pub fn of(&self, role: Role) -> Sight {
        match role {
            Role::Player => self.player,
            Role::Moderator => self.moderator,
            Role::Admin => self.admin,
        }
    }
}

/// Server options (from the environment in production, set directly in tests).
#[derive(Debug, Clone)]
pub struct Options {
    /// Run the background jobs (leaderboard push, online status, failover monitor, daily backups).
    pub background_jobs: bool,
    /// How often realm XP totals are pushed to the global leaderboard (Part 1 Table 4: every minute).
    pub leaderboard_interval: Duration,
    /// How often the failover monitor checks each realm primary.
    pub health_interval: Duration,
    /// How often each realm is backed up (Part 1 §4.1: daily).
    pub backup_interval: Duration,
    /// How long players are warned before a realm closes for a restore.
    pub restore_warning: Duration,
    /// Where the backups are kept.
    pub vault: Vault,
    pub sights: Sights,
    /// Where to listen for UDP packets. The server uses its HTTP address (`main.rs`); the default is
    /// any free port on this machine, for tests.
    pub udp_listen: String,
    /// The UDP port to tell the clients, if it isn't the one above.
    pub udp_public_port: Option<u16>,
}

impl Default for Options {
    /// Defaults, overridable with `LEADERBOARD_INTERVAL`, `HEALTH_INTERVAL`, `BACKUP_INTERVAL`
    /// and `RESTORE_WARNING` (seconds), and with the variables of [`Sights`] and [`Vault::from_env`].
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
            backup_interval: Duration::from_secs(secs("BACKUP_INTERVAL", 24 * 60 * 60)),
            restore_warning: Duration::from_secs(secs("RESTORE_WARNING", 10)),
            vault: Vault::from_env(),
            sights: Sights::read(|var| std::env::var(var).ok()),
            udp_listen: "127.0.0.1:0".into(),
            udp_public_port: None,
        }
    }
}

/// Whether players can use a realm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Open,
    /// About to close: those in the town play on, but nobody new gets in.
    Closing,
    /// Nobody is in the town, and all requests are refused.
    Closed,
}

/// Connections to each node of a realm that can be the primary. Enough for everybody in a full
/// town (the crowd of 30 and a few people) to have a save waiting at once, e.g. while the
/// synchronous standby is away. PostgreSQL itself accepts 60 (`compose.base.yml`).
const REALM_CONNECTIONS: u32 = 40;

/// Everything the server knows about one realm. It is used like its [`Cluster`], e.g.
/// `realm.primary()`.
pub struct RealmHandle {
    pub realm: Realm,
    /// Primary and synchronous standby.
    cluster: Cluster,
    /// Pool on the asynchronous replica (moderator reads and backups, Part 1 Table 4).
    pub replica: PgPool,
    /// The realm's 2D world.
    pub world: WorldHandle,
    /// Backups and restores, one at a time.
    pub upkeep: Arc<Upkeep>,
    gate: RwLock<Gate>,
}

impl Deref for RealmHandle {
    type Target = Cluster;

    /// The realm's databases. **Inputs:** `self`. **Output:** the cluster.
    fn deref(&self) -> &Cluster {
        &self.cluster
    }
}

impl RealmHandle {
    /// Whether players can use the realm. **Inputs:** `self`. **Output:** the state.
    pub fn gate(&self) -> Gate {
        *self.gate.read().expect("gate")
    }

    /// Opens or closes the realm. **Inputs:** `gate`. **Output:** none.
    pub(crate) fn set_gate(&self, gate: Gate) {
        *self.gate.write().expect("gate") = gate;
    }
}

/// Shared state of a game server.
#[derive(Clone)]
pub struct AppState {
    pub topo: Arc<Topology>,
    pub region: Arc<Region>,
    pub jwt: JwtKeys,
    /// The global database (leaderboard push, friend requests, online status, fallback profile
    /// lookups). This server only follows a failover; the account service decides.
    pub global: Arc<Cluster>,
    /// This region's logical replica of the global profile tables.
    pub profile_replica: PgPool,
    /// Realms of this region, by id, in topology order.
    pub realms: Arc<BTreeMap<String, Arc<RealmHandle>>>,
    /// Realm ids in topology order (BTreeMap sorts by name).
    pub realm_order: Arc<Vec<String>>,
    /// The way for everybody's positions.
    pub udp: Arc<UdpPort>,
    /// Signs of life from accounts in the menus.
    pub presence: Arc<Presence>,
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
            let handle = RealmHandle {
                cluster: Cluster::new(
                    &realm.id,
                    &realm.primary,
                    &realm.standby,
                    REALM_CONNECTIONS,
                )?,
                replica: connect_lazy(&realm.replica, 5)?,
                world: WorldHandle::new(),
                upkeep: Arc::default(),
                gate: RwLock::new(Gate::Open),
                realm: realm.clone(),
            };
            realms.insert(realm.id.clone(), Arc::new(handle));
        }
        Ok(AppState {
            global: Arc::new(Cluster::new(
                "global",
                &topo.global.primary,
                &topo.global.standby,
                5,
            )?),
            profile_replica: connect_lazy(&region.replica, 10)?,
            realm_order: Arc::new(region.realms.iter().map(|r| r.id.clone()).collect()),
            realms: Arc::new(realms),
            region: Arc::new(region),
            topo: Arc::new(topo),
            jwt,
            presence: Arc::default(),
            udp: Arc::new(UdpPort::bind(&opts.udp_listen, opts.udp_public_port)?),
            opts,
        })
    }

    /// Pool on the node that is the global primary now. **Inputs:** `self`. **Output:** the pool.
    pub fn global_db(&self) -> PgPool {
        self.global.primary().pool
    }

    /// Finds a realm of this region that can be used.
    ///
    /// **Inputs:** `id` – realm id from the URL.
    /// **Output:** the handle.
    /// **Errors:** 404 if the realm isn't served by this region; 503 while it is closed.
    pub fn realm(&self, id: &str) -> Result<Arc<RealmHandle>, AppError> {
        let realm = self.any_realm(id)?;
        if realm.gate() == Gate::Closed {
            return Err(AppError::Unavailable(being_restored(&realm)));
        }
        Ok(realm)
    }

    /// Finds a realm of this region, also while it is closed.
    ///
    /// **Inputs:** `id`. **Output:** the handle. **Errors:** 404 as in [`AppState::realm`].
    pub fn any_realm(&self, id: &str) -> Result<Arc<RealmHandle>, AppError> {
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

/// Why a realm is closed. **Inputs:** `realm`. **Output:** the text for players.
pub(crate) fn being_restored(realm: &RealmHandle) -> String {
    format!("{} is being restored from a backup", realm.realm.name)
}

impl AuthState for AppState {
    /// The JWT keys. **Inputs:** `self`. **Output:** the keys.
    fn jwt(&self) -> &JwtKeys {
        &self.jwt
    }
    /// Profiles come from the regional replica, falling back to the global primary for accounts
    /// that haven't replicated yet. **Inputs:** `self`. **Output:** the pools in order.
    fn profile_pools(&self) -> Vec<PgPool> {
        vec![self.profile_replica.clone(), self.global_db()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Players and moderators see one tile beyond the window, admins everything, unless told
    /// otherwise. Nonsense doesn't change that.
    #[test]
    fn sight_per_role() {
        let usual = Sights::read(|_| None);
        assert_eq!(usual.of(Role::Player), Sight::Beyond(1));
        assert_eq!(usual.of(Role::Moderator), Sight::Beyond(1));
        assert_eq!(usual.of(Role::Admin), Sight::All);
        let set = |var: &str| match var {
            "SIGHT_PLAYER" => Some("5".to_string()),
            "SIGHT_MODERATOR" => Some("all".to_string()),
            _ => Some("everything".to_string()),
        };
        let set = Sights::read(set);
        assert_eq!(set.of(Role::Player), Sight::Beyond(5));
        assert_eq!(set.of(Role::Moderator), Sight::All);
        assert_eq!(set.of(Role::Admin), Sight::All, "the default");
        let short = Sights::read(|_| Some("2".into()));
        assert_eq!(short.of(Role::Admin), Sight::Beyond(2), "admins too");
    }
}
