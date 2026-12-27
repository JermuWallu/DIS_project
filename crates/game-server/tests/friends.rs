//! Integration tests for Tasks 40 and 41: friends are made in the town, and shown with their
//! status (SPEC Decision 13).
//! Run: `cargo test -p game-server --test friends -- --ignored` (needs the stack + seed).

mod support;

use common::world_msg::{Bond, ClientMsg, ServerMsg};
use sqlx::PgPool;
use support::{Someone, start};

/// The friendships between two accounts, in any direction. **Inputs:** `db`, `a`, `b`.
/// **Output:** how many rows there are.
async fn friendships(db: &PgPool, a: i64, b: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM friendship WHERE (account_id, friend_id) IN (($1, $2), ($2, $1))",
    )
    .bind(a)
    .bind(b)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Moves a denial or a request into the past. **Inputs:** `db`; `from`, `to` – accounts; `seconds`.
/// **Output:** none.
async fn age(db: &PgPool, from: i64, to: i64, seconds: i32) {
    let done = sqlx::query(
        "UPDATE friend_request SET asked_at = asked_at - make_interval(secs => $3),
                                   denied_at = denied_at - make_interval(secs => $3)
          WHERE from_id = $1 AND to_id = $2",
    )
    .bind(from)
    .bind(to)
    .bind(f64::from(seconds))
    .execute(db)
    .await
    .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

/// Asking opens a popup with the character's name at the other player, and accepting makes both
/// friends. Afterwards both see it when they click each other, and can't ask again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_request_is_accepted() {
    let h = start("eu").await;
    let (a, b) = (h.someone("silverpine").await, h.someone("silverpine").await);
    a.ask(&b, Bond::Friend);
    a.wait_news(&format!("You asked {}", a.conn.names()[&b.id]));
    assert_eq!(b.wait_asked(&a), (b.conn.names()[&a.id].clone(), None));
    assert_eq!(friendships(&h.global, a.account, b.account).await, 0);
    b.answer(&a, Bond::Friend, true);
    a.wait_news("is your friend now");
    b.wait_news("is your friend now");
    assert_eq!(friendships(&h.global, a.account, b.account).await, 2);

    for (one, other) in [(&a, &b), (&b, &a)] {
        one.ask(other, Bond::Friend);
        assert!(one.conn.wait_notice().contains("friends already"));
        // The replica has it a moment later.
        let mut friend = false;
        for _ in 0..50 {
            let character_id = other.id;
            one.conn.send(ClientMsg::Inspect { character_id });
            let answer = one.conn.wait(|m| matches!(m, ServerMsg::Inspected { .. }));
            friend = matches!(answer, ServerMsg::Inspected { friend: true, .. });
            if friend {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(friend);
    }
}

/// After a denial the same player can't ask for 5 minutes: not on another realm either, and not
/// after the game server has started again. The one who said no may ask at any time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_denial_counts_for_five_minutes() {
    let h = start("eu").await;
    let (a, b) = (h.someone("silverpine").await, h.someone("silverpine").await);
    a.ask(&b, Bond::Friend);
    b.wait_asked(&a);
    b.answer(&a, Bond::Friend, false);
    assert!(a.conn.wait_notice().contains("doesn't want"));
    a.ask(&b, Bond::Friend);
    let refused = a.conn.wait_notice();
    assert!(
        refused.contains("in 5:00") || refused.contains("in 4:5"),
        "{refused}"
    );

    // Another server, another realm, other characters: the accounts count.
    let again = start("na").await;
    let mut there = Vec::new();
    for s in [&a, &b] {
        let id = again.character("stonebrook", &s.token).await;
        let conn = again.enter("stonebrook", &s.token, id);
        conn.wait_player(id, |_| true);
        there.push(Someone {
            account: s.account,
            token: s.token.clone(),
            id,
            conn,
        });
    }
    there[0].ask(&there[1], Bond::Friend);
    assert!(there[0].conn.wait_notice().contains("they said no"));

    age(&h.global, a.account, b.account, 4 * 60 + 40).await;
    a.ask(&b, Bond::Friend);
    assert!(a.conn.wait_notice().contains("ask again in 0:"));
    age(&h.global, a.account, b.account, 30).await;
    a.ask(&b, Bond::Friend);
    b.wait_asked(&a);
    b.answer(&a, Bond::Friend, false);
    a.conn.wait_notice();

    b.ask(&a, Bond::Friend);
    a.wait_asked(&b);
    a.answer(&b, Bond::Friend, true);
    b.wait_news("is your friend now");
    assert_eq!(friendships(&h.global, a.account, b.account).await, 2);
}

/// Without an answer a request expires: it can no longer be accepted, and can be made again without
/// waiting. While it is open, asking again is refused.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn an_ignored_request_expires() {
    let h = start("eu").await;
    let (a, b) = (h.someone("ironhollow").await, h.someone("ironhollow").await);
    b.answer(&a, Bond::Friend, true);
    assert!(
        b.conn.wait_notice().contains("no longer open"),
        "never asked"
    );
    a.ask(&b, Bond::Friend);
    b.wait_asked(&a);
    a.ask(&b, Bond::Friend);
    assert!(a.conn.wait_notice().contains("already asked"));
    age(&h.global, a.account, b.account, 70).await;
    b.answer(&a, Bond::Friend, true);
    assert!(b.conn.wait_notice().contains("no longer open"));
    assert_eq!(friendships(&h.global, a.account, b.account).await, 0);
    a.ask(&b, Bond::Friend);
    b.wait_asked(&a);
}

/// Whoever asks somebody who has asked them has said yes. Of several answers at the same moment
/// exactly one counts, whichever comes first.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn asking_each_other_is_a_yes() {
    let h = start("eu").await;
    let (a, b) = (h.someone("ironhollow").await, h.someone("ironhollow").await);
    a.ask(&b, Bond::Friend);
    b.wait_asked(&a);
    b.ask(&a, Bond::Friend);
    a.wait_news("is your friend now");
    b.wait_news("is your friend now");
    assert_eq!(friendships(&h.global, a.account, b.account).await, 2);

    let (c, d) = (h.someone("ironhollow").await, h.someone("ironhollow").await);
    c.ask(&d, Bond::Friend);
    d.wait_asked(&c);
    for _ in 0..3 {
        d.answer(&c, Bond::Friend, true);
    }
    c.wait_news("is your friend now");
    assert!(d.conn.wait_notice().contains("no longer open"));
    assert!(d.conn.wait_notice().contains("no longer open"));
    assert_eq!(friendships(&h.global, c.account, d.account).await, 2);

    let (e, f) = (h.someone("ironhollow").await, h.someone("ironhollow").await);
    e.ask(&f, Bond::Friend);
    f.wait_asked(&e);
    f.answer(&e, Bond::Friend, true);
    f.answer(&e, Bond::Friend, false);
    assert!(f.conn.wait_notice().contains("no longer open"));
    // Either both are friends, or the denial is stored; never half of it.
    let denied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM friend_request WHERE from_id = $1 AND denied_at IS NOT NULL",
    )
    .bind(e.account)
    .fetch_one(&h.global)
    .await
    .unwrap();
    let friends = friendships(&h.global, e.account, f.account).await;
    assert!(
        matches!((friends, denied), (2, 0) | (0, 1)),
        "{friends} {denied}"
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM friend_request WHERE from_id = ANY($1) OR to_id = ANY($1)",
    )
    .bind(vec![a.account, b.account, c.account, d.account])
    .fetch_one(&h.global)
    .await
    .unwrap();
    assert_eq!(left, 0, "answered requests are gone");
}

/// Nobody can be friends with themselves, also not through a second character.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn own_characters_are_no_friends() {
    let h = start("eu").await;
    let a = h.someone("silverpine").await;
    let id = h.character("silverpine", &a.token).await;
    let conn = h.enter("silverpine", &a.token, id);
    conn.wait_player(a.id, |_| true);
    let (to, bond) = (a.id, Bond::Friend);
    conn.send(ClientMsg::Ask { to, bond });
    assert!(conn.wait_notice().contains("own character"));
}
