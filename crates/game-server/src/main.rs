//! Binary entry point of a regional game server.
//!
//! Usage: `game-server --region eu` (or `WOAH_REGION`). Listens on the region's
//! `game_server_port` from `topology.toml` unless `WOAH_LISTEN` is set: TCP for HTTP and the
//! WebSockets, UDP for the positions.

use anyhow::Context;
use clap::Parser;
use common::auth::JwtKeys;
use common::topology::Topology;
use game_server::{AppState, Options, app};

/// Command-line options.
#[derive(Parser)]
#[command(about = "WOAH regional game server")]
struct Args {
    /// Region to serve (`eu` or `na`).
    #[arg(long, env = "WOAH_REGION")]
    region: String,
}

/// Starts the game server and its background jobs.
///
/// **Inputs:** [`Args`] and the environment. **Output:** runs until stopped.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=error".into()),
        )
        .init();
    let args = Args::parse();
    let topo = Topology::load_default().context("load topology")?;
    let region = topo
        .region(&args.region)
        .with_context(|| format!("region {} is not in the topology", args.region))?;
    let listen = std::env::var("WOAH_LISTEN")
        .unwrap_or_else(|_| format!("0.0.0.0:{}", region.game_server_port));
    let opts = Options {
        udp_listen: listen.clone(),
        ..Options::default()
    };
    let state = AppState::new(topo, &args.region, JwtKeys::from_env(), opts)?;
    game_server::spawn_background_jobs(&state);
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("bind {listen}"))?;
    tracing::info!(region = %args.region, %listen, "game server listening");
    axum::serve(listener, app(state)).await?;
    Ok(())
}
