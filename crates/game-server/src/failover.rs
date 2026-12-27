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
use common::cluster::{PROBE_TIMEOUT, Watch, probe};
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
