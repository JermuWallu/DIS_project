//! Play actions (SPEC Assumption 1): *train* a skill and *trade* gold, with the concurrency
//! control of Part 1 §4.3.
//!
//! - **Locking:** a trade locks both character rows with `SELECT … FOR UPDATE` until commit.
//! - **Prevention:** [`LockOrder::Ordered`] always locks the lower `character_id` first, so two
//!   trades can never wait for each other in a cycle.
//! - **Detection:** with [`LockOrder::Unordered`] (used only by `demo_trades` to show the
//!   problem) PostgreSQL detects the cycle after `deadlock_timeout` (1 s), cancels one transaction
//!   with SQLSTATE 40P01, and [`trade_with_retry`] runs it again.
//! - **Timeouts:** `lock_timeout` (3 s, longer than `deadlock_timeout` so deadlocks are reported as
//!   deadlocks) cancels a transaction that waits too long (55P03); it is retried as well.
//!
//! All of it runs on the realm's synchronous primary, so a committed trade is also on the standby.

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use common::api::{CharacterInfo, Sourced, TradeRequest, TradeResult, TrainRequest};
use common::error::{AppError, sqlstate};
use common::extract::AuthUser;
use common::game::{gold_for_training, level_for_xp};
use common::static_data::skill;
use sqlx::PgPool;

use crate::realms::load_characters;
use crate::state::AppState;

/// In which order a trade locks its two character rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockOrder {
    /// Lowest `character_id` first: deadlock-free (used by the game server).
    Ordered,
    /// Sender first, then receiver: can deadlock (only for the `demo_trades` demonstration).
    Unordered,
}

/// Counters for one or many trade attempts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TradeStats {
    pub committed: u32,
    /// Attempts cancelled by PostgreSQL's deadlock detector (40P01).
    pub deadlocks: u32,
    /// Attempts cancelled by `lock_timeout` (55P03).
    pub lock_timeouts: u32,
    /// Attempts that were run again after a deadlock or timeout.
    pub retries: u32,
    /// Trades that finally failed (rule violations or retries exhausted).
    pub failed: u32,
}

impl TradeStats {
    /// Adds another set of counters to this one.
    ///
    /// **Inputs:** `other`. **Output:** none; `self` is updated.
    pub fn add(&mut self, other: &TradeStats) {
        self.committed += other.committed;
        self.deadlocks += other.deadlocks;
        self.lock_timeouts += other.lock_timeouts;
        self.retries += other.retries;
        self.failed += other.failed;
    }
}

/// One gold transfer.
#[derive(Debug, Clone, Copy)]
pub struct Trade {
    /// Account that must own `from` (`None` skips the check, for tools).
    pub owner: Option<i64>,
    pub from: i64,
    pub to: i64,
    /// Gold to move (> 0).
    pub amount: i64,
}

/// How a trade locks and retries.
#[derive(Debug, Clone, Copy)]
pub struct TradeMode {
    pub order: LockOrder,
    /// Sleep between the two row locks (0 in the game; > 0 makes the demo's deadlocks reliable).
    pub pause: Duration,
    /// Attempts before giving up (≥ 1).
    pub max_attempts: u32,
}

impl TradeMode {
    /// The mode used by the game server: ordered locks, no pause, 3 attempts.
    ///
    /// **Inputs:** none. **Output:** the mode.
    pub fn game() -> TradeMode {
        TradeMode {
            order: LockOrder::Ordered,
            pause: Duration::ZERO,
            max_attempts: 3,
        }
    }
}

/// Runs one trade attempt in its own transaction.
///
/// **Inputs:** `pool` – realm primary; `t` – the transfer; `mode` – lock order and pause.
/// **Output:** the balances after commit.
/// **Errors:** 404 unknown character, 403 not the owner, 422 not enough gold, or the raw database
/// error (40P01 / 55P03 are retried by [`trade_with_retry`]).
pub async fn trade_once(pool: &PgPool, t: Trade, mode: TradeMode) -> Result<TradeResult, AppError> {
    let Trade {
        owner,
        from,
        to,
        amount,
    } = t;
    let (order, pause) = (mode.order, mode.pause);
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '3s'")
        .execute(&mut *tx)
        .await?;
    let lock_order = match order {
        LockOrder::Ordered if to < from => [to, from],
        _ => [from, to],
    };
    let mut from_row = None;
    for (i, id) in lock_order.iter().enumerate() {
        let row: Option<(i64, i64)> = sqlx::query_as(
            "SELECT account_id, gold FROM character WHERE character_id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let row = row
            .ok_or_else(|| AppError::NotFound(format!("character {id} not found on this realm")))?;
        if *id == from {
            from_row = Some(row);
        }
        if i == 0 && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
    }
    let (from_owner, from_gold) = from_row.expect("from was locked");
    if owner.is_some_and(|o| o != from_owner) {
        return Err(AppError::Forbidden(
            "you can only send gold from your own characters".into(),
        ));
    }
    if from_gold < amount {
        return Err(AppError::Rejected(format!(
            "not enough gold: {from_gold} < {amount}"
        )));
    }
    let from_gold: i64 = sqlx::query_scalar(
        "UPDATE character SET gold = gold - $2 WHERE character_id = $1 RETURNING gold",
    )
    .bind(from)
    .bind(amount)
    .fetch_one(&mut *tx)
    .await?;
    let (to_gold, to_owner): (i64, i64) = sqlx::query_as(
        "UPDATE character SET gold = gold + $2 WHERE character_id = $1 RETURNING gold, account_id",
    )
    .bind(to)
    .bind(amount)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO activity_log (character_id, account_id, kind, detail)
         VALUES ($1, $2, 'trade', $5), ($3, $4, 'trade', $6)",
    )
    .bind(from)
    .bind(from_owner)
    .bind(to)
    .bind(to_owner)
    .bind(format!("sent {amount} gold to character {to}"))
    .bind(format!("received {amount} gold from character {from}"))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(TradeResult {
        from_character_id: from,
        to_character_id: to,
        amount,
        from_gold,
        to_gold,
        attempts: 1,
    })
}

/// Runs a trade, retrying it after a deadlock (40P01) or lock timeout (55P03).
///
/// **Inputs:** `pool`, `t`, `mode` – see [`trade_once`]; `mode.max_attempts` bounds the retries.
/// **Output:** the final result and the counters of every attempt.
pub async fn trade_with_retry(
    pool: &PgPool,
    t: Trade,
    mode: TradeMode,
) -> (Result<TradeResult, AppError>, TradeStats) {
    let (from, to, max_attempts) = (t.from, t.to, mode.max_attempts);
    let mut stats = TradeStats::default();
    let mut attempt = 0;
    loop {
        attempt += 1;
        match trade_once(pool, t, mode).await {
            Ok(mut r) => {
                r.attempts = attempt;
                stats.committed += 1;
                return (Ok(r), stats);
            }
            Err(AppError::Db(e))
                if matches!(sqlstate(&e).as_deref(), Some("40P01") | Some("55P03")) =>
            {
                if sqlstate(&e).as_deref() == Some("40P01") {
                    stats.deadlocks += 1;
                    tracing::info!(
                        from,
                        to,
                        attempt,
                        "deadlock detected by PostgreSQL; retrying"
                    );
                } else {
                    stats.lock_timeouts += 1;
                    tracing::info!(from, to, attempt, "lock timeout; retrying");
                }
                if attempt >= max_attempts {
                    stats.failed += 1;
                    return (
                        Err(AppError::Unavailable(
                            "trade kept conflicting; try again".into(),
                        )),
                        stats,
                    );
                }
                stats.retries += 1;
                // Short, growing back-off so the two transactions don't collide again at once.
                tokio::time::sleep(Duration::from_millis(
                    10 * u64::from(attempt) + (from as u64 % 7),
                ))
                .await;
            }
            Err(e) => {
                stats.failed += 1;
                return (Err(e), stats);
            }
        }
    }
}

/// The `i`-th trade pair of a batch: a fixed, well-mixed pattern so runs are repeatable and
/// many pairs are traded in both directions at once (which is what can deadlock).
///
/// **Inputs:** `ids` – at least two character ids; `i` – trade number.
/// **Output:** `(from, to)` with `from != to`.
pub fn trade_pair(ids: &[i64], i: usize) -> (i64, i64) {
    let n = ids.len();
    let from = i % n;
    let step = 1 + (i / n) % (n - 1);
    (ids[from], ids[(from + step) % n])
}

/// Runs `count` trades of `amount` gold among `ids`, at most `concurrency` at a time, and
/// sums their statistics. Used by `demo_trades` and the concurrency tests.
///
/// **Inputs:** `pool` – realm primary; `ids` – ≥ 2 character ids; `count`; `amount`; `mode`;
/// `concurrency` – parallel transactions (keep below the pool size).
/// **Output:** total [`TradeStats`].
pub async fn run_trades(
    pool: &PgPool,
    ids: &[i64],
    count: usize,
    amount: i64,
    mode: TradeMode,
    concurrency: usize,
) -> TradeStats {
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let mut set = tokio::task::JoinSet::new();
    for i in 0..count {
        let (from, to) = trade_pair(ids, i);
        let (pool, permits) = (pool.clone(), permits.clone());
        set.spawn(async move {
            let _permit = permits.acquire_owned().await.expect("semaphore open");
            let t = Trade {
                owner: None,
                from,
                to,
                amount,
            };
            trade_with_retry(&pool, t, mode).await.1
        });
    }
    let mut total = TradeStats::default();
    while let Some(r) = set.join_next().await {
        total.add(&r.expect("trade task"));
    }
    total
}

/// `POST /realms/{realm}/trade`: sends gold from one of the caller's characters to another
/// character on the same realm (by id or name), with ordered locking and automatic retry.
///
/// **Inputs:** realm id; JSON [`TradeRequest`]; bearer token.
/// **Output:** [`TradeResult`] with the realm primary as source.
/// **Errors:** 400 bad amount / same character / no target; 403 not your character; 404 unknown
/// character; 422 not enough gold; 503 realm DB down.
pub async fn trade(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
    Json(req): Json<TradeRequest>,
) -> Result<Json<Sourced<TradeResult>>, AppError> {
    if req.amount <= 0 {
        return Err(AppError::BadRequest("amount must be positive".into()));
    }
    let primary = st.realm(&realm)?.primary();
    let to = match (req.to_character_id, req.to_name.as_deref().map(str::trim)) {
        (Some(id), _) => id,
        (None, Some(name)) if !name.is_empty() => {
            sqlx::query_scalar::<_, i64>("SELECT character_id FROM character WHERE name = $1")
                .bind(name)
                .fetch_optional(&primary.pool)
                .await?
                .ok_or_else(|| {
                    AppError::NotFound(format!("no character named {name} on this realm"))
                })?
        }
        _ => {
            return Err(AppError::BadRequest(
                "give to_character_id or to_name".into(),
            ));
        }
    };
    if to == req.from_character_id {
        return Err(AppError::BadRequest(
            "can't trade with the same character".into(),
        ));
    }
    let t = Trade {
        owner: Some(user.account_id),
        from: req.from_character_id,
        to,
        amount: req.amount,
    };
    let (result, _) = trade_with_retry(&primary.pool, t, TradeMode::game()).await;
    Ok(Json(Sourced {
        source: primary.name,
        data: result?,
    }))
}

/// XP gained by one training session: grows a little with the skill's level.
///
/// **Inputs:** `level` – current level of the skill. **Output:** XP to add.
pub fn training_xp(level: i16) -> i64 {
    120 + 15 * i64::from(level)
}

/// `POST /realms/{realm}/characters/{id}/train`: one training session in one skill. Updates the
/// skill (XP and level), the character's redundant `total_xp` and gold, and writes an activity
/// row – all in one transaction on the realm primary.
///
/// **Inputs:** realm id, character id; JSON [`TrainRequest`]; bearer token.
/// **Output:** the updated character. **Errors:** 400 unknown skill; 403 not your character;
/// 404 unknown character.
pub async fn train(
    State(st): State<AppState>,
    Path((realm, id)): Path<(String, i64)>,
    user: AuthUser,
    Json(req): Json<TrainRequest>,
) -> Result<Json<Sourced<CharacterInfo>>, AppError> {
    let skill_def = skill(req.skill_id)
        .ok_or_else(|| AppError::BadRequest(format!("unknown skill {}", req.skill_id)))?;
    let primary = st.realm(&realm)?.primary();
    let mut tx = primary.pool.begin().await?;
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT account_id FROM character WHERE character_id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    match owner {
        None => {
            return Err(AppError::NotFound(format!(
                "character {id} not found on this realm"
            )));
        }
        Some(o) if o != user.account_id => {
            return Err(AppError::Forbidden("not your character".into()));
        }
        Some(_) => {}
    }
    let (level, xp): (i16, i64) =
        sqlx::query_as("SELECT level, xp FROM character_skill WHERE character_id = $1 AND skill_id = $2 FOR UPDATE")
            .bind(id)
            .bind(req.skill_id)
            .fetch_one(&mut *tx)
            .await?;
    let gain = training_xp(level);
    let new_level = level_for_xp(xp + gain);
    sqlx::query("UPDATE character_skill SET xp = xp + $3, level = $4 WHERE character_id = $1 AND skill_id = $2")
        .bind(id)
        .bind(req.skill_id)
        .bind(gain)
        .bind(new_level)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE character SET total_xp = total_xp + $2, gold = gold + $3 WHERE character_id = $1",
    )
    .bind(id)
    .bind(gain)
    .bind(gold_for_training(gain))
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO activity_log (character_id, account_id, kind, detail) VALUES ($1, $2, 'skill_up', $3)")
        .bind(id)
        .bind(user.account_id)
        .bind(format!("{} +{gain} XP (level {new_level})", skill_def.name))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let ch = load_characters(&primary.pool, false, id)
        .await?
        .pop()
        .ok_or_else(|| AppError::NotFound("character".into()))?;
    Ok(Json(Sourced {
        source: primary.name,
        data: ch,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Training XP grows with level and the first session from level 1 reaches level 2.
    #[test]
    fn training_xp_curve() {
        assert_eq!(training_xp(1), 135);
        assert!(training_xp(50) > training_xp(10));
        assert!(level_for_xp(training_xp(1)) >= 2);
    }

    /// Trade pairs never send to yourself and cover both directions of a pair.
    #[test]
    fn trade_pairs() {
        let ids = [10, 20, 30, 40];
        let pairs: Vec<_> = (0..40).map(|i| trade_pair(&ids, i)).collect();
        assert!(pairs.iter().all(|(a, b)| a != b));
        assert!(pairs.contains(&(10, 20)) && pairs.contains(&(20, 10)));
    }

    /// Statistics add up field by field.
    #[test]
    fn stats_add() {
        let mut a = TradeStats {
            committed: 1,
            deadlocks: 2,
            lock_timeouts: 0,
            retries: 2,
            failed: 0,
        };
        a.add(&TradeStats {
            committed: 3,
            deadlocks: 1,
            lock_timeouts: 1,
            retries: 2,
            failed: 1,
        });
        assert_eq!(
            a,
            TradeStats {
                committed: 4,
                deadlocks: 3,
                lock_timeouts: 1,
                retries: 4,
                failed: 1
            }
        );
    }
}
