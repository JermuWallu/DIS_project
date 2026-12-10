//! Regional game server (Part 1 §3.1 regional layer). One process per region (`--region eu|na`).
//!
//! Endpoints so far:
//! - `GET /realms` – realms of this region with status (Fig 2)
//! - `GET|POST /realms/{realm}/characters` – the caller's characters; create one (Fig 2)
//! - `GET /friends`, `GET /leaderboard` – from the regional replica of the global DB (Fig 2)

pub mod realms;
pub mod social;
pub mod state;

use axum::Router;
use axum::routing::get;

pub use state::{AppState, Options};

/// Builds the router with every endpoint.
///
/// **Inputs:** `state`. **Output:** the axum [`Router`].
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/realms", get(realms::list_realms))
        .route(
            "/realms/{realm}/characters",
            get(realms::my_characters).post(realms::create_character),
        )
        .route("/friends", get(social::friends))
        .route("/leaderboard", get(social::leaderboard))
        .with_state(state)
}

/// Liveness check. **Inputs:** none. **Output:** `"ok"`.
async fn health() -> &'static str {
    "ok"
}

/// Starts the background jobs of a game server (none yet; the leaderboard push and the
/// failover monitor are added with their tasks).
///
/// **Inputs:** `state`. **Output:** none; jobs run as tokio tasks.
pub fn spawn_background_jobs(state: &AppState) {
    let _ = state.opts.background_jobs;
}
