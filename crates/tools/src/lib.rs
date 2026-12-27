//! Library part of the `tools` crate: code shared by its binaries.
//!
//! - [`crowd`]: players that walk, train and trade by themselves
//! - [`mockgen`]: deterministic mock-data generator used by `seed`
//! - [`orphans`]: cross-database account check used by `orphan_check`
//! - [`townsfolk`]: what stands in the towns of the mock data
//! - [`traffic`]: what the game server sends to one player

pub mod crowd;
pub mod mockgen;
pub mod orphans;
pub mod townsfolk;
pub mod traffic;

/// Password of every seeded account (documented in the README; mock data only).
pub const DEMO_PASSWORD: &str = "woah-demo";

/// Seed of the mock data unless `seed --seed` says otherwise. The crowd uses the same one to know
/// which accounts exist.
pub const DEFAULT_SEED: u64 = 42;

/// Sets up logging for a tool binary (`RUST_LOG` overrides the default `info`).
///
/// **Inputs:** none besides the environment. **Output:** none; installs a global subscriber.
pub fn init_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=error".into()),
        )
        .with_target(false)
        .init();
}
