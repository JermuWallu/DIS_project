//! Leaderboard push (Part 1 Table 4): every `LEADERBOARD_INTERVAL` the game server sums
//! `total_xp` per account over its region's realms and upserts the totals on the global primary.
//! Logical replication then carries them to every regional replica (eventual consistency).

use std::collections::HashMap;

use common::error::AppError;

use crate::state::AppState;

/// Pushes this region's XP totals to the global leaderboard.
///
/// Reads every realm primary of the region first; if one is unreachable the push is skipped,
/// so a partial sum never overwrites a correct total. Accounts deleted in the meantime are
/// skipped (`WHERE EXISTS`), and entries for accounts with no characters left are removed.
///
/// **Inputs:** `st` – game-server state.
/// **Output:** the number of accounts with an entry for this region.
/// **Errors:** database errors (realm or global primary unreachable).
pub async fn push_leaderboard(st: &AppState) -> Result<usize, AppError> {
    let mut totals: HashMap<i64, i64> = HashMap::new();
    for h in st.realms_in_order() {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT account_id, sum(total_xp)::bigint FROM character GROUP BY account_id",
        )
        .fetch_all(&h.primary().pool)
        .await?;
        for (account, xp) in rows {
            *totals.entry(account).or_default() += xp;
        }
    }
    let (accounts, xps): (Vec<i64>, Vec<i64>) = totals.into_iter().unzip();
    let mut tx = st.global_db().begin().await?;
    sqlx::query(
        "INSERT INTO leaderboard_entry (account_id, region_id, total_xp)
         SELECT u.account_id, $3, u.xp FROM UNNEST($1::bigint[], $2::bigint[]) AS u(account_id, xp)
          WHERE EXISTS (SELECT 1 FROM account_profile p WHERE p.account_id = u.account_id)
         ON CONFLICT (account_id, region_id) DO UPDATE
            SET total_xp = EXCLUDED.total_xp, updated_at = now()
          WHERE leaderboard_entry.total_xp <> EXCLUDED.total_xp",
    )
    .bind(&accounts)
    .bind(&xps)
    .bind(&st.region.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM leaderboard_entry WHERE region_id = $1 AND account_id <> ALL($2)")
        .bind(&st.region.id)
        .bind(&accounts)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(accounts.len())
}

/// Background job: runs [`push_leaderboard`] every `leaderboard_interval`.
///
/// **Inputs:** `st`. **Output:** never returns; errors are logged and the next cycle retries.
pub async fn run(st: AppState) {
    let mut tick = tokio::time::interval(st.opts.leaderboard_interval);
    loop {
        tick.tick().await;
        match push_leaderboard(&st).await {
            Ok(n) => tracing::info!(region = %st.region.id, accounts = n, "leaderboard pushed"),
            Err(e) => {
                tracing::warn!(region = %st.region.id, error = %e, "leaderboard push skipped")
            }
        }
    }
}
