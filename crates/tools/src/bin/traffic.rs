//! `traffic`: joins a realm's town as a player and prints how much data the game server sends.
//!
//! It connects like a real client, so it works from any machine that can reach the services. Run
//! `scripts/crowd.sh` first to have company.
//!
//! Usage: `cargo run -p tools --bin traffic -- silverpine --seconds 20`.

use std::time::Duration;

use clap::Parser;
use tools::traffic::watch;

/// Command-line options.
#[derive(Parser)]
#[command(about = "Measure what the game server sends to one player")]
struct Args {
    /// Realm to visit.
    #[arg(default_value = "silverpine")]
    realm: String,
    /// How long to watch.
    #[arg(long, default_value_t = 20)]
    seconds: u64,
    /// Player to log in as; needs a character on the realm.
    #[arg(long, default_value = "aria@woah.test")]
    email: String,
    /// Throw away this percentage of the UDP packets.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=100))]
    udp_loss: u8,
    /// Base URL of the account service.
    #[arg(
        long,
        env = "WOAH_ACCOUNT_URL",
        default_value = "http://localhost:8080"
    )]
    account_url: String,
}

/// Entry point. **Inputs:** [`Args`]. **Output:** the report on standard output.
fn main() -> anyhow::Result<()> {
    tools::init_logging();
    let args = Args::parse();
    let time = Duration::from_secs(args.seconds);
    let report = watch(
        &args.account_url,
        &args.realm,
        &args.email,
        args.udp_loss,
        time,
    )?;
    println!("{report}");
    Ok(())
}
