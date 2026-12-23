//! Library part of the `tools` crate: code shared by its binaries.
//!
//! - [`mockgen`]: deterministic mock-data generator used by `seed`
//! - [`orphans`]: cross-database account check used by `orphan_check`

pub mod mockgen;
pub mod orphans;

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
