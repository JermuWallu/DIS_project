//! Keeps the region's copy of the global database connected to whichever node is the global primary
//! (SPEC Decision 15).
//!
//! The copy is a logical subscription. Its place in the stream of changes is kept on the publisher as
//! a replication slot, and the global standby has a synchronised copy of that slot (*failover slots*,
//! PostgreSQL 17). So:
//! - **after a failover** the subscription only needs the new address, and goes on without a gap;
//! - **after a rebuild** of the global cluster its history has begun anew, so the copy is made again
//!   from the start. That takes a second or two, during which it is empty; accounts are then looked up
//!   on the global primary.

use std::time::Duration;

use common::cluster::{Watch, probe};
use common::topology::{Network, Node};
use sqlx::{AssertSqlSafe, PgConnection, PgPool};

use crate::state::AppState;

/// Only one server at a time may change the subscription; any number will do for the lock.
const LOCK: i64 = 7_160_015;

/// Where a database container finds a node. A game server that runs outside of the containers, as in
/// tests, has another way to it.
///
/// **Inputs:** `node`. **Output:** host and port.
fn address(node: &Node) -> (String, u16) {
    let net = match Network::from_env() {
        Network::Host(_) => Network::Docker,
        net => net,
    };
    let (host, port) = node.address(&net);
    (host.to_string(), port)
}

/// Whether a connection string leads to a node. **Inputs:** `conninfo`; `host`, `port`.
/// **Output:** `true` if so.
fn leads_to(conninfo: &str, host: &str, port: u16) -> bool {
    let value = |key: &str| {
        let mut all = conninfo
            .split_whitespace()
            .filter_map(|p| p.split_once('='));
        all.find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
    };
    let default = || "5432".to_string();
    value("host").as_deref() == Some(host)
        && value("port").unwrap_or_else(default) == port.to_string()
}

/// Runs a statement on the regional copy. **Inputs:** `db`, `sql` – made by this module only.
/// **Output:** none. **Errors:** database errors.
async fn run_sql(db: &mut PgConnection, sql: String) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(db).await?;
    Ok(())
}

/// Points the subscription to the current global primary, if it leads somewhere else.
///
/// **Inputs:** `db` – the regional copy; `publisher` – pool on the global primary; `node` – that node;
/// `name` – of the subscription; `failed_over` – the node is the promoted standby.
/// **Output:** what was done, `None` if nothing. **Errors:** database errors.
async fn connect_to(
    db: &mut PgConnection,
    publisher: &PgPool,
    node: &Node,
    name: &str,
    failed_over: bool,
) -> Result<Option<&'static str>, sqlx::Error> {
    let (host, port) = address(node);
    let now: Option<String> =
        sqlx::query_scalar("SELECT subconninfo FROM pg_subscription WHERE subname = $1")
            .bind(name)
            .fetch_optional(&mut *db)
            .await?;
    if now.as_ref().is_some_and(|c| leads_to(c, &host, port)) {
        return Ok(None);
    }
    let password = std::env::var("REPLICATION_PASSWORD").unwrap_or_else(|_| "woah_repl".into());
    let conninfo = format!(
        "host={host} port={port} dbname={} user=replicator password={password} application_name={name}",
        node.db
    );
    let slot: Option<bool> = sqlx::query_scalar(
        "SELECT NOT temporary AND invalidation_reason IS NULL FROM pg_replication_slots
          WHERE slot_name = $1",
    )
    .bind(name)
    .fetch_optional(publisher)
    .await?;
    if failed_over && now.is_some() && slot == Some(true) {
        run_sql(
            db,
            format!("ALTER SUBSCRIPTION {name} CONNECTION '{conninfo}'"),
        )
        .await?;
        return Ok(Some("goes on from the promoted standby"));
    }
    if now.is_some() {
        // Without its slot name, the subscription can be dropped although the old publisher is gone.
        for sql in ["DISABLE", "SET (slot_name = NONE)"] {
            run_sql(db, format!("ALTER SUBSCRIPTION {name} {sql}")).await?;
        }
        run_sql(db, format!("DROP SUBSCRIPTION {name}")).await?;
    }
    if slot.is_some() {
        sqlx::query("SELECT pg_drop_replication_slot($1)")
            .bind(name)
            .execute(publisher)
            .await?;
    }
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT quote_ident(tablename) FROM pg_publication_tables WHERE pubname = 'profile_pub'",
    )
    .fetch_all(publisher)
    .await?;
    run_sql(db, format!("TRUNCATE {}", tables.join(", "))).await?;
    run_sql(
        db,
        format!(
            "CREATE SUBSCRIPTION {name} CONNECTION '{conninfo}' PUBLICATION profile_pub
               WITH (failover = true)"
        ),
    )
    .await?;
    Ok(Some("copied again from the global primary"))
}

/// One round: follows the global primary, and has the regional copy follow it too.
///
/// **Inputs:** `st`. **Output:** none; errors are logged and the next round tries again.
pub async fn check(st: &AppState) {
    st.global.check(Watch::Follow).await;
    // While nobody accepts writes, there is nothing to connect to.
    if probe(st.global.primary_checks()).await != Some(false) {
        return;
    }
    let name = format!("profile_sub_{}", st.region.id);
    let work = async {
        let mut db = st.profile_replica.acquire().await?;
        let mine: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(LOCK)
            .fetch_one(&mut *db)
            .await?;
        if !mine {
            return Ok(None);
        }
        let done = connect_to(
            &mut db,
            st.global.primary_checks(),
            st.global.primary_node(),
            &name,
            st.global.is_failed_over(),
        )
        .await;
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(LOCK)
            .execute(&mut *db)
            .await?;
        done
    };
    match work.await {
        Ok(None) => {}
        Ok(Some(what)) => {
            tracing::warn!(region = %st.region.id, primary = %st.global.primary().name, what, "regional copy of the global database reconnected");
        }
        Err(e) => {
            tracing::warn!(region = %st.region.id, error = %e, "regional copy not reconnected; trying again");
        }
    }
}

/// Background job: a [`check`] every `health_interval`. **Inputs:** `st`. **Output:** never returns.
pub async fn run(st: AppState) {
    let mut clock = tokio::time::interval(st.opts.health_interval);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        clock.tick().await;
        let _ = tokio::time::timeout(Duration::from_secs(60), check(&st)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Host and port must both be the same; the usual port may be left out.
    #[test]
    fn connection_strings() {
        let info = "host=192.168.1.61 port=5401 dbname=global user=replicator password=x";
        assert!(leads_to(info, "192.168.1.61", 5401));
        assert!(!leads_to(info, "192.168.1.61", 5402));
        assert!(!leads_to(info, "192.168.1.6", 5401));
        assert!(!leads_to("dbname=global", "global-primary", 5432));
        assert!(
            leads_to("host=global-primary", "global-primary", 5432),
            "the usual port"
        );
    }
}
