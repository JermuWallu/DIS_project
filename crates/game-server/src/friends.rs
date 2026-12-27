//! Friend requests and friendships (SPEC Decision 13).
//!
//! Friends are a matter of **accounts**, so everything here is written to the **global** primary;
//! logical replication carries `friendship` to the regions, where [`crate::social::friends`] reads
//! it. The only way to a request is to click a character in the town: players never learn whose
//! character it is, the server looks the account up.
//!
//! A request is a row in `friend_request`, so a denial also counts after a restart and on the other
//! realms. Whatever changes something locks the profiles of both accounts first, the lower id first
//! (Part 1 §4.3): two requests or answers between the same two never run at the same time.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use common::error::AppError;
use common::extract::AuthUser;
use common::game::{ANSWER_WITHIN, DENIED_FOR};
use common::world_msg::{Bond, ServerMsg};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};

use crate::jobs::report;
use crate::socket::Visitor;
use crate::state::{AppState, RealmHandle};

/// Answers may take this much longer than the popup is shown, for the way back and forth.
pub(crate) const GRACE: f64 = 5.0;

/// What came of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// The other one has to answer now.
    Waiting,
    /// The other one had asked too, so both want it: they are friends.
    Friends,
}

/// The text for somebody who asks again too early, or `None` if they may ask.
///
/// **Inputs:** `last` – the previous request: whether it was denied, and for how many more seconds
/// it stands in the way (none or a negative number: not any more). **Output:** the refusal.
pub(crate) fn too_early(last: Option<(bool, f64)>) -> Option<AppError> {
    let (denied, seconds) = last.filter(|(_, seconds)| *seconds > 0.0)?;
    let seconds = seconds.ceil() as u64;
    Some(AppError::Rejected(if denied {
        let (min, sec) = (seconds / 60, seconds % 60);
        format!("they said no; you can ask again in {min}:{sec:02}")
    } else {
        "you have already asked; wait for the answer".into()
    }))
}

/// Starts a transaction that has locked both accounts.
///
/// **Inputs:** `pool` – global primary; `a`, `b` – accounts. **Output:** the transaction.
/// **Errors:** 404 if one of them no longer exists; database errors.
async fn lock_both(
    pool: &PgPool,
    a: i64,
    b: i64,
) -> Result<Transaction<'static, Postgres>, AppError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '3s'")
        .execute(&mut *tx)
        .await?;
    let found = sqlx::query(
        "SELECT FROM account_profile WHERE account_id IN ($1, $2)
          ORDER BY account_id FOR NO KEY UPDATE",
    )
    .bind(a)
    .bind(b)
    .fetch_all(&mut *tx)
    .await?;
    if found.len() < 2 {
        return Err(AppError::NotFound("that player no longer exists".into()));
    }
    Ok(tx)
}

/// Whether two accounts are friends.
///
/// **Inputs:** `db` – the global primary or a regional replica; `a`, `b`. **Output:** `true` if so.
/// **Errors:** database errors.
pub async fn are_friends(db: impl PgExecutor<'_>, a: i64, b: i64) -> Result<bool, AppError> {
    let found = "SELECT EXISTS (SELECT FROM friendship WHERE account_id = $1 AND friend_id = $2)";
    Ok(sqlx::query_scalar(found)
        .bind(a)
        .bind(b)
        .fetch_one(db)
        .await?)
}

/// Whether a request is waiting for its answer.
///
/// **Inputs:** `db`; `from`, `to` – accounts. **Output:** `true` if so. **Errors:** database errors.
async fn is_open(db: &mut PgConnection, from: i64, to: i64) -> Result<bool, AppError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM friend_request
          WHERE from_id = $1 AND to_id = $2 AND denied_at IS NULL
            AND asked_at > now() - make_interval(secs => $3))",
    )
    .bind(from)
    .bind(to)
    .bind(ANSWER_WITHIN.as_secs_f64() + GRACE)
    .fetch_one(db)
    .await?)
}

/// Makes two accounts friends, in both directions, and removes their requests.
///
/// **Inputs:** `db` – inside a transaction; `a`, `b`. **Output:** none. **Errors:** database errors.
async fn befriend(db: &mut PgConnection, a: i64, b: i64) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO friendship (account_id, friend_id) VALUES ($1, $2), ($2, $1)
         ON CONFLICT DO NOTHING",
    )
    .bind(a)
    .bind(b)
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM friend_request WHERE (from_id, to_id) IN (($1, $2), ($2, $1))")
        .bind(a)
        .bind(b)
        .execute(db)
        .await?;
    Ok(())
}

/// Stores a friend request.
///
/// **Inputs:** `pool` – global primary; `from`, `to` – accounts. **Output:** what came of it.
/// **Errors:** 404 unknown account; 422 the same account, friends already, asked a moment ago, or
/// denied within the last [`DENIED_FOR`]; database errors.
pub async fn ask(pool: &PgPool, from: i64, to: i64) -> Result<Asked, AppError> {
    if from == to {
        return Err(AppError::Rejected("that is your own character".into()));
    }
    let mut tx = lock_both(pool, from, to).await?;
    if are_friends(&mut *tx, from, to).await? {
        return Err(AppError::Rejected("you are friends already".into()));
    }
    if is_open(&mut tx, to, from).await? {
        befriend(&mut tx, from, to).await?;
        tx.commit().await?;
        return Ok(Asked::Friends);
    }
    let last: Option<(bool, f64)> = sqlx::query_as(
        "SELECT denied_at IS NOT NULL,
                extract(epoch FROM coalesce(denied_at + make_interval(secs => $3),
                                            asked_at + make_interval(secs => $4)) - now())::float8
           FROM friend_request WHERE from_id = $1 AND to_id = $2",
    )
    .bind(from)
    .bind(to)
    .bind(DENIED_FOR.as_secs_f64())
    .bind(ANSWER_WITHIN.as_secs_f64())
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(refusal) = too_early(last) {
        return Err(refusal);
    }
    // The other requests of this account that no longer count go too, so the table stays small.
    sqlx::query(
        "DELETE FROM friend_request WHERE from_id = $1
            AND (to_id = $2 OR coalesce(denied_at, asked_at) < now() - make_interval(secs => $3))",
    )
    .bind(from)
    .bind(to)
    .bind(DENIED_FOR.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO friend_request (from_id, to_id) VALUES ($1, $2)")
        .bind(from)
        .bind(to)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Asked::Waiting)
}

/// Stores the answer to a friend request.
///
/// **Inputs:** `pool` – global primary; `by` – the account that was asked; `from` – the one that
/// asked; `accept`. **Output:** none. **Errors:** 404 unknown account; 422 there is no such request
/// (any more); database errors.
pub async fn answer(pool: &PgPool, by: i64, from: i64, accept: bool) -> Result<(), AppError> {
    let mut tx = lock_both(pool, by, from).await?;
    if !is_open(&mut tx, from, by).await? {
        return Err(AppError::Rejected("that request is no longer open".into()));
    }
    if accept {
        befriend(&mut tx, by, from).await?;
    } else {
        sqlx::query(
            "UPDATE friend_request SET denied_at = now() WHERE from_id = $1 AND to_id = $2",
        )
        .bind(from)
        .bind(by)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Ends a friendship, for both.
///
/// **Inputs:** `pool` – global primary; `a`, `b` – accounts. **Output:** none.
/// **Errors:** 404 they aren't friends; database errors.
pub async fn part(pool: &PgPool, a: i64, b: i64) -> Result<(), AppError> {
    let mut tx = lock_both(pool, a, b).await?;
    let ended =
        sqlx::query("DELETE FROM friendship WHERE (account_id, friend_id) IN (($1, $2), ($2, $1))")
            .bind(a)
            .bind(b)
            .execute(&mut *tx)
            .await?;
    if ended.rows_affected() == 0 {
        return Err(AppError::NotFound("you aren't friends".into()));
    }
    tx.commit().await?;
    Ok(())
}

/// `DELETE /friends/{account}`: removes a friend, for both sides.
///
/// **Inputs:** the friend's account id; bearer token. **Output:** 204.
/// **Errors:** 404 not a friend; 503 global primary down.
pub async fn unfriend(
    State(st): State<AppState>,
    Path(friend): Path<i64>,
    user: AuthUser,
) -> Result<StatusCode, AppError> {
    part(&st.global_db(), user.account_id, friend).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Who a character is: from the town, or from the realm database if they have left.
///
/// **Inputs:** `realm`, `id` – character. **Output:** the account and the name.
/// **Errors:** 404 unknown character; database errors.
pub(crate) async fn who_is(realm: &RealmHandle, id: i64) -> Result<Visitor, AppError> {
    if let Some(visitor) = realm.world.visitor(id) {
        return Ok(visitor);
    }
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT account_id, name FROM character WHERE character_id = $1")
            .bind(id)
            .fetch_optional(&realm.primary().pool)
            .await?;
    let (account_id, name) =
        row.ok_or_else(|| AppError::NotFound("that player no longer exists".into()))?;
    Ok(Visitor { account_id, name })
}

/// News for a player. **Inputs:** `text`. **Output:** the message.
fn news(text: String) -> ServerMsg {
    let bond = Bond::Friend;
    ServerMsg::Social { bond, text }
}

/// Stores a friend request between two characters' accounts and shows it to the other player.
///
/// **Inputs:** `st`, `realm`; `from`, `to` – characters. **Output:** none; both hear of it.
pub(crate) async fn run_ask(st: AppState, realm: Arc<RealmHandle>, from: i64, to: i64) {
    let asked = async {
        let (me, other) = (who_is(&realm, from).await?, who_is(&realm, to).await?);
        Ok(
            match ask(&st.global_db(), me.account_id, other.account_id).await? {
                Asked::Waiting => {
                    let popup = ServerMsg::Asked {
                        from,
                        name: me.name,
                        bond: Bond::Friend,
                        guild: None,
                    };
                    let sent = news(format!("You asked {} to be your friend", other.name));
                    vec![(to, popup), (from, sent)]
                }
                Asked::Friends => friends_now((from, me), (to, other)),
            },
        )
    };
    let done = asked.await;
    report(&realm, from, done).await;
}

/// Tells two players that they are friends.
///
/// **Inputs:** `a`, `b` – characters. **Output:** the messages.
fn friends_now(a: (i64, Visitor), b: (i64, Visitor)) -> Vec<(i64, ServerMsg)> {
    let text = |other: &Visitor| news(format!("{} is your friend now", other.name));
    vec![(a.0, text(&b.1)), (b.0, text(&a.1))]
}

/// Stores the answer to a friend request and tells both players.
///
/// **Inputs:** `st`, `realm`; `by` – the character who answers; `to` – the one who asked; `accept`.
/// **Output:** none.
pub(crate) async fn run_answer(
    st: AppState,
    realm: Arc<RealmHandle>,
    by: i64,
    to: i64,
    accept: bool,
) {
    let answered = async {
        let (me, other) = (who_is(&realm, by).await?, who_is(&realm, to).await?);
        answer(&st.global_db(), me.account_id, other.account_id, accept).await?;
        if accept {
            return Ok(friends_now((by, me), (to, other)));
        }
        let text = format!("{} doesn't want to be your friend", me.name);
        Ok(vec![(to, ServerMsg::Notice { text })])
    };
    let done = answered.await;
    report(&realm, by, done).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A denied request stands in the way for its time, an open one until it expires; then there is
    /// nothing to refuse.
    #[test]
    fn asking_again() {
        let text = |last| too_early(last).map(|e| e.to_string());
        assert_eq!(text(None), None, "never asked");
        assert_eq!(text(Some((true, 0.0))), None);
        assert_eq!(text(Some((false, -3.0))), None);
        let denied = text(Some((true, 299.2))).unwrap();
        assert!(denied.ends_with("in 5:00"), "{denied}");
        let denied = text(Some((true, 64.5))).unwrap();
        assert!(denied.ends_with("in 1:05"), "{denied}");
        assert!(text(Some((false, 12.0))).unwrap().contains("wait"));
    }
}
