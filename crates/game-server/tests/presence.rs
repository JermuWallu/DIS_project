//! Integration tests for Task 41: friends see who is online and where, across regions (SPEC
//! Decision 13).
//! Run: `cargo test -p game-server --test presence -- --ignored` (needs the stack + seed).

mod support;

use std::time::{Duration, Instant};

use common::auth::Role;
use game_server::Options;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{Harness, start, start_with};

/// Starts a game server that writes the online status.
///
/// **Inputs:** `region`. **Output:** the server.
async fn with_jobs(region: &str) -> Harness {
    let opts = Options {
        background_jobs: true,
        // The other jobs have their own tests.
        leaderboard_interval: Duration::from_secs(3600),
        health_interval: Duration::from_secs(3600),
        ..support::test_options()
    };
    start_with(region, opts).await
}

/// Makes two accounts friends. **Inputs:** `h`, `a`, `b`. **Output:** none.
async fn befriend(h: &Harness, a: i64, b: i64) {
    sqlx::query("INSERT INTO friendship (account_id, friend_id) VALUES ($1, $2), ($2, $1)")
        .bind(a)
        .bind(b)
        .execute(&h.global)
        .await
        .unwrap();
}

/// Reads an account's friends until its only friend is as wanted.
///
/// **Inputs:** `h` – the server to ask; `token`; `within`; `want` – predicate.
/// **Output:** the friend. Panics when the time is over.
async fn wait_friend(
    h: &Harness,
    token: &str,
    within: Duration,
    want: impl Fn(&Value) -> bool,
) -> Value {
    let end = Instant::now() + within;
    loop {
        let (status, body) = h.get("/friends", token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let friend = &body["data"][0];
        if want(friend) {
            return friend.clone();
        }
        assert!(Instant::now() < end, "last seen: {body}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A friend in the other region is seen in the menus, in a town with the character's name, and
/// offline after the client is closed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn friends_see_each_other_across_regions() {
    let (eu, na) = (with_jobs("eu").await, with_jobs("na").await);
    let (a, alice) = eu.account(Role::Player).await;
    let (b, bob) = eu.account(Role::Player).await;
    befriend(&eu, a, b).await;
    // Nobody has heard of Bob yet.
    let friend = wait_friend(&eu, &alice, Duration::from_secs(5), Value::is_object).await;
    assert_eq!(
        (&friend["online"], &friend["place"]),
        (&json!(false), &Value::Null)
    );
    // By asking, Alice has given a sign of life; now Bob gives one, on the other side of the ocean.
    let friend = wait_friend(&na, &bob, Duration::from_secs(10), |f| f["online"] == true).await;
    assert_eq!(friend["place"], Value::Null, "in the menus");
    wait_friend(&eu, &alice, Duration::from_secs(10), |f| {
        f["online"] == true
    })
    .await;

    let id = na.character("stonebrook", &bob).await;
    let in_town = na.enter("stonebrook", &bob, id);
    in_town.wait_player(id, |_| true);
    let name = in_town.names()[&id].clone();
    let place = json!({"realm": "Stonebrook", "character": name});
    wait_friend(&eu, &alice, Duration::from_secs(15), |f| {
        f["place"] == place
    })
    .await;

    drop(in_town);
    wait_friend(&eu, &alice, Duration::from_secs(30), |f| {
        f["online"] == false
    })
    .await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM presence WHERE account_id = $1")
        .bind(b)
        .fetch_one(&eu.global)
        .await
        .unwrap();
    assert_eq!(left, 0, "no row stays behind");
}

/// When a region stops without a word, its rows no longer count after a minute; the next push by its
/// server removes them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_region_that_is_down_turns_offline() {
    let h = start("eu").await;
    let (a, alice) = h.account(Role::Player).await;
    let (b, _) = h.account(Role::Player).await;
    befriend(&h, a, b).await;
    let write = "INSERT INTO presence VALUES ($1, 'na', 'stonebrook', 'Bob', now() - make_interval(secs => $2))
                 ON CONFLICT (account_id, region_id) DO UPDATE SET seen_at = EXCLUDED.seen_at";
    for (age, online) in [(50.0, true), (61.0, false)] {
        sqlx::query(write)
            .bind(b)
            .bind(age)
            .execute(&h.global)
            .await
            .unwrap();
        wait_friend(&h, &alice, Duration::from_secs(9), |f| {
            f["online"] == online
        })
        .await;
    }
    let na = start("na").await;
    game_server::presence::push(&na.state, &Default::default(), &[])
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM presence WHERE account_id = $1")
        .bind(b)
        .fetch_one(&h.global)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// Removing a friend removes them for both, once; and nobody can end the friendship of others.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_friend_is_removed_for_both() {
    let h = start("eu").await;
    let (a, alice) = h.account(Role::Player).await;
    let (b, bob) = h.account(Role::Player).await;
    let (_, carol) = h.account(Role::Player).await;
    befriend(&h, a, b).await;
    let path = format!("/friends/{b}");
    let end = async |token: &str| h.call(Method::DELETE, &path, Some(token), None).await.0;
    assert_eq!(end(&carol).await, StatusCode::NOT_FOUND);
    assert_eq!(end(&alice).await, StatusCode::NO_CONTENT);
    assert_eq!(end(&alice).await, StatusCode::NOT_FOUND);
    for token in [&alice, &bob] {
        wait_friend(&h, token, Duration::from_secs(5), Value::is_null).await;
    }
}
