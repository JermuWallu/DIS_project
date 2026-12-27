//! Regional game server (Part 1 §3.1 regional layer). One process per region (`--region eu|na`).
//!
//! Endpoints so far:
//! - `GET /realms` – realms of this region with status (Fig 2)
//! - `GET|POST /realms/{realm}/characters` – the caller's characters; create one (Fig 2)
//! - `GET /realms/{realm}/chat` – earlier realm chat (SPEC Assumption 8)
//! - `GET|POST|DELETE /realms/{realm}/guild` – a character's guild; found or disband one
//! - `PUT|DELETE /realms/{realm}/guild/members/{member}` – ranks; send away or leave
//! - `GET /realms/{realm}/world` – WebSocket of the 2D world: walk, train, trade, chat, inspect
//!   (SPEC S2 and Decision 10)
//! - `GET /mod/accounts/{id}/realms`, `GET /mod/characters?name=` – moderator reads from the realm
//!   async replicas (S3)
//! - `GET|POST /admin/realms/{realm}/entities`, `PATCH|DELETE …/{id}` – world editor (S4)
//! - `GET|POST /admin/realms/{realm}/backups`, `DELETE …/{id}`, `POST …/{id}/restore` – backups of a
//!   realm (S4)
//! - `GET /admin/cluster` – node roles, sync state and lag (Fig 4)
//! - `GET /friends`, `GET /leaderboard` – from the regional replica of the global DB (Fig 2)
//! - `DELETE /friends/{account}` – ends a friendship, on the global primary
//!
//! Background jobs: the leaderboard push ([`leaderboard`]), who is online ([`presence`]), the failover
//! monitor ([`failover`]), the region's copy of the global database ([`subscription`]) and the daily
//! backups ([`backup`]).
//! Each realm's 2D world has its own loop ([`socket`]) that applies the rules in [`tick`]. Positions
//! travel over UDP ([`udp`]), on the same port number.

pub mod backup;
pub mod chat;
pub mod failover;
pub mod friends;
pub mod guild;
mod jobs;
pub mod leaderboard;
pub mod moderation;
pub mod play;
pub mod presence;
pub mod realms;
pub mod saves;
pub mod social;
pub mod socket;
pub mod state;
pub mod subscription;
pub mod tick;
pub mod udp;
pub mod world;

use axum::Router;
use axum::routing::{delete, get, patch, post, put};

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
        .route("/realms/{realm}/chat", get(chat::read_chat))
        .route(
            "/realms/{realm}/guild",
            get(guild::show).post(guild::create).delete(guild::end),
        )
        .route(
            "/realms/{realm}/guild/members/{member}",
            put(guild::rank_member).delete(guild::remove_member),
        )
        .route("/realms/{realm}/world", get(socket::world))
        .route("/mod/accounts/{id}/realms", get(moderation::account_realms))
        .route("/mod/characters", get(moderation::find_characters))
        .route(
            "/admin/realms/{realm}/entities",
            get(world::list).post(world::spawn),
        )
        .route(
            "/admin/realms/{realm}/entities/{id}",
            patch(world::edit).delete(world::remove),
        )
        .route(
            "/admin/realms/{realm}/backups",
            get(backup::list).post(backup::create),
        )
        .route("/admin/realms/{realm}/backups/{id}", delete(backup::remove))
        .route(
            "/admin/realms/{realm}/backups/{id}/restore",
            post(backup::start_restore),
        )
        .route("/admin/cluster", get(failover::cluster))
        .route("/friends", get(social::friends))
        .route("/friends/{account}", delete(friends::unfriend))
        .route("/leaderboard", get(social::leaderboard))
        .with_state(state)
}

/// Liveness check. **Inputs:** none. **Output:** `"ok"`.
async fn health() -> &'static str {
    "ok"
}

/// Starts the background jobs of a game server: the leaderboard push (Part 1 Table 4), the online
/// status, the realm failover monitor (§3.4), and the daily backups (§4.1).
///
/// **Inputs:** `state`. **Output:** none; jobs run as tokio tasks (skipped when
/// `opts.background_jobs` is false, as in tests).
pub fn spawn_background_jobs(state: &AppState) {
    if state.opts.background_jobs {
        tokio::spawn(leaderboard::run(state.clone()));
        tokio::spawn(presence::run(state.clone()));
        tokio::spawn(failover::run(state.clone()));
        tokio::spawn(subscription::run(state.clone()));
        tokio::spawn(backup::run(state.clone()));
    }
}
