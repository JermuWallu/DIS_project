//! Binary entry point of the account service.
//!
//! Environment: `WOAH_LISTEN` (default `0.0.0.0:8080`), `WOAH_JWT_SECRET`, and the DB variables
//! described in `common::topology` (`WOAH_DB_NETWORK=docker` inside Compose).

use std::time::Duration;

use account_service::{AppState, app};
use anyhow::Context;
use common::auth::JwtKeys;
use common::db::{connect_lazy, wait_for_sync_standby};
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
    let global = connect_lazy(&topo.global.primary, 10)?;
    // Commits on the global primary wait for its sync standby; don't take traffic before it's there.
    while let Err(e) = wait_for_sync_standby(&global, Duration::from_secs(5)).await {
        tracing::warn!(error = %e, "waiting for the global primary and its sync standby");
    }
    let listen = std::env::var("WOAH_LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("bind {listen}"))?;
    tracing::info!(%listen, "account service listening");
    axum::serve(
        listener,
        app(AppState::new(global, JwtKeys::from_env(), topo)),
    )
    .await?;
    Ok(())
}
