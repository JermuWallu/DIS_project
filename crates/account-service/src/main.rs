//! Binary entry point of the account service.
//!
//! Environment: `WOAH_LISTEN` (default `0.0.0.0:8080`), `WOAH_JWT_SECRET`, `HEALTH_INTERVAL` and
//! `BACKUP_INTERVAL` (seconds) and the variables of `common::backup::Vault`, and the DB variables described in
//! `common::topology` (`WOAH_DB_NETWORK=docker` inside Compose).

use std::time::Duration;

use account_service::{AppState, app};
use anyhow::Context;
use common::auth::JwtKeys;
use common::backup::Vault;
use common::cluster::Watch;
use common::db::wait_for_sync_standby;
use common::topology::Topology;

/// Starts the HTTP server.
///
/// **Inputs:** environment as above. **Output:** runs until the process is stopped.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let topo = Topology::load_default().context("load topology")?;
    let state = AppState::new(JwtKeys::from_env(), topo.clone())?;
    let global = state.global.clone();
    // Commits on the global primary wait for its sync standby; don't take traffic before it's there.
    // After a failover the promoted standby is alone, and nothing waits.
    loop {
        global.check(Watch::Promote).await;
        if global.is_failed_over() {
            break;
        }
        match wait_for_sync_standby(&global.primary().pool, Duration::from_secs(5)).await {
            Ok(_) => break,
            Err(e) => {
                tracing::warn!(error = %e, "waiting for the global primary and its sync standby");
            }
        }
    }
    let secs = |name: &str, default: u64| {
        let set = std::env::var(name).ok().and_then(|v| v.parse().ok());
        Duration::from_secs(set.unwrap_or(default))
    };
    tokio::spawn(account_service::watch(
        global.clone(),
        secs("HEALTH_INTERVAL", 2),
    ));
    // Resolve deletions left prepared by a crash or a failed phase 2, now and every minute.
    let recovery_topo = topo.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            match account_service::delete::recover(
                &recovery_topo,
                account_service::delete::ABANDONED_AFTER,
                None,
            )
            .await
            {
                Ok(0) => {}
                Ok(n) => tracing::warn!(resolved = n, "2PC recovery resolved prepared deletions"),
                Err(e) => tracing::warn!(error = %e, "2PC recovery skipped"),
            }
        }
    });
    tokio::spawn(account_service::backup::run(
        Vault::from_env(),
        global,
        secs("BACKUP_INTERVAL", 24 * 60 * 60),
    ));
    let listen = std::env::var("WOAH_LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("bind {listen}"))?;
    tracing::info!(%listen, "account service listening");
    axum::serve(listener, app(state)).await?;
    Ok(())
}
