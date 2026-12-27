//! Realm failover and cluster status (Part 1 §3.4, SPEC Success Criterion 4).
//!
//! **Failover:** this server watches the primaries of its region's realms and promotes a standby when
//! its primary fails; how, is described in [`common::cluster`].
//!
//! **Status:** `GET /admin/cluster` reports each node's role, whether it is up, and its
//! `sync_state` and lag from the current primary's `pg_stat_replication`.

use axum::Json;
use axum::extract::State;
use common::api::{ClusterGroup, NodeStatus};
use common::auth::Role;
use common::cluster::{Cluster, PROBE_TIMEOUT, Watch, probe};
use common::error::AppError;
use common::extract::AuthUser;
use common::topology::Topology;
use sqlx::PgPool;

use crate::state::{AppState, RealmHandle};

/// Background job: checks every realm of the region every `health_interval`.
///
/// **Inputs:** `st`. **Output:** never returns.
pub async fn run(st: AppState) {
    let mut tick = tokio::time::interval(st.opts.health_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        for h in st.realms_in_order() {
            h.check(Watch::Promote).await;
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

/// Status of a primary, its standby, and whoever else follows them.
///
/// **Inputs:** `topo`; `name` – of the group; `cluster`; `others` – service name, role, and whether it
/// answers, if that is known. **Output:** the group.
async fn group(
    topo: &Topology,
    name: &str,
    cluster: &Cluster,
    others: Vec<(&str, &str, Option<bool>)>,
) -> ClusterGroup {
    let current = cluster.primary().name;
    // At the same time: a node that is down only answers by timing out.
    let (repl, p, s) = tokio::join!(
        replication(topo, cluster.primary_checks()),
        probe(&cluster.check_primary),
        probe(&cluster.check_standby),
    );
    let role_of = |service: &str, configured: &str, state: Option<bool>| {
        if service == current {
            "primary".to_string()
        } else if state == Some(false) {
            "stale primary".to_string()
        } else if state.is_none() && configured == "primary" {
            "failed primary".to_string()
        } else {
            configured.to_string()
        }
    };
    let (primary, standby) = (&cluster.nodes.0.service, &cluster.nodes.1.service);
    let mut nodes = vec![
        follower(primary, &role_of(primary, "primary", p), p.is_some(), &repl),
        follower(standby, &role_of(standby, "standby", s), s.is_some(), &repl),
    ];
    for (service, role, up) in others {
        nodes.push(follower(service, role, up == Some(true), &repl));
    }
    for n in &mut nodes {
        if n.role == "primary" {
            (n.sync_state, n.lag_ms, n.lag_bytes) = (None, None, None);
        }
    }
    let current_up = if current == *primary { p } else { s };
    let status = match (current_up, cluster.is_failed_over()) {
        (None, _) => "down",
        (Some(_), true) => "failover",
        (Some(_), false) => "healthy",
    };
    ClusterGroup {
        name: name.to_string(),
        status: status.into(),
        nodes,
    }
}

/// Status of one realm's three nodes.
///
/// **Inputs:** `st`, `h`. **Output:** the group.
pub async fn realm_group(st: &AppState, h: &RealmHandle) -> ClusterGroup {
    let up = probe(&h.replica).await.is_some();
    let replica = (h.realm.replica.service.as_str(), "replica", Some(up));
    group(&st.topo, &h.realm.id, h, vec![replica]).await
}

/// Status of the global database and its regional copies.
///
/// **Inputs:** `st`. **Output:** the group.
async fn global_group(st: &AppState) -> ClusterGroup {
    let copies = st.topo.regions.iter();
    let copies = copies.map(|r| (r.replica.service.as_str(), "subscriber", None));
    group(&st.topo, "global", &st.global, copies.collect()).await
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
