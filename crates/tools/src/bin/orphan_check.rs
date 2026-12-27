//! `orphan_check`: reports characters whose account no longer exists in the global DB
//! (Part 1 §4.1). It only reads; run it regularly, for example from cron. With `--delete` it also
//! removes them, e.g. after the global database was rebuilt from a backup: then newer accounts are
//! gone, but their characters aren't.
//!
//! Usage: `cargo run -p tools --bin orphan_check [-- --delete]`
//! Output: one line per orphan and a summary; exit code 0 when there are none (left), 1 otherwise.

use std::process::ExitCode;

use clap::Parser;
use common::topology::Topology;
use tools::orphans::{delete_orphans, find_orphans};

/// Command-line options.
#[derive(Parser)]
#[command(about = "Finds characters without an account")]
struct Args {
    /// Delete them.
    #[arg(long)]
    delete: bool,
}

/// Entry point: runs the check and prints the result.
///
/// **Inputs:** [`Args`], `topology.toml` and the DB environment (see `common::topology`).
/// **Output:** exit code 0 without orphans, 1 with orphans or when a database can't be read.
#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    tools::init_logging();
    let args = Args::parse();
    let topo = Topology::load_default()?;
    let orphans = find_orphans(&topo).await?;
    for o in &orphans {
        println!(
            "{}: character {} \"{}\" belongs to missing account {}",
            o.realm, o.character_id, o.name, o.account_id
        );
    }
    println!(
        "{} orphaned characters in {} realms",
        orphans.len(),
        topo.realms().count()
    );
    if args.delete && !orphans.is_empty() {
        println!("{} deleted", delete_orphans(&topo, &orphans).await?);
        return Ok(ExitCode::SUCCESS);
    }
    Ok(if orphans.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
