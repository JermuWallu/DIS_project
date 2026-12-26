//! Regional game server (Part 1 §3.1 regional layer). One process per region (`--region eu|na`).
//!
//! Endpoints so far:
//! - `GET /realms` – realms of this region with status (Fig 2)
//! - `GET|POST /realms/{realm}/characters` – the caller's characters; create one (Fig 2)
//! - `POST /realms/{realm}/characters/{id}/train`, `POST /realms/{realm}/trade` – play (S2)
//! - `GET|POST /realms/{realm}/chat` – realm chat (SPEC Assumption 8)
//! - `GET /realms/{realm}/world` – WebSocket of the 2D world (SPEC Decision 10)
//! - `GET /mod/accounts/{id}/realms` – moderator reads from the realm async replicas (S3)
//! - `GET|POST /admin/realms/{realm}/entities`, `PATCH|DELETE …/{id}` – world editor (S4)
//! - `GET /admin/cluster` – node roles, sync state and lag (Fig 4)
//! - `GET /friends`, `GET /leaderboard` – from the regional replica of the global DB (Fig 2)
//!
//! Background jobs: the leaderboard push ([`leaderboard`]) and the failover monitor ([`failover`]).
//! Each realm's 2D world has its own loop ([`socket`]) that applies the rules in [`tick`].

pub mod chat;
pub mod failover;
pub mod leaderboard;
pub mod moderation;
pub mod play;
pub mod realms;
pub mod social;
pub mod socket;
pub mod state;
pub mod tick;
pub mod world;

use axum::Router;
use axum::routing::{get, patch, post};

pub use state::{AppState, Options};

/// Builds the router with every endpoint and starts the realms' 2D worlds.
///
/// **Inputs:** `state`. **Output:** the axum [`Router`]. Must be called inside a tokio runtime.
pub fn app(state: AppState) -> Router {
    socket::start_worlds(&state);
    Router::new()
        .route("/health", get(health))
        .route("/realms", get(realms::list_realms))
        .route(
            "/realms/{realm}/characters",
            get(realms::my_characters).post(realms::create_character),
        )
        .route("/realms/{realm}/characters/{id}/train", post(play::train))
        .route("/realms/{realm}/trade", post(play::trade))
        .route(
            "/realms/{realm}/chat",
            get(chat::read_chat).post(chat::post_chat),
        )
        .route("/realms/{realm}/world", get(socket::world))
        .route("/mod/accounts/{id}/realms", get(moderation::account_realms))
        .route(
            "/admin/realms/{realm}/entities",
            get(world::list).post(world::spawn),
        )
        .route(
            "/admin/realms/{realm}/entities/{id}",
            patch(world::edit).delete(world::remove),
        )
        .route("/admin/cluster", get(failover::cluster))
        .route("/friends", get(social::friends))
        .route("/leaderboard", get(social::leaderboard))
        .with_state(state)
}

/// Liveness check. **Inputs:** none. **Output:** `"ok"`.
async fn health() -> &'static str {
    "ok"
}

/// Starts the background jobs of a game server: the leaderboard push (Part 1 Table 4) and the
/// realm failover monitor (§3.4).
///
/// **Inputs:** `state`. **Output:** none; jobs run as tokio tasks (skipped when
/// `opts.background_jobs` is false, as in tests).
pub fn spawn_background_jobs(state: &AppState) {
    if state.opts.background_jobs {
        tokio::spawn(leaderboard::run(state.clone()));
        tokio::spawn(failover::run(state.clone()));
    }
}
