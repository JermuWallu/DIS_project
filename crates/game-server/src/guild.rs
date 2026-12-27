//! Guilds (SPEC Decision 13): founding one, inviting characters, and joining.
//!
//! A guild belongs to **characters** and therefore to their realm: everything here is written to the
//! realm's primary, like characters themselves. Who may do what is decided by [`GuildRank`].
//!
//! Every change locks the guild's row first and reads the ranks after that, so two changes of one
//! guild never run at the same time. The database adds what must hold whatever the code does: a
//! character is in one guild at most, and a guild has one leader at most (`sql/realm.sql`).
//!
//! An invitation works like a friend request ([`crate::friends`]). It counts for the whole guild:
//! after a denial nobody else of the same guild can invite this character either.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use common::api::{FoundGuildRequest, GuildInfo, GuildMember, GuildRank, Sourced};
use common::error::{AppError, constraint};
use common::extract::AuthUser;
use common::game::{ANSWER_WITHIN, DENIED_FOR};
use common::world_msg::{Bond, ServerMsg};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::friends::{GRACE, too_early, who_is};
use crate::jobs::report;
use crate::socket::Event;
use crate::state::{AppState, RealmHandle};

/// A character's place in a guild, read while the guild is locked.
struct Membership {
    guild_id: i64,
    guild: String,
    rank: GuildRank,
}

/// Starts a transaction with the usual limit for waiting.
///
/// **Inputs:** `pool` – realm primary. **Output:** the transaction. **Errors:** database errors.
async fn begin(pool: &PgPool) -> Result<Transaction<'static, Postgres>, AppError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '3s'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Locks the guild of a character until the transaction ends.
///
/// **Inputs:** `db` – inside a transaction; `character`. **Output:** the membership.
/// **Errors:** 422 the character has no guild; database errors.
async fn lock_guild(db: &mut PgConnection, character: i64) -> Result<Membership, AppError> {
    let none = || AppError::Rejected("you are not in a guild".into());
    let locked: Option<(i64, String)> = sqlx::query_as(
        "SELECT guild_id, name FROM guild
          WHERE guild_id = (SELECT guild_id FROM guild_member WHERE character_id = $1)
            FOR UPDATE",
    )
    .bind(character)
    .fetch_optional(&mut *db)
    .await?;
    let (guild_id, guild) = locked.ok_or_else(none)?;
    // Only now: somebody may have changed it while this one waited for the lock.
    let rank: Option<String> = sqlx::query_scalar(
        "SELECT rank FROM guild_member WHERE guild_id = $1 AND character_id = $2",
    )
    .bind(guild_id)
    .bind(character)
    .fetch_optional(db)
    .await?;
    let rank = rank
        .as_deref()
        .and_then(GuildRank::parse)
        .ok_or_else(none)?;
    Ok(Membership {
        guild_id,
        guild,
        rank,
    })
}

/// Writes an event of a character into the realm's activity log, for moderators.
///
/// **Inputs:** `db`; `character`; `detail`. **Output:** none. **Errors:** database errors.
async fn log(db: &mut PgConnection, character: i64, detail: String) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO activity_log (character_id, account_id, kind, detail)
         SELECT character_id, account_id, 'guild', $2 FROM character WHERE character_id = $1",
    )
    .bind(character)
    .bind(detail)
    .execute(db)
    .await?;
    Ok(())
}

/// Adds a character to a guild.
///
/// **Inputs:** `db`; `guild_id`, `character`, `rank`. **Output:** none.
/// **Errors:** 422 the character is in a guild already; database errors.
async fn join(
    db: &mut PgConnection,
    guild_id: i64,
    character: i64,
    rank: GuildRank,
) -> Result<(), AppError> {
    sqlx::query("INSERT INTO guild_member (guild_id, character_id, rank) VALUES ($1, $2, $3)")
        .bind(guild_id)
        .bind(character)
        .bind(rank.as_str())
        .execute(db)
        .await
        .map_err(|e| match constraint(&e).as_deref() {
            Some("guild_member_character_id_key" | "guild_member_pkey") => {
                AppError::Rejected("you are in a guild already".into())
            }
            _ => AppError::Db(e),
        })?;
    Ok(())
}

/// Checks a guild's name: 3–32 characters of letters, digits, spaces, `'` or `-`.
///
/// **Inputs:** `name` (already trimmed). **Output:** `Ok(())` or a 400 error.
pub fn validate_guild_name(name: &str) -> Result<(), AppError> {
    let fits = (3..=32).contains(&name.chars().count());
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '\'' | '-');
    if fits && name.chars().all(allowed) {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "a guild's name has 3–32 letters, digits, spaces, ' or -".into(),
        ))
    }
}

/// Founds a guild with a character as its leader.
///
/// **Inputs:** `pool` – realm primary; `character`; `name` – trimmed. **Output:** none.
/// **Errors:** 400 bad name; 409 name taken; 422 in a guild already; database errors.
pub async fn found(pool: &PgPool, character: i64, name: &str) -> Result<(), AppError> {
    validate_guild_name(name)?;
    let mut tx = begin(pool).await?;
    let guild_id: i64 =
        sqlx::query_scalar("INSERT INTO guild (name) VALUES ($1) RETURNING guild_id")
            .bind(name)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| match constraint(&e).as_deref() {
                Some("guild_realm_id_name_key") => {
                    AppError::Conflict(format!("{name} is already taken on this realm"))
                }
                _ => AppError::Db(e),
            })?;
    join(&mut tx, guild_id, character, GuildRank::Leader).await?;
    log(&mut tx, character, format!("founded {name}")).await?;
    tx.commit().await?;
    Ok(())
}

/// Stores an invitation to the guild of the one who invites.
///
/// **Inputs:** `pool` – realm primary; `by`, `to` – characters. **Output:** the guild's name.
/// **Errors:** 422 no guild, not allowed, the other one is in a guild, invited a moment ago, or
/// denied within the last [`DENIED_FOR`]; database errors.
pub async fn invite(pool: &PgPool, by: i64, to: i64) -> Result<String, AppError> {
    let mut tx = begin(pool).await?;
    let me = lock_guild(&mut tx, by).await?;
    if !me.rank.may_invite() {
        return Err(AppError::Rejected(
            "only the leader and Wardens can invite".into(),
        ));
    }
    let other: Option<i64> =
        sqlx::query_scalar("SELECT guild_id FROM guild_member WHERE character_id = $1")
            .bind(to)
            .fetch_optional(&mut *tx)
            .await?;
    match other {
        Some(id) if id == me.guild_id => {
            return Err(AppError::Rejected("they are in your guild already".into()));
        }
        Some(_) => return Err(AppError::Rejected("they are in another guild".into())),
        None => {}
    }
    let last: Option<(bool, f64)> = sqlx::query_as(
        "SELECT denied_at IS NOT NULL,
                extract(epoch FROM coalesce(denied_at + make_interval(secs => $3),
                                            asked_at + make_interval(secs => $4)) - now())::float8
           FROM guild_invite WHERE guild_id = $1 AND character_id = $2",
    )
    .bind(me.guild_id)
    .bind(to)
    .bind(DENIED_FOR.as_secs_f64())
    .bind(ANSWER_WITHIN.as_secs_f64())
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(refusal) = too_early(last) {
        return Err(refusal);
    }
    sqlx::query(
        "INSERT INTO guild_invite (guild_id, character_id, invited_by) VALUES ($1, $2, $3)
         ON CONFLICT (guild_id, character_id) DO UPDATE
            SET invited_by = EXCLUDED.invited_by, asked_at = now(), denied_at = NULL",
    )
    .bind(me.guild_id)
    .bind(to)
    .bind(by)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(me.guild)
}

/// Stores the answer to an invitation; who accepts is a normal member.
///
/// **Inputs:** `pool` – realm primary; `by` – the character who was invited; `from` – who invited;
/// `accept`. **Output:** the guild's name.
/// **Errors:** 422 there is no such invitation (any more), or in a guild already; database errors.
pub async fn answer(pool: &PgPool, by: i64, from: i64, accept: bool) -> Result<String, AppError> {
    let mut tx = begin(pool).await?;
    // If the guild is disbanded while this waits for the lock, no row comes back.
    let open: Option<(i64, String)> = sqlx::query_as(
        "SELECT g.guild_id, g.name FROM guild_invite i JOIN guild g USING (guild_id)
          WHERE i.character_id = $1 AND i.invited_by = $2 AND i.denied_at IS NULL
            AND i.asked_at > now() - make_interval(secs => $3)
            FOR UPDATE",
    )
    .bind(by)
    .bind(from)
    .bind(ANSWER_WITHIN.as_secs_f64() + GRACE)
    .fetch_optional(&mut *tx)
    .await?;
    let gone = || AppError::Rejected("that invitation is no longer open".into());
    let (guild_id, guild) = open.ok_or_else(gone)?;
    let answered = if accept {
        join(&mut tx, guild_id, by, GuildRank::Member).await?;
        log(&mut tx, by, format!("joined {guild}")).await?;
        "DELETE FROM guild_invite WHERE guild_id = $1 AND character_id = $2"
    } else {
        "UPDATE guild_invite SET denied_at = now() WHERE guild_id = $1 AND character_id = $2"
    };
    sqlx::query(answered)
        .bind(guild_id)
        .bind(by)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(guild)
}

/// The members of a guild: `(character id, name, rank)`, highest rank first, then by name.
///
/// **Inputs:** `pool`; `character` – one of them. **Output:** the guild's name and its members, or
/// `None` without a guild. **Errors:** database errors.
async fn members(
    pool: &PgPool,
    character: i64,
) -> Result<Option<(String, Vec<(i64, String, GuildRank)>)>, AppError> {
    let rows: Vec<(String, i64, String, String)> = sqlx::query_as(
        "SELECT g.name, c.character_id, c.name, m.rank
           FROM guild_member me JOIN guild g USING (guild_id)
           JOIN guild_member m USING (guild_id)
           JOIN character c ON c.character_id = m.character_id
          WHERE me.character_id = $1
          ORDER BY array_position(ARRAY['leader', 'warden', 'member'], m.rank), c.name",
    )
    .bind(character)
    .fetch_all(pool)
    .await?;
    let Some(name) = rows.first().map(|r| r.0.clone()) else {
        return Ok(None);
    };
    let members = rows.into_iter().map(|(_, id, name, rank)| {
        // The database allows no other ranks.
        (
            id,
            name,
            GuildRank::parse(&rank).unwrap_or(GuildRank::Member),
        )
    });
    Ok(Some((name, members.collect())))
}

/// Tells everybody of a guild who is in the town that something has changed.
///
/// **Inputs:** `realm`; `character` – a member; `text` – what has happened; `also` – others to tell.
/// **Output:** none. If the database can't be read now, only `also` hear of it; the others see it
/// when they open the tab.
async fn tell_guild(realm: &RealmHandle, character: i64, text: &str, also: &[i64]) {
    let guild = members(&realm.primary().pool, character).await;
    let mut ids: Vec<i64> = match guild {
        Ok(Some((_, members))) => members.into_iter().map(|m| m.0).collect(),
        _ => Vec::new(),
    };
    ids.retain(|id| !also.contains(id));
    ids.extend(also);
    let news = ServerMsg::Social {
        bond: Bond::Guild,
        text: text.to_string(),
    };
    let done = Event::Done {
        replies: ids.into_iter().map(|id| (id, news.clone())).collect(),
        input: None,
    };
    realm.world.post(done).await;
}

/// Stores an invitation and shows it to the other player.
///
/// **Inputs:** `realm`; `by`, `to` – characters. **Output:** none; both hear of it.
pub(crate) async fn run_invite(realm: Arc<RealmHandle>, by: i64, to: i64) {
    let invited = async {
        let (me, other) = (who_is(&realm, by).await?, who_is(&realm, to).await?);
        let guild = invite(&realm.primary().pool, by, to).await?;
        let sent = ServerMsg::Social {
            bond: Bond::Guild,
            text: format!("You invited {} to {guild}", other.name),
        };
        let popup = ServerMsg::Asked {
            from: by,
            name: me.name,
            bond: Bond::Guild,
            guild: Some(guild),
        };
        Ok(vec![(to, popup), (by, sent)])
    };
    let done = invited.await;
    report(&realm, by, done).await;
}

/// Stores the answer to an invitation and tells the guild, or the one who invited.
///
/// **Inputs:** `realm`; `by` – the character who answers; `to` – who invited; `accept`.
/// **Output:** none.
pub(crate) async fn run_reply(realm: Arc<RealmHandle>, by: i64, to: i64, accept: bool) {
    let answered = async {
        let me = who_is(&realm, by).await?;
        let guild = answer(&realm.primary().pool, by, to, accept).await?;
        if accept {
            tell_guild(&realm, by, &format!("{} has joined {guild}", me.name), &[]).await;
            return Ok(Vec::new());
        }
        let text = format!("{} doesn't want to join {guild}", me.name);
        Ok(vec![(to, ServerMsg::Notice { text })])
    };
    let done = answered.await;
    report(&realm, by, done).await;
}

/// Checks that a character belongs to the caller.
///
/// **Inputs:** `pool` – realm primary; `user`; `character`. **Output:** none.
/// **Errors:** 404 unknown character; 403 someone else's; database errors.
async fn own(pool: &PgPool, user: &AuthUser, character: i64) -> Result<(), AppError> {
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT account_id FROM character WHERE character_id = $1")
            .bind(character)
            .fetch_optional(pool)
            .await?;
    match owner {
        Some(id) if id == user.account_id => Ok(()),
        Some(_) => Err(AppError::Forbidden("not your character".into())),
        None => Err(AppError::NotFound(format!(
            "character {character} not found on this realm"
        ))),
    }
}

/// Which of the caller's characters a request is about.
#[derive(Deserialize)]
pub struct Actor {
    character: i64,
}

/// `GET /realms/{realm}/guild?character=`: the guild of one of the caller's characters, with its
/// members.
///
/// **Inputs:** realm id; `character`; bearer token.
/// **Output:** the guild, `null` without one, with the source node.
/// **Errors:** 403 someone else's character; 404 realm or character; 503 realm DB down.
pub async fn show(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    Query(q): Query<Actor>,
    user: AuthUser,
) -> Result<Json<Sourced<Option<GuildInfo>>>, AppError> {
    let primary = st.realm(&realm)?.primary();
    own(&primary.pool, &user, q.character).await?;
    let guild = members(&primary.pool, q.character).await?;
    let data = guild.map(|(name, members)| GuildInfo {
        name,
        rank: members
            .iter()
            .find(|m| m.0 == q.character)
            .map_or(GuildRank::Member, |m| m.2),
        members: members
            .into_iter()
            .map(|(character_id, name, rank)| GuildMember {
                character_id,
                name,
                rank,
            })
            .collect(),
    });
    Ok(Json(Sourced {
        source: primary.name,
        data,
    }))
}

/// `POST /realms/{realm}/guild`: founds a guild; the character becomes its leader.
///
/// **Inputs:** realm id; JSON [`FoundGuildRequest`]; bearer token. **Output:** 201.
/// **Errors:** 400 bad name; 403 someone else's character; 404 realm or character; 409 name taken;
/// 422 in a guild already.
pub async fn create(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    user: AuthUser,
    Json(req): Json<FoundGuildRequest>,
) -> Result<(StatusCode, Json<()>), AppError> {
    let realm = st.realm(&realm)?;
    let (pool, name) = (realm.primary().pool, req.name.trim());
    own(&pool, &user, req.character_id).await?;
    found(&pool, req.character_id, name).await?;
    tell_guild(
        &realm,
        req.character_id,
        &format!("You founded {name}"),
        &[],
    )
    .await;
    Ok((StatusCode::CREATED, Json(())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guild names follow the rule documented on `validate_guild_name`, counted in characters.
    #[test]
    fn guild_names() {
        let longest = "é".repeat(32);
        for ok in [
            "Dawnguard",
            "The O'Malleys",
            "Sons of Ash-veil",
            "a1b",
            &longest,
        ] {
            assert!(validate_guild_name(ok).is_ok(), "{ok}");
        }
        let too_long = "é".repeat(33);
        for bad in ["", "ab", "Semi;colon", "New\nline", "<b>", &too_long] {
            assert!(validate_guild_name(bad).is_err(), "{bad}");
        }
    }
}
