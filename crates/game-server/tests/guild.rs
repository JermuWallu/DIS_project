//! Integration tests for Tasks 42 and 43: guilds are founded, and run by their members (SPEC
//! Decision 13).
//! Run: `cargo test -p game-server --test guild -- --ignored` (needs the stack + seed).

mod support;

use common::api::{GuildInfo, GuildRank, Sourced};
use common::world_msg::Bond;
use reqwest::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use support::{Harness, Someone, start, unique};

/// The realm of these tests.
const REALM: &str = "silverpine";

/// Founds a guild. **Inputs:** `h`; `by` – its leader; `name`. **Output:** the status.
async fn found(h: &Harness, by: &Someone, name: &str) -> StatusCode {
    let body = json!({"character_id": by.id, "name": name});
    h.post(&format!("/realms/{REALM}/guild"), &by.token, body)
        .await
        .0
}

/// The guild of a player as the server shows it to them. **Inputs:** `h`, `of`.
/// **Output:** the guild, if there is one.
async fn guild(h: &Harness, of: &Someone) -> Option<GuildInfo> {
    let path = format!("/realms/{REALM}/guild?character={}", of.id);
    let (status, body) = h.get(&path, &of.token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let guild: Sourced<Option<GuildInfo>> = serde_json::from_value(body).unwrap();
    guild.data
}

/// The rank of a player, read from their own view. **Inputs:** `h`, `of`. **Output:** the rank.
async fn rank(h: &Harness, of: &Someone) -> Option<GuildRank> {
    guild(h, of).await.map(|g| g.rank)
}

/// Invites somebody, who accepts. **Inputs:** `by`, `who`. **Output:** none; both know it.
fn take_in(by: &Someone, who: &Someone) {
    by.ask(who, Bond::Guild);
    who.wait_asked(by);
    who.answer(by, Bond::Guild, true);
    who.wait_news("has joined");
    by.wait_news("has joined");
}

/// Moves an invitation or its denial into the past.
///
/// **Inputs:** `db` – the realm; `who` – was invited; `seconds`. **Output:** none.
async fn age(db: &PgPool, who: &Someone, seconds: i32) {
    let done = sqlx::query(
        "UPDATE guild_invite SET asked_at = asked_at - make_interval(secs => $2),
                                 denied_at = denied_at - make_interval(secs => $2)
          WHERE character_id = $1",
    )
    .bind(who.id)
    .bind(f64::from(seconds))
    .execute(db)
    .await
    .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

/// Whoever founds a guild is its leader. Names must be allowed and free, a character has one guild,
/// and nobody can found one for somebody else or look into a guild through them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_guild_is_founded() {
    let h = start("eu").await;
    let (a, b) = (h.someone(REALM).await, h.someone(REALM).await);
    let name = unique("Guild ", 30);
    assert_eq!(guild(&h, &a).await, None);
    assert_eq!(found(&h, &a, "x").await, StatusCode::BAD_REQUEST);
    assert_eq!(
        found(&h, &a, &format!("  {name} ")).await,
        StatusCode::CREATED
    );
    a.wait_news(&format!("You founded {name}"));
    let mine = guild(&h, &a).await.unwrap();
    assert_eq!((&mine.name, mine.rank), (&name, GuildRank::Leader));
    assert_eq!(mine.members.len(), 1);
    assert_eq!(mine.members[0].name, a.name());

    assert_eq!(found(&h, &b, &name).await, StatusCode::CONFLICT);
    let second = found(&h, &a, &unique("Guild ", 30)).await;
    assert_eq!(second, StatusCode::UNPROCESSABLE_ENTITY);
    let path = format!("/realms/{REALM}/guild");
    let body = json!({"character_id": b.id, "name": unique("Guild ", 30)});
    let (status, _) = h.post(&path, &a.token, body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = h.get(&format!("{path}?character={}", a.id), &b.token).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(guild(&h, &b).await, None, "nothing is left of the attempts");
}

/// An invited character sees who invites and into which guild, and is a normal member after
/// accepting. Everybody of the guild who is in the town hears of it. Members can't invite.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn an_invitation_is_accepted() {
    let h = start("eu").await;
    let (a, b, c) = (
        h.someone(REALM).await,
        h.someone(REALM).await,
        h.someone(REALM).await,
    );
    a.ask(&b, Bond::Guild);
    assert!(a.conn.wait_notice().contains("not in a guild"));
    let name = unique("Guild ", 30);
    found(&h, &a, &name).await;
    a.ask(&b, Bond::Guild);
    assert_eq!(b.wait_asked(&a), (a.name(), Some(name.clone())));
    a.wait_news(&format!("You invited {}", b.name()));
    b.answer(&a, Bond::Guild, true);
    for who in [&a, &b] {
        who.wait_news(&format!("{} has joined {name}", b.name()));
    }
    let seen = guild(&h, &b).await.unwrap();
    assert_eq!(
        (seen.name.as_str(), seen.rank),
        (name.as_str(), GuildRank::Member)
    );
    let ranks: Vec<_> = seen
        .members
        .iter()
        .map(|m| (m.character_id, m.rank))
        .collect();
    assert_eq!(
        ranks,
        [(a.id, GuildRank::Leader), (b.id, GuildRank::Member)]
    );

    b.ask(&c, Bond::Guild);
    assert!(b.conn.wait_notice().contains("only the leader and Wardens"));
    a.ask(&b, Bond::Guild);
    assert!(a.conn.wait_notice().contains("in your guild already"));
    found(&h, &c, &unique("Guild ", 30)).await;
    a.ask(&c, Bond::Guild);
    assert!(a.conn.wait_notice().contains("another guild"));
}

/// A denial counts for 5 minutes and for the whole guild, and an ignored invitation expires without
/// that wait.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_denied_invitation_counts_for_the_whole_guild() {
    let h = start("eu").await;
    let db = h.realm_db(REALM).await;
    let (a, b, c) = (
        h.someone(REALM).await,
        h.someone(REALM).await,
        h.someone(REALM).await,
    );
    found(&h, &a, &unique("Guild ", 30)).await;
    take_in(&a, &b);
    sqlx::query("UPDATE guild_member SET rank = 'warden' WHERE character_id = $1")
        .bind(b.id)
        .execute(&db)
        .await
        .unwrap();

    a.ask(&c, Bond::Guild);
    c.wait_asked(&a);
    b.ask(&c, Bond::Guild);
    assert!(b.conn.wait_notice().contains("already asked"));
    age(&db, &c, 70).await;
    c.answer(&a, Bond::Guild, true);
    assert!(c.conn.wait_notice().contains("no longer open"));
    b.ask(&c, Bond::Guild);
    c.wait_asked(&b);
    c.answer(&b, Bond::Guild, false);
    assert!(b.conn.wait_notice().contains("doesn't want to join"));
    for who in [&a, &b] {
        who.ask(&c, Bond::Guild);
        let refused = who.conn.wait_notice();
        assert!(refused.contains("they said no"), "{refused}");
    }
    age(&db, &c, 5 * 60).await;
    a.ask(&c, Bond::Guild);
    c.wait_asked(&a);
    c.answer(&a, Bond::Guild, true);
    c.wait_news("has joined");
    assert_eq!(rank(&h, &c).await, Some(GuildRank::Member));
}

/// Somebody who accepts two guilds at the same moment is in exactly one of them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn two_guilds_at_once_make_one() {
    let h = start("eu").await;
    let db = h.realm_db(REALM).await;
    let (a, b, c) = (
        h.someone(REALM).await,
        h.someone(REALM).await,
        h.someone(REALM).await,
    );
    for leader in [&a, &b] {
        found(&h, leader, &unique("Guild ", 30)).await;
        leader.ask(&c, Bond::Guild);
        c.wait_asked(leader);
    }
    c.answer(&a, Bond::Guild, true);
    c.answer(&b, Bond::Guild, true);
    assert!(c.conn.wait_notice().contains("in a guild already"));
    let guilds: i64 =
        sqlx::query_scalar("SELECT count(*) FROM guild_member WHERE character_id = $1")
            .bind(c.id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(guilds, 1);
}
