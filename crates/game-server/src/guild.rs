//! Guilds (SPEC Decision 13): founding one, inviting characters, joining, ranks, and leaving.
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
use common::api::{FoundGuildRequest, GuildInfo, GuildMember, GuildRank, SetRankRequest, Sourced};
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

/// The rank of another member of a guild that is locked.
///
/// **Inputs:** `db`; `guild_id`, `who` – character. **Output:** the rank.
/// **Errors:** 404 not a member; database errors.
async fn rank_of(db: &mut PgConnection, guild_id: i64, who: i64) -> Result<GuildRank, AppError> {
    let rank: Option<String> = sqlx::query_scalar(
        "SELECT rank FROM guild_member WHERE guild_id = $1 AND character_id = $2",
    )
    .bind(guild_id)
    .bind(who)
    .fetch_optional(db)
    .await?;
    rank.as_deref()
        .and_then(GuildRank::parse)
        .ok_or_else(|| AppError::NotFound("they are not in your guild".into()))
}

/// Writes a member's rank. **Inputs:** `db`; `who`, `rank`. **Output:** none.
/// **Errors:** database errors.
async fn write_rank(db: &mut PgConnection, who: i64, rank: GuildRank) -> Result<(), AppError> {
    sqlx::query("UPDATE guild_member SET rank = $2 WHERE character_id = $1")
        .bind(who)
        .bind(rank.as_str())
        .execute(db)
        .await?;
    Ok(())
}

/// Changes a member's rank. Making somebody the leader hands the guild over: the old leader becomes a
/// Warden in the same transaction.
///
/// **Inputs:** `pool` – realm primary; `by`, `who` – characters; `rank`. **Output:** the guild's name.
/// **Errors:** 404 not a member; 422 no guild, not the leader, or the own rank; database errors.
pub async fn set_rank(
    pool: &PgPool,
    by: i64,
    who: i64,
    rank: GuildRank,
) -> Result<String, AppError> {
    let mut tx = begin(pool).await?;
    let me = lock_guild(&mut tx, by).await?;
    if !me.rank.may_lead() {
        return Err(AppError::Rejected(
            "only the leader can change ranks".into(),
        ));
    }
    if by == who {
        return Err(AppError::Rejected(
            "a guild needs a leader; make somebody else the leader".into(),
        ));
    }
    rank_of(&mut tx, me.guild_id, who).await?;
    if rank == GuildRank::Leader {
        // First, because there are never two.
        write_rank(&mut tx, by, GuildRank::Warden).await?;
    }
    write_rank(&mut tx, who, rank).await?;
    log(
        &mut tx,
        who,
        format!("is now {} of {}", rank.as_str(), me.guild),
    )
    .await?;
    tx.commit().await?;
    Ok(me.guild)
}

/// Takes a member out of the guild: themselves, or somebody of a lower rank.
///
/// **Inputs:** `pool` – realm primary; `by`, `who` – characters. **Output:** the guild's name.
/// **Errors:** 404 not a member; 422 no guild, the leader wants to leave, or not allowed; database
/// errors.
pub async fn remove(pool: &PgPool, by: i64, who: i64) -> Result<String, AppError> {
    let mut tx = begin(pool).await?;
    let me = lock_guild(&mut tx, by).await?;
    let detail = if by == who {
        if me.rank.may_lead() {
            return Err(AppError::Rejected(
                "a guild needs a leader; hand it over first, or disband it".into(),
            ));
        }
        format!("left {}", me.guild)
    } else {
        let rank = rank_of(&mut tx, me.guild_id, who).await?;
        if !me.rank.may_remove(rank) {
            return Err(AppError::Rejected(
                "Wardens can send normal members away, and the leader everybody".into(),
            ));
        }
        format!("was sent away from {}", me.guild)
    };
    sqlx::query("DELETE FROM guild_member WHERE character_id = $1")
        .bind(who)
        .execute(&mut *tx)
        .await?;
    log(&mut tx, who, detail).await?;
    tx.commit().await?;
    Ok(me.guild)
}

/// Deletes a guild with all memberships and invitations.
///
/// **Inputs:** `pool` – realm primary; `by` – its leader. **Output:** the guild's name and the
/// characters who were in it. **Errors:** 422 no guild, or not the leader; database errors.
pub async fn disband(pool: &PgPool, by: i64) -> Result<(String, Vec<i64>), AppError> {
    let mut tx = begin(pool).await?;
    let me = lock_guild(&mut tx, by).await?;
    if !me.rank.may_lead() {
        return Err(AppError::Rejected(
            "only the leader can disband the guild".into(),
        ));
    }
    let members: Vec<i64> =
        sqlx::query_scalar("DELETE FROM guild_member WHERE guild_id = $1 RETURNING character_id")
            .bind(me.guild_id)
            .fetch_all(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM guild WHERE guild_id = $1")
        .bind(me.guild_id)
        .execute(&mut *tx)
        .await?;
    log(&mut tx, by, format!("disbanded {}", me.guild)).await?;
    tx.commit().await?;
    Ok((me.guild, members))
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

/// Tells characters about their guild, those who are in the town.
///
/// **Inputs:** `realm`; `whom` – characters; `text` – what has happened. **Output:** none.
async fn tell(realm: &RealmHandle, whom: Vec<i64>, text: String) {
    let bond = Bond::Guild;
    let news = ServerMsg::Social { bond, text };
    let done = Event::Done {
        replies: whom.into_iter().map(|id| (id, news.clone())).collect(),
        input: None,
    };
    realm.world.post(done).await;
}

/// Tells everybody of a guild who is in the town that something has changed.
///
/// **Inputs:** `realm`; `member` – one of the guild; `text` – what has happened.
/// **Output:** none. If the database can't be read now, they see it when they open the tab.
async fn tell_guild(realm: &RealmHandle, member: i64, text: String) {
    if let Ok(Some((_, all))) = members(&realm.primary().pool, member).await {
        tell(realm, all.into_iter().map(|m| m.0).collect(), text).await;
    }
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
            tell_guild(&realm, by, format!("{} has joined {guild}", me.name)).await;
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
    tell_guild(&realm, req.character_id, format!("You founded {name}")).await;
    Ok((StatusCode::CREATED, Json(())))
}

/// `PUT /realms/{realm}/guild/members/{member}`: changes a member's rank, or hands the guild over.
///
/// **Inputs:** realm id; the member's character id; JSON [`SetRankRequest`]; bearer token.
/// **Output:** 204; everybody of the guild in the town hears of it.
/// **Errors:** 403 someone else's character; 404 realm, character or member; 422 not the leader.
pub async fn rank_member(
    State(st): State<AppState>,
    Path((realm, member)): Path<(String, i64)>,
    user: AuthUser,
    Json(req): Json<SetRankRequest>,
) -> Result<StatusCode, AppError> {
    let realm = st.realm(&realm)?;
    let pool = realm.primary().pool;
    own(&pool, &user, req.character_id).await?;
    let guild = set_rank(&pool, req.character_id, member, req.rank).await?;
    let name = who_is(&realm, member).await?.name;
    let text = match req.rank {
        GuildRank::Leader => format!("{name} leads {guild} now"),
        GuildRank::Warden => format!("{name} is a Warden of {guild} now"),
        GuildRank::Member => format!("{name} is a normal member of {guild} now"),
    };
    tell_guild(&realm, member, text).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /realms/{realm}/guild/members/{member}?character=`: sends a member away, or leaves the
/// guild if `member` is the caller's character itself.
///
/// **Inputs:** realm id; the member's character id; `character` – who acts; bearer token.
/// **Output:** 204; the member and everybody of the guild in the town hear of it.
/// **Errors:** 403 someone else's character; 404 realm, character or member; 422 not allowed.
pub async fn remove_member(
    State(st): State<AppState>,
    Path((realm, member)): Path<(String, i64)>,
    Query(q): Query<Actor>,
    user: AuthUser,
) -> Result<StatusCode, AppError> {
    let realm = st.realm(&realm)?;
    let pool = realm.primary().pool;
    own(&pool, &user, q.character).await?;
    // Read before the change: afterwards the one who has left no longer leads to the others.
    let all = members(&pool, q.character).await?;
    let guild = remove(&pool, q.character, member).await?;
    let name = who_is(&realm, member).await?.name;
    let (to_member, to_others) = if q.character == member {
        (
            format!("You left {guild}"),
            format!("{name} has left {guild}"),
        )
    } else {
        (
            format!("You were sent away from {guild}"),
            format!("{name} was sent away from {guild}"),
        )
    };
    let all = all.map_or(Vec::new(), |(_, all)| all);
    let others = all.into_iter().map(|m| m.0).filter(|id| *id != member);
    tell(&realm, others.collect(), to_others).await;
    tell(&realm, vec![member], to_member).await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /realms/{realm}/guild?character=`: disbands the guild of one of the caller's characters.
///
/// **Inputs:** realm id; `character`; bearer token.
/// **Output:** 204; everybody who was in it and is in the town hears of it.
/// **Errors:** 403 someone else's character; 404 realm or character; 422 not the leader.
pub async fn end(
    State(st): State<AppState>,
    Path(realm): Path<String>,
    Query(q): Query<Actor>,
    user: AuthUser,
) -> Result<StatusCode, AppError> {
    let realm = st.realm(&realm)?;
    let pool = realm.primary().pool;
    own(&pool, &user, q.character).await?;
    let (guild, all) = disband(&pool, q.character).await?;
    tell(&realm, all, format!("{guild} has been disbanded")).await;
    Ok(StatusCode::NO_CONTENT)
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
