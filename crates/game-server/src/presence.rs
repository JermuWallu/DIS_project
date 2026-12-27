//! Who is online (SPEC Decision 13).
//!
//! Friends can be in another region, so their status travels through the global database, like the
//! leaderboard ([`crate::leaderboard`]): each game server writes the rows of its own region to
//! `presence` on the global primary, and logical replication carries them to all regions.
//!
//! - **In a town:** the connection to the 2D world says so.
//! - **In the menus:** the client asks for its friends every 10 s, and that is the sign of life
//!   ([`Presence::seen`]).
//!
//! A row counts for [`FRESH_FOR`]. The server renews its rows well before that, so when a whole
//! region goes down, its players turn offline by themselves.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::error::AppError;

use crate::state::AppState;

/// How long a sign of life in the menus counts. Clients give one every 10 s.
const MENU_FOR: Duration = Duration::from_secs(15);

/// How often everybody's row is renewed, also when nothing has changed.
const RENEW_EVERY: Duration = Duration::from_secs(20);

/// How long a row counts for the friends who read it.
pub const FRESH_FOR: Duration = Duration::from_secs(60);

/// How often the server looks for changes. It reads only its own memory for this.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Pause after the global database could not be reached.
const TRY_AGAIN: Duration = Duration::from_secs(5);

/// Where an account's character is: realm id and character name. `None`: in the menus.
type Place = Option<(String, String)>;

/// The accounts that are online in this region.
pub type Online = BTreeMap<i64, Place>;

/// Signs of life from accounts that aren't in a town.
#[derive(Debug, Default)]
pub struct Presence {
    menu: Mutex<HashMap<i64, Instant>>,
}

impl Presence {
    /// Notes a sign of life. **Inputs:** `account`, `now`. **Output:** none.
    pub fn seen(&self, account: i64, now: Instant) {
        self.menu.lock().expect("presence").insert(account, now);
    }

    /// The accounts with a recent sign of life; the others are forgotten.
    ///
    /// **Inputs:** `now`. **Output:** the accounts.
    fn recent(&self, now: Instant) -> Vec<i64> {
        let mut menu = self.menu.lock().expect("presence");
        menu.retain(|_, at| now.duration_since(*at) < MENU_FOR);
        menu.keys().copied().collect()
    }
}

/// Who is online in this region now. Being in a town counts more than being in the menus, and with
/// two characters in towns, one of them is shown.
///
/// **Inputs:** `st`. **Output:** the accounts.
pub fn online(st: &AppState) -> Online {
    let menu = st.presence.recent(Instant::now());
    let mut all: Online = menu.into_iter().map(|id| (id, None)).collect();
    for realm in st.realms_in_order() {
        for who in realm.world.visitors() {
            let place = (realm.realm.id.clone(), who.name);
            all.insert(who.account_id, Some(place));
        }
    }
    all
}

/// Writes this region's rows. Rows that are still right and young stay untouched, so a push costs
/// the global database only what has changed.
///
/// **Inputs:** `st`; `now` – who is online; `gone` – who was and isn't any more.
/// **Output:** none. **Errors:** database errors (global primary unreachable).
pub async fn push(st: &AppState, now: &Online, gone: &[i64]) -> Result<(), AppError> {
    let place = |pick: fn(&(String, String)) -> &String| -> Vec<Option<String>> {
        now.values()
            .map(|p| p.as_ref().map(|p| pick(p).clone()))
            .collect()
    };
    let mut tx = st.global_db().begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '3s'")
        .execute(&mut *tx)
        .await?;
    // Accounts deleted in the meantime are skipped.
    sqlx::query(
        "INSERT INTO presence AS p (account_id, region_id, realm_id, character_name)
         SELECT u.account_id, $1, u.realm_id, u.name
           FROM UNNEST($2::bigint[], $3::text[], $4::text[]) AS u(account_id, realm_id, name)
          WHERE EXISTS (SELECT FROM account_profile a WHERE a.account_id = u.account_id)
          ORDER BY u.account_id
         ON CONFLICT (account_id, region_id) DO UPDATE
            SET realm_id = EXCLUDED.realm_id, character_name = EXCLUDED.character_name,
                seen_at = EXCLUDED.seen_at
          WHERE p.seen_at < now() - make_interval(secs => $5)
             OR (p.realm_id, p.character_name)
                IS DISTINCT FROM (EXCLUDED.realm_id, EXCLUDED.character_name)",
    )
    .bind(&st.region.id)
    .bind(now.keys().copied().collect::<Vec<_>>())
    .bind(place(|p| &p.0))
    .bind(place(|p| &p.1))
    .bind(RENEW_EVERY.as_secs_f64() / 2.0)
    .execute(&mut *tx)
    .await?;
    // Also what a server that crashed has left behind.
    sqlx::query(
        "DELETE FROM presence WHERE region_id = $1
            AND (account_id = ANY($2) OR seen_at < now() - make_interval(secs => $3))",
    )
    .bind(&st.region.id)
    .bind(gone)
    .bind(FRESH_FOR.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Background job: writes every change within a second or two, and renews everything every
/// [`RENEW_EVERY`].
///
/// **Inputs:** `st`. **Output:** never returns; errors are logged and it tries again.
pub async fn run(st: AppState) {
    let mut written = Online::new();
    let mut renewed: Option<Instant> = None;
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        let now = online(&st);
        let young = renewed.is_some_and(|at| at.elapsed() < RENEW_EVERY);
        if young && now == written {
            continue;
        }
        let gone = written.keys().filter(|id| !now.contains_key(id)).copied();
        match push(&st, &now, &gone.collect::<Vec<_>>()).await {
            Ok(()) => {
                if !young {
                    renewed = Some(Instant::now());
                }
                written = now;
            }
            Err(e) => {
                tracing::warn!(region = %st.region.id, error = %e, "online status not written");
                tokio::time::sleep(TRY_AGAIN).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sign of life counts for its time and is forgotten afterwards.
    #[test]
    fn signs_of_life_fade() {
        let start = Instant::now();
        let presence = Presence::default();
        presence.seen(1, start);
        presence.seen(2, start);
        let later = start + Duration::from_secs(10);
        presence.seen(2, later);
        let mut both = presence.recent(later);
        both.sort();
        assert_eq!(both, [1, 2]);
        assert_eq!(presence.recent(start + MENU_FOR), [2]);
        assert!(presence.recent(later + MENU_FOR).is_empty());
        assert!(presence.menu.lock().unwrap().is_empty());
    }

    /// Clients must have time for more than one sign of life, and the server for more than one
    /// renewal, before somebody turns offline by mistake.
    #[test]
    fn times_leave_room_for_a_failure() {
        assert!(FRESH_FOR >= RENEW_EVERY * 2 + TRY_AGAIN);
    }
}
