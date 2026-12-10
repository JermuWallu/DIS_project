//! `demo_trades`: shows the trade concurrency control of Part 1 §4.3 on a real realm database.
//!
//! Runs many gold trades at once among a few characters on one realm primary, using the same
//! trade code as the game server (`game_server::play`):
//! - `--ordered` (the game's mode) locks the lower `character_id` first: no deadlocks.
//! - `--unordered` locks sender then receiver: PostgreSQL detects the deadlocks (40P01), cancels
//!   one transaction each time, and the trade is retried until it commits.
//!
//! Either way the total gold of the characters is the same before and after.
//!
//! Usage: `cargo run -p tools --bin demo_trades -- --unordered [--realm ironhollow] [--trades 200]`
//! Output: totals before/after and the counters; exit code 1 if gold changed or a trade failed.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Parser;
use common::db::connect;
use common::topology::Topology;
use game_server::play::{LockOrder, TradeMode, run_trades};
use sqlx::PgPool;
use tracing::info;

/// Command-line options.
#[derive(Parser)]
#[command(about = "Run concurrent gold trades to show deadlock prevention and detection")]
struct Args {
    /// Lock both rows in character_id order (deadlock-free; the default).
    #[arg(long, conflicts_with = "unordered")]
    ordered: bool,
    /// Lock sender first, then receiver (deadlocks happen and are retried).
    #[arg(long)]
    unordered: bool,
    /// Realm whose primary is used.
    #[arg(long, default_value = "ironhollow")]
    realm: String,
    /// Number of trades.
    #[arg(long, default_value_t = 200)]
    trades: usize,
    /// Number of characters trading with each other.
    #[arg(long, default_value_t = 8)]
    characters: i64,
    /// Transactions running at the same time.
    #[arg(long, default_value_t = 8)]
    concurrency: usize,
}

/// Sum of gold of the given characters.
///
/// **Inputs:** `pool`, `ids`. **Output:** the total. **Errors:** database errors.
async fn total_gold(pool: &PgPool, ids: &[i64]) -> anyhow::Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT sum(gold)::bigint FROM character WHERE character_id = ANY($1)")
            .bind(ids)
            .fetch_one(pool)
            .await?,
    )
}

/// Runs the demonstration.
///
/// **Inputs:** [`Args`]. **Output:** a report on stdout; error if gold wasn't conserved.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tools::init_logging();
    let args = Args::parse();
    let order = if args.unordered {
        LockOrder::Unordered
    } else {
        LockOrder::Ordered
    };
    let topo = Topology::load_default()?;
    let (_, realm) = topo
        .realm(&args.realm)
        .with_context(|| format!("unknown realm {}", args.realm))?;
    let pool = connect(&realm.primary, args.concurrency as u32 + 2).await?;

    // Ordinary seeded characters with enough gold (not the fixed demo characters, ids 1–12).
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT character_id FROM character WHERE account_id > 12 AND gold >= 1000
          ORDER BY character_id LIMIT $1",
    )
    .bind(args.characters)
    .fetch_all(&pool)
    .await?;
    if ids.len() < 2 {
        bail!(
            "need at least 2 characters with ≥ 1000 gold on {}",
            args.realm
        );
    }
    let before = total_gold(&pool, &ids).await?;
    println!(
        "{} trades among {} characters on {} ({}), {:?} locking, {} at a time",
        args.trades,
        ids.len(),
        realm.name,
        realm.primary.service,
        order,
        args.concurrency
    );
    println!("total gold before: {before}");

    // With unordered locks, a pause between the two locks makes the race (and deadlocks) reliable.
    let pause = Duration::from_millis(if args.unordered { 30 } else { 5 });
    let mode = TradeMode {
        order,
        pause,
        max_attempts: 10,
    };
    let started = Instant::now();
    let stats = run_trades(&pool, &ids, args.trades, 5, mode, args.concurrency).await;
    let after = total_gold(&pool, &ids).await?;
    info!(?stats, "done");

    println!("committed:          {}", stats.committed);
    println!(
        "deadlocks detected: {} (SQLSTATE 40P01, retried)",
        stats.deadlocks
    );
    println!(
        "lock timeouts:      {} (SQLSTATE 55P03, retried)",
        stats.lock_timeouts
    );
    println!("failed:             {}", stats.failed);
    println!(
        "total gold after:   {after}  ({:.1} s)",
        started.elapsed().as_secs_f64()
    );
    if before != after {
        bail!("gold was NOT conserved: {before} → {after}");
    }
    if stats.failed > 0 {
        bail!("{} trades failed", stats.failed);
    }
    println!("gold conserved ✔");
    Ok(())
}
