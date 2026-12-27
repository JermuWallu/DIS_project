//! Integration tests for Tasks 42 and 43: guilds are founded, and run by their members (SPEC
//! Decision 13).
//! Run: `cargo test -p game-server --test guild -- --ignored` (needs the stack + seed).

mod support;

use common::api::GuildRank::{Leader, Member, Warden};
use common::api::{GuildInfo, GuildRank, Sourced};
use common::world_msg::Bond;
use reqwest::{Method, StatusCode};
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
    assert_eq!((&mine.name, mine.rank), (&name, Leader));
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
    assert_eq!((seen.name.as_str(), seen.rank), (name.as_str(), Member));
    let ranks: Vec<_> = seen
        .members
        .iter()
        .map(|m| (m.character_id, m.rank))
        .collect();
    assert_eq!(ranks, [(a.id, Leader), (b.id, Member)]);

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
    assert_eq!(rank(&h, &c).await, Some(Member));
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

/// Changes a rank. **Inputs:** `h`; `by` – who acts; `who`, `rank`. **Output:** the status.
async fn set_rank(h: &Harness, by: &Someone, who: &Someone, rank: GuildRank) -> StatusCode {
    let path = format!("/realms/{REALM}/guild/members/{}", who.id);
    let body = json!({"character_id": by.id, "rank": rank});
    h.call(Method::PUT, &path, Some(&by.token), Some(body))
        .await
        .0
}

/// Sends a member away, or leaves. **Inputs:** `h`; `by` – who acts; `who`. **Output:** the status.
async fn remove(h: &Harness, by: &Someone, who: &Someone) -> StatusCode {
    let path = format!(
        "/realms/{REALM}/guild/members/{}?character={}",
        who.id, by.id
    );
    h.call(Method::DELETE, &path, Some(&by.token), None).await.0
}

/// Disbands a guild. **Inputs:** `h`; `by` – who acts. **Output:** the status.
async fn disband(h: &Harness, by: &Someone) -> StatusCode {
    let path = format!("/realms/{REALM}/guild?character={}", by.id);
    h.call(Method::DELETE, &path, Some(&by.token), None).await.0
}

/// A guild with a leader, a Warden and a normal member. **Inputs:** `h`.
/// **Output:** its name and the three, all in the town.
async fn three(h: &Harness) -> (String, [Someone; 3]) {
    let all = [
        h.someone(REALM).await,
        h.someone(REALM).await,
        h.someone(REALM).await,
    ];
    let name = unique("Guild ", 30);
    assert_eq!(found(h, &all[0], &name).await, StatusCode::CREATED);
    take_in(&all[0], &all[1]);
    take_in(&all[0], &all[2]);
    assert_eq!(
        set_rank(h, &all[0], &all[1], Warden).await,
        StatusCode::NO_CONTENT
    );
    (name, all)
}

const DONE: StatusCode = StatusCode::NO_CONTENT;
const REFUSED: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

/// What members and Wardens may not do is refused and changes nothing; the leader can't simply go.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn ranks_limit_what_members_can_do() {
    let h = start("eu").await;
    let (_, [a, b, c]) = three(&h).await;
    let stranger = h.someone(REALM).await;
    for (by, who) in [(&c, &b), (&c, &a), (&b, &a)] {
        assert_eq!(remove(&h, by, who).await, REFUSED);
    }
    for (by, who, rank) in [
        (&c, &c, Warden),
        (&b, &c, Warden),
        (&b, &b, Leader),
        (&a, &a, Member),
    ] {
        assert_eq!(set_rank(&h, by, who, rank).await, REFUSED);
    }
    assert_eq!(disband(&h, &b).await, REFUSED);
    assert_eq!(disband(&h, &c).await, REFUSED);
    assert_eq!(
        remove(&h, &a, &a).await,
        REFUSED,
        "a leader can't just leave"
    );
    assert_eq!(remove(&h, &stranger, &c).await, REFUSED, "no guild");
    assert_eq!(remove(&h, &a, &stranger).await, StatusCode::NOT_FOUND);
    let path = format!("/realms/{REALM}/guild/members/{}?character={}", c.id, a.id);
    let (status, _) = h.call(Method::DELETE, &path, Some(&c.token), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "somebody else's character");
    let ranks = [rank(&h, &a).await, rank(&h, &b).await, rank(&h, &c).await];
    assert_eq!(ranks, [Some(Leader), Some(Warden), Some(Member)]);
}

/// Wardens invite people and send normal members away; the leader does the same to Wardens. All
/// hear of it at once, also the one who is sent away.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn wardens_guard_the_gate() {
    let h = start("eu").await;
    let (name, [a, b, c]) = three(&h).await;
    for who in [&a, &b, &c] {
        who.wait_news(&format!("{} is a Warden of {name} now", b.name()));
    }
    let d = h.someone(REALM).await;
    take_in(&b, &d);
    assert_eq!(remove(&h, &b, &d).await, DONE);
    d.wait_news(&format!("You were sent away from {name}"));
    a.wait_news(&format!("{} was sent away from {name}", d.name()));
    assert_eq!(rank(&h, &d).await, None);

    assert_eq!(remove(&h, &c, &c).await, DONE);
    c.wait_news(&format!("You left {name}"));
    b.wait_news(&format!("{} has left {name}", c.name()));
    assert_eq!(set_rank(&h, &a, &b, Member).await, DONE);
    b.wait_news(&format!("{} is a normal member", b.name()));
    b.ask(&d, Bond::Guild);
    assert!(b.conn.wait_notice().contains("only the leader and Wardens"));
    set_rank(&h, &a, &b, Warden).await;
    assert_eq!(remove(&h, &a, &b).await, DONE);
    assert_eq!(rank(&h, &b).await, None);
    assert_eq!(guild(&h, &a).await.unwrap().members.len(), 1);
}

/// The leader hands the guild over and becomes a Warden, or disbands it, also with an invitation
/// still open.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_guild_changes_hands_and_ends() {
    let h = start("eu").await;
    let (name, [a, b, c]) = three(&h).await;
    assert_eq!(set_rank(&h, &a, &c, Leader).await, DONE);
    b.wait_news(&format!("{} leads {name} now", c.name()));
    assert_eq!(rank(&h, &c).await, Some(Leader));
    assert_eq!(rank(&h, &a).await, Some(Warden));
    assert_eq!(remove(&h, &a, &a).await, DONE, "now they may leave");

    c.ask(&a, Bond::Guild);
    a.wait_asked(&c);
    assert_eq!(disband(&h, &c).await, DONE);
    b.wait_news(&format!("{name} has been disbanded"));
    a.answer(&c, Bond::Guild, true);
    assert!(a.conn.wait_notice().contains("no longer open"));
    for who in [&a, &b, &c] {
        assert_eq!(guild(&h, who).await, None);
    }
    assert_eq!(
        found(&h, &b, &name).await,
        StatusCode::CREATED,
        "name is free"
    );
}

/// Whatever happens at the same moment, a guild has exactly one leader afterwards: here the leader
/// hands it over to two members and sends one of them away, and that one leaves, all at once.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn there_is_always_one_leader() {
    let h = start("eu").await;
    let db = h.realm_db(REALM).await;
    for _ in 0..5 {
        let (_, [a, b, c]) = three(&h).await;
        let (to_b, to_c, away, leaves) = tokio::join!(
            set_rank(&h, &a, &b, Leader),
            set_rank(&h, &a, &c, Leader),
            remove(&h, &a, &c),
            remove(&h, &b, &b),
        );
        let all = [to_b, to_c, away, leaves];
        assert!(all.iter().all(|s| !s.is_server_error()), "{all:?}");
        assert!(all.contains(&DONE), "{all:?}");
        let leaders: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM guild_member WHERE rank = 'leader' AND character_id = ANY($1)",
        )
        .bind(vec![a.id, b.id, c.id])
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(leaders, 1, "{all:?}");
    }
}
