//! `crowd`: fills a realm's 2D town with players that walk, train and trade by themselves.
//!
//! They connect like real clients, over the account service and the game server, so this works from
//! any machine that can reach them. Write "give me money" in the chat and they all trade with you.
//!
//! Usage: `cargo run -p tools --bin crowd -- silverpine --count 30`, or `scripts/crowd.sh`.
//! Runs until it is stopped (Ctrl+C); the server then removes the players.

use std::sync::atomic::AtomicBool;

use clap::Parser;
use tools::crowd::{Crowd, run};

/// Command-line options.
#[derive(Parser)]
#[command(about = "Fill a realm with players that walk, train and trade by themselves")]
struct Args {
    /// Realm to visit.
    #[arg(default_value = "silverpine")]
    realm: String,
    /// Number of players.
    #[arg(long, default_value_t = 30)]
    count: usize,
    /// Base URL of the account service.
    #[arg(
        long,
        env = "WOAH_ACCOUNT_URL",
        default_value = "http://localhost:8080"
    )]
    account_url: String,
    /// Only walk and trade, don't train.
    #[arg(long)]
    no_training: bool,
    /// Seed the mock data was made with.
    #[arg(long, default_value_t = tools::DEFAULT_SEED)]
    seed: u64,
}

/// Entry point. **Inputs:** [`Args`]. **Output:** runs until stopped.
fn main() -> anyhow::Result<()> {
    tools::init_logging();
    let args = Args::parse();
    let crowd = Crowd {
        account_url: args.account_url,
        realm: args.realm,
        count: args.count,
        train: !args.no_training,
        seed: args.seed,
    };
    let played = run(&crowd, &AtomicBool::new(false))?;
    tracing::info!(played, "everybody has left");
    Ok(())
}
