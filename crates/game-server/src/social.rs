//! Friends with their online status, the global leaderboard (Fig 2) and nicknames: read from this
//! region's replica of the global DB.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use common::api::{FriendInfo, FriendPlace, Leaderboard, LeaderboardRow, Sourced};
use common::error::AppError;
use common::extract::AuthUser;
use serde::Deserialize;
use sqlx::PgPool;

use crate::presence::FRESH_FOR;
use crate::state::AppState;

/// Reads nicknames from the region's profile replica.
///
/// **Inputs:** `pool` – profile replica; `ids` – accounts. **Output:** the nicknames by account; an
/// account that hasn't replicated yet is missing. **Errors:** database errors.
pub(crate) async fn nicknames(
    pool: &PgPool,
    ids: &[i64],
) -> Result<HashMap<i64, String>, AppError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT account_id, nickname FROM account_profile WHERE account_id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The nickname to show for an account.
///
/// **Inputs:** `names` – from [`nicknames`]; `id`. **Output:** the nickname, or the account number.
pub(crate) fn nickname(names: &HashMap<i64, String>, id: i64) -> String {
    names
        .get(&id)
        .cloned()
        .unwrap_or_else(|| format!("account {id}"))
}

/// A friend as read by [`friends`]: account, nickname, status, online, realm id and character.
type FriendRow = (i64, String, String, bool, Option<String>, Option<String>);

/// `GET /friends`: the caller's friends from the regional replica, those who are online first, plus
/// the realms of this region where each friend has characters (read from each realm's async replica).
/// The request also counts as a sign of life of the caller ([`crate::presence`]).
///
/// **Inputs:** bearer token. **Output:** friends with their source node.
/// **Errors:** 503 if the regional replica is down. A realm that is down is skipped.
pub async fn friends(
    State(st): State<AppState>,
    user: AuthUser,
) -> Result<Json<Sourced<Vec<FriendInfo>>>, AppError> {
    st.presence.seen(user.account_id, Instant::now());
    // A friend can be online in several regions; a town counts more than the menus.
    let rows = sqlx::query_as::<_, FriendRow>(
        "SELECT p.account_id, p.nickname, p.status,
                w.account_id IS NOT NULL AS online, w.realm_id, w.character_name
           FROM friendship f JOIN account_profile p ON p.account_id = f.friend_id
           LEFT JOIN LATERAL (
                SELECT * FROM presence s
                 WHERE s.account_id = p.account_id
                   AND s.seen_at > now() - make_interval(secs => $2)
                 ORDER BY s.realm_id IS NULL, s.seen_at DESC LIMIT 1) w ON true
          WHERE f.account_id = $1 ORDER BY online DESC, p.nickname",
    )
    .bind(user.account_id)
    .bind(FRESH_FOR.as_secs_f64())
    .fetch_all(&st.profile_replica)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();

    let mut realms_of: HashMap<i64, Vec<String>> = HashMap::new();
    for h in st.realms_in_order() {
        let found = tokio::time::timeout(
            Duration::from_secs(2),
            sqlx::query_scalar::<_, i64>(
                "SELECT DISTINCT account_id FROM character WHERE account_id = ANY($1)",
            )
            .bind(&ids)
            .fetch_all(&h.replica),
        )
        .await;
        if let Ok(Ok(accounts)) = found {
            for a in accounts {
                realms_of.entry(a).or_default().push(h.realm.name.clone());
            }
        }
    }
    let data = rows
        .into_iter()
        .map(
            |(account_id, nickname, status, online, realm_id, character)| FriendInfo {
                realms: realms_of.remove(&account_id).unwrap_or_default(),
                account_id,
                nickname,
                status,
                online,
                place: realm_id.zip(character).map(|(id, character)| FriendPlace {
                    realm: st.topo.realm(&id).map_or(id, |(_, r)| r.name.clone()),
                    character,
                }),
            },
        )
        .collect();
    Ok(Json(Sourced {
        source: st.region.replica.service.clone(),
        data,
    }))
}

/// Query string of `GET /leaderboard`.
#[derive(Deserialize)]
pub struct LeaderboardQuery {
    /// Number of top rows (1–100, default 10).
    limit: Option<i64>,
}

/// `GET /leaderboard?limit=N`: global ranking by total XP over all realms of all regions, from
/// the regional replica (eventually consistent, Part 1 Table 4), plus the caller's own row.
///
/// **Inputs:** `limit`; bearer token. **Output:** [`Leaderboard`] with its source node.
/// **Errors:** 503 if the regional replica is down.
pub async fn leaderboard(
    State(st): State<AppState>,
    Query(q): Query<LeaderboardQuery>,
    user: AuthUser,
) -> Result<Json<Sourced<Leaderboard>>, AppError> {
    let limit = q.limit.unwrap_or(10).clamp(1, 100);
    let rows = sqlx::query_as::<_, (i64, i64, String, i64, String)>(
        "WITH totals AS (
             SELECT account_id, sum(total_xp)::bigint AS xp,
                    (array_agg(region_id ORDER BY total_xp DESC))[1] AS region
               FROM leaderboard_entry GROUP BY account_id),
         ranked AS (
             SELECT rank() OVER (ORDER BY t.xp DESC, t.account_id) AS rank,
                    t.account_id, p.nickname, t.xp, t.region
               FROM totals t JOIN account_profile p USING (account_id))
         SELECT rank, account_id, nickname, xp, region FROM ranked
          WHERE rank <= $1 OR account_id = $2 ORDER BY rank",
    )
    .bind(limit)
    .bind(user.account_id)
    .fetch_all(&st.profile_replica)
    .await?;
    let to_row = |r: &(i64, i64, String, i64, String)| LeaderboardRow {
        rank: r.0,
        account_id: r.1,
        nickname: r.2.clone(),
        total_xp: r.3,
        region: r.4.clone(),
    };
    let me = rows.iter().find(|r| r.1 == user.account_id).map(to_row);
    let top = rows.iter().filter(|r| r.0 <= limit).map(to_row).collect();
    Ok(Json(Sourced {
        source: st.region.replica.service.clone(),
        data: Leaderboard { top, me },
    }))
}
