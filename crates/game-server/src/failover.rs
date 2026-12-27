//! Realm failover and cluster status (Part 1 §3.4, SPEC Success Criterion 4).
//!
//! **Monitor:** every `HEALTH_INTERVAL` the game server checks each realm primary of its region.
//! After [`FAILS_BEFORE_PROMOTION`] failed checks in a row it promotes that realm's synchronous
//! standby (`pg_promote`), clears `synchronous_standby_names` on it (otherwise every commit would
//! wait for a standby that no longer exists), and sends all realm traffic there. Because the
//! standby was synchronous, every committed transaction is already on it: no data is lost.
//!
//! A standby that is found already promoted always wins over the configured primary: an old
//! primary that is started again (e.g. by `docker compose up`) is writable but on the old timeline,
//! missing every write since the failover.
//!
//! The checks have connections of their own: while the *standby* is away every commit waits for it,
//! and a primary whose other connections are all taken by waiting commits is not dead.
//!
//! When the realm has been rebuilt (`scripts/reset_realm.sh`: the configured primary is writable
//! again and the standby follows it), the monitor switches back to the configured primary.
//!
//! **Status:** `GET /admin/cluster` reports each node's role, whether it is up, and its
//! `sync_state` and lag from the current primary's `pg_stat_replication`.

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use common::api::{ClusterGroup, NodeStatus};
use common::auth::Role;
use common::error::AppError;
use common::extract::AuthUser;
use common::topology::Topology;
use sqlx::PgPool;

use crate::state::{AppState, RealmHandle};

/// Failed health checks in a row before the standby is promoted.
pub const FAILS_BEFORE_PROMOTION: u32 = 2;

/// Time allowed for one health check.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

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

/// Promotes a realm's standby and switches the realm to it.
///
/// **Inputs:** `h` – the realm. **Output:** `true` if the realm now runs on the standby. After a
/// `false` the monitor's next round tries again, and goes on where this one stopped.
pub async fn fail_over(h: &RealmHandle) -> bool {
    let realm = &h.realm.id;
    match probe(&h.check_standby).await {
        None => {
            tracing::error!(%realm, "primary and standby are both down; cannot fail over");
            return false;
        }
        Some(true) => {
            tracing::warn!(%realm, standby = %h.realm.standby.service, "primary is down; promoting the standby");
            // Another game server may promote at the same moment; the error is then harmless.
            if let Err(e) = sqlx::query("SELECT pg_promote(true, 30)")
                .execute(&h.standby)
                .await
            {
                tracing::warn!(%realm, error = %e, "pg_promote failed; checking whether the standby was promoted anyway");
            }
        }
        Some(false) => tracing::info!(%realm, "standby is already promoted"),
    }
    for _ in 0..60 {
        if probe(&h.check_standby).await == Some(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if probe(&h.check_standby).await != Some(false) {
        tracing::error!(%realm, "standby did not leave recovery");
        return false;
    }
    // The new primary has no synchronous standby: commit locally instead of waiting forever. Until
    // that is set, no traffic may go there, or every save would hang.
    for sql in [
        "ALTER SYSTEM SET synchronous_standby_names = ''",
        "SELECT pg_reload_conf()",
    ] {
        if let Err(e) = sqlx::query(sql).execute(&h.standby).await {
            tracing::error!(%realm, error = %e, sql, "could not reconfigure the promoted standby");
            return false;
        }
    }
    h.switch_to_standby();
    tracing::warn!(%realm, primary = %h.realm.standby.service, "failover complete");
    true
}

/// One monitor round for one realm.
///
/// **Inputs:** `h`. **Output:** none; may fail over or switch back.
pub async fn check_realm(h: &RealmHandle) {
    if h.is_failed_over() {
        // Rebuilt by reset_realm.sh: the configured primary is writable and the standby follows.
        if probe(&h.check_primary).await == Some(false)
            && probe(&h.check_standby).await == Some(true)
        {
            h.switch_to_original();
            tracing::info!(realm = %h.realm.id, "realm rebuilt; back on the configured primary");
        }
        return;
    }
    // A standby that is not in recovery was promoted (by us before a restart, or by another
    // server): it has the newest data, even if the old primary is running again.
    if probe(&h.check_standby).await == Some(false) {
        tracing::warn!(realm = %h.realm.id, "standby is already promoted; using it");
        fail_over(h).await;
        return;
    }
    if probe(h.primary_checks()).await == Some(false) {
        h.failures.store(0, Ordering::SeqCst);
        return;
    }
    let fails = h.failures.fetch_add(1, Ordering::SeqCst) + 1;
    tracing::warn!(realm = %h.realm.id, fails, "realm primary health check failed");
    if fails >= FAILS_BEFORE_PROMOTION {
        fail_over(h).await;
    }
}

/// Background job: checks every realm of the region every `health_interval`.
///
/// **Inputs:** `st`. **Output:** never returns.
pub async fn run(st: AppState) {
    let mut tick = tokio::time::interval(st.opts.health_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        for h in st.realms_in_order() {
            check_realm(&h).await;
        }
    }
}

/// Maps a `pg_stat_replication.application_name` to a node name.
///
/// **Inputs:** `topo`; `app` – e.g. `silverpine_standby` or `profile_sub_eu`.
/// **Output:** e.g. `silverpine-standby` or `global-replica-eu`.
pub fn node_for_app(topo: &Topology, app: &str) -> String {
    topo.regions
        .iter()
        .find(|r| app == format!("profile_sub_{}", r.id))
        .map(|r| r.replica.service.clone())
        .unwrap_or_else(|| app.replace('_', "-"))
}

/// Replication rows of a primary: `(node, sync_state, lag_ms, lag_bytes)`.
type ReplRow = (String, String, i64, i64);

/// Reads `pg_stat_replication` on a primary.
///
/// **Inputs:** `topo`, `pool`. **Output:** one row per connected follower (empty if down).
async fn replication(topo: &Topology, pool: &PgPool) -> Vec<ReplRow> {
    let q = sqlx::query_as::<_, (String, String, i64, i64)>(
        "SELECT application_name, sync_state,
                coalesce((extract(epoch FROM replay_lag) * 1000)::bigint, 0),
                coalesce(pg_wal_lsn_diff(pg_current_wal_lsn(), replay_lsn)::bigint, 0)
           FROM pg_stat_replication",
    )
    .fetch_all(pool);
    match tokio::time::timeout(PROBE_TIMEOUT, q).await {
        Ok(Ok(rows)) => rows
            .into_iter()
            .map(|(app, s, ms, b)| (node_for_app(topo, &app), s, ms, b))
            .collect(),
        _ => Vec::new(),
    }
}

/// Builds a follower's status from the primary's replication rows.
///
/// **Inputs:** `service`, `role`, `up`, `repl`. **Output:** the node status.
fn follower(service: &str, role: &str, up: bool, repl: &[ReplRow]) -> NodeStatus {
    let row = repl.iter().find(|r| r.0 == service);
    NodeStatus {
        service: service.to_string(),
        role: role.to_string(),
        up: up || row.is_some(),
        sync_state: row.map(|r| r.1.clone()),
        lag_ms: row.map(|r| r.2),
        lag_bytes: row.map(|r| r.3),
    }
}

/// Status of one realm's three nodes.
///
/// **Inputs:** `st`, `h`. **Output:** the group.
pub async fn realm_group(st: &AppState, h: &RealmHandle) -> ClusterGroup {
    let current = h.primary();
    // At the same time: a node that is down only answers by timing out.
    let (repl, p, s, r) = tokio::join!(
        replication(&st.topo, h.primary_checks()),
        probe(&h.check_primary),
        probe(&h.check_standby),
        probe(&h.replica),
    );
    let role_of = |service: &str, configured: &str, state: Option<bool>| {
        if service == current.name {
            "primary".to_string()
        } else if state == Some(false) {
            "stale primary".to_string()
        } else if state.is_none() && configured == "primary" {
            "failed primary".to_string()
        } else {
            configured.to_string()
        }
    };
    let names = (
        &h.realm.primary.service,
        &h.realm.standby.service,
        &h.realm.replica.service,
    );
    let mut nodes = vec![
        follower(names.0, &role_of(names.0, "primary", p), p.is_some(), &repl),
        follower(names.1, &role_of(names.1, "standby", s), s.is_some(), &repl),
        follower(names.2, &role_of(names.2, "replica", r), r.is_some(), &repl),
    ];
    for n in &mut nodes {
        if n.role == "primary" {
            (n.sync_state, n.lag_ms, n.lag_bytes) = (None, None, None);
        }
    }
    let current_up = if current.name == *names.0 {
        p.is_some()
    } else {
        s.is_some()
    };
    let status = match (current_up, h.is_failed_over()) {
        (false, _) => "down",
        (true, true) => "failover",
        (true, false) => "healthy",
    };
    ClusterGroup {
        name: h.realm.id.clone(),
        status: status.into(),
        nodes,
    }
}

/// Status of the global group, seen from the global primary.
///
/// **Inputs:** `st`. **Output:** the group.
async fn global_group(st: &AppState) -> ClusterGroup {
    let g = &st.topo.global;
    let up = probe(&st.global).await.is_some();
    let repl = replication(&st.topo, &st.global).await;
    let mut nodes = vec![NodeStatus {
        service: g.primary.service.clone(),
        role: "primary".into(),
        up,
        sync_state: None,
        lag_ms: None,
        lag_bytes: None,
    }];
    nodes.push(follower(&g.standby.service, "standby", false, &repl));
    for r in &st.topo.regions {
        nodes.push(follower(&r.replica.service, "subscriber", false, &repl));
    }
    ClusterGroup {
        name: "global".into(),
        status: if up { "healthy" } else { "down" }.into(),
        nodes,
    }
}

/// `GET /admin/cluster`: health and replication of the global DB and of this region's realms.
/// Admin only.
///
/// **Inputs:** bearer token. **Output:** one [`ClusterGroup`] per group. **Errors:** 401/403.
pub async fn cluster(
    State(st): State<AppState>,
    user: AuthUser,
) -> Result<Json<Vec<ClusterGroup>>, AppError> {
    user.require(Role::Admin)?;
    let mut out = vec![global_group(&st).await];
    for h in st.realms_in_order() {
        out.push(realm_group(&st, &h).await);
    }
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Physical followers map by name; logical subscribers map to their region's replica.
    #[test]
    fn app_names() {
        let topo = Topology::load_default().unwrap();
        assert_eq!(
            node_for_app(&topo, "silverpine_standby"),
            "silverpine-standby"
        );
        assert_eq!(node_for_app(&topo, "profile_sub_eu"), "global-replica-eu");
        assert_eq!(node_for_app(&topo, "profile_sub_na"), "global-replica-na");
    }
}
