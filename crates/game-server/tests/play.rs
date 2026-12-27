//! Integration tests for Task 7: train, trade, concurrency control and the leaderboard push
//! (SPEC S2, Success Criteria 3 and 5; Part 1 §3.2, §4.3, Table 4).
//! Run: `cargo test -p game-server --test play -- --ignored` (needs the stack + seed).

mod support;

use std::time::Duration;

use common::auth::Role;
use common::world_msg::{ClientMsg, ServerMsg};
use game_server::play::{LockOrder, Trade, TradeMode, run_trades, trade_with_retry};
use reqwest::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use support::start;

/// Reads a character's gold straight from the realm DB.
///
/// **Inputs:** `pool`, `id`. **Output:** the gold.
async fn gold(pool: &PgPool, id: i64) -> i64 {
    sqlx::query_scalar("SELECT gold FROM character WHERE character_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Gives a character an exact amount of gold (test setup on a fresh character).
///
/// **Inputs:** `pool`, `id`, `amount`. **Output:** none.
async fn set_gold(pool: &PgPool, id: i64, amount: i64) {
    sqlx::query("UPDATE character SET gold = $2 WHERE character_id = $1")
        .bind(id)
        .bind(amount)
        .execute(pool)
        .await
        .unwrap();
}

/// Training in the world adds XP to one skill, may raise its level, pays gold and keeps total_xp
/// consistent.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn training_updates_skill_total_and_gold() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let ch = h.train("silverpine", &token, id, 5).await;
    let mining = ch.skills.iter().find(|s| s.skill_id == 5).unwrap();
    assert!(mining.xp > 0);
    assert!(mining.level > 1, "first session reaches at least level 2");
    assert_eq!(ch.total_xp, mining.xp);
    assert!(ch.gold > 0);

    let db = h.realm_db("silverpine").await;
    let consistent: bool = sqlx::query_scalar(
        "SELECT c.total_xp = (SELECT sum(xp) FROM character_skill s WHERE s.character_id = c.character_id)
           FROM character c WHERE character_id = $1",
    )
    .bind(id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(consistent);
    let logged: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM activity_log WHERE character_id = $1 AND kind = 'skill_up'",
    )
    .bind(id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(logged, 1);
    assert_eq!(
        gold(&db, id).await,
        ch.gold,
        "the player saw what is stored"
    );
}

/// Training works only on a training tile and only for existing skills, and there is no other
/// way in: the old HTTP endpoint is gone. (Other people's characters: see `tick_world`.)
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn training_rules() {
    let h = start("eu").await;
    let (_, owner) = h.account(Role::Player).await;
    let id = h.character("silverpine", &owner).await;
    let player = h.enter("silverpine", &owner, id);
    player.wait_player(id, |_| true);
    player.send(ClientMsg::Interact);
    player.wait(|m| matches!(m, ServerMsg::Notice { .. }));
    let trained = player.conn.recv(Duration::from_millis(2500));
    assert!(trained.is_none(), "{trained:?}");

    let db = h.realm_db("silverpine").await;
    let err = game_server::play::train(&db, id, 99).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::BAD_REQUEST);
    let (s, _) = h
        .post(
            &format!("/realms/silverpine/characters/{id}/train"),
            &owner,
            json!({"skill_id": 1}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let xp: i64 = sqlx::query_scalar("SELECT total_xp FROM character WHERE character_id = $1")
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(xp, 0);
}

/// A trade moves gold between two players in a realm and tells both; bad trades change nothing.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn trade_moves_gold_and_rejects_bad_trades() {
    let h = start("eu").await;
    let db = h.realm_db("silverpine").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    let b = h.character("silverpine", &bob).await;
    set_gold(&db, a, 100).await;
    set_gold(&db, b, 0).await;
    let alice_in = h.enter("silverpine", &alice, a);
    let bob_in = h.enter("silverpine", &bob, b);
    alice_in.wait_player(b, |_| true);

    assert_eq!(alice_in.trade(b, 40), Ok(60));
    let got = bob_in.wait(|m| matches!(m, ServerMsg::Traded { .. }));
    let ServerMsg::Traded {
        from,
        amount,
        gold: bobs,
        source,
        ..
    } = got
    else {
        unreachable!()
    };
    assert_eq!(
        (from, amount, bobs, source.as_str()),
        (a, 40, 40, "silverpine-primary")
    );

    // Would make gold negative: refused, and nothing changes.
    let why = alice_in.trade(b, 61).unwrap_err();
    assert!(why.contains("not enough gold"), "{why}");
    assert_eq!((gold(&db, a).await, gold(&db, b).await), (60, 40));

    // No zero or negative amounts, no trading with yourself or with somebody who isn't there.
    for (to, amount) in [(b, 0), (b, -5), (a, 1), (i64::MAX, 1)] {
        alice_in.trade(to, amount).unwrap_err();
    }
    assert_eq!((gold(&db, a).await, gold(&db, b).await), (60, 40));
    // Nobody can send Alice's gold: a trade always comes from the character that entered, and only
    // Alice can enter with hers. The old HTTP endpoint, which named the sender, is gone.
    let reason = h.enter("silverpine", &bob, a).wait_closed();
    assert!(reason.contains("not your character"), "{reason}");
    let (s, _) = h
        .post(
            "/realms/silverpine/trade",
            &alice,
            json!({"from_character_id": a, "to_character_id": b, "amount": 1}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The rule is also enforced below the world, for every other caller.
    let trade = Trade {
        owner: Some(-1),
        from: a,
        to: b,
        amount: 1,
    };
    let (result, _) = trade_with_retry(&db, trade, TradeMode::game()).await;
    assert_eq!(result.unwrap_err().status(), StatusCode::FORBIDDEN);
    // A negative amount would take gold from the other player.
    for (to, amount) in [(b, -5), (b, 0), (a, 5)] {
        let trade = Trade {
            owner: None,
            from: a,
            to,
            amount,
        };
        let (result, _) = trade_with_retry(&db, trade, TradeMode::game()).await;
        assert_eq!(result.unwrap_err().status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!((gold(&db, a).await, gold(&db, b).await), (60, 40));
}

/// Inspecting somebody shows name, guild and total level, and nothing else (Part 1 §2.1).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn inspect_shows_only_limited_info() {
    let h = start("eu").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    let b = h.character("silverpine", &bob).await;
    let alice_in = h.enter("silverpine", &alice, a);
    let _bob_in = h.enter("silverpine", &bob, b);
    alice_in.wait_player(b, |_| true);
    alice_in.send(ClientMsg::Inspect { character_id: b });
    let msg = alice_in.wait(|m| matches!(m, ServerMsg::Inspected { .. }));
    let json = serde_json::to_value(&msg).unwrap();
    let mut keys: Vec<_> = json["character"].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["character_id", "guild", "name", "total_level"]);
    assert_eq!(json["character"]["total_level"], 10, "10 skills at level 1");
    let mut keys: Vec<_> = json.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["character", "source", "type"], "not whose it is");
}

/// Moderators and admins also learn which account a character belongs to, so they can act on it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn staff_see_the_account_behind_a_character() {
    let h = start("eu").await;
    let (account, bob) = h.account(Role::Player).await;
    let nick: String =
        sqlx::query_scalar("SELECT nickname FROM account_profile WHERE account_id = $1")
            .bind(account)
            .fetch_one(&h.global)
            .await
            .unwrap();
    let b = h.character("silverpine", &bob).await;
    let _bob_in = h.enter("silverpine", &bob, b);
    for role in [Role::Moderator, Role::Admin] {
        let (_, token) = h.account(role).await;
        let id = h.character("silverpine", &token).await;
        let staff = h.enter("silverpine", &token, id);
        staff.wait_player(b, |_| true);
        staff.send(ClientMsg::Inspect { character_id: b });
        let msg = staff.wait(|m| matches!(m, ServerMsg::Inspected { .. }));
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(
            json["owner"],
            json!({"account_id": account, "nickname": nick}),
            "{role:?}"
        );
        assert_eq!(json["character"]["character_id"], b);
    }
}

/// Lock order and pause for the concurrency test.
///
/// **Inputs:** `order`, `pause_ms`. **Output:** the mode (10 attempts).
fn mode(order: LockOrder, pause_ms: u64) -> TradeMode {
    TradeMode {
        order,
        pause: Duration::from_millis(pause_ms),
        max_attempts: 10,
    }
}

/// 200 concurrent trades conserve gold. Ordered locking never deadlocks; unordered locking
/// deadlocks, PostgreSQL detects it, and the trade is retried (Part 1 §4.3).
#[tokio::test]
#[ignore = "needs the running stack"]
async fn concurrent_trades_conserve_gold_and_ordering_prevents_deadlocks() {
    let h = start("eu").await;
    let db = h.realm_db("ironhollow").await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .connect(&h.topo.realm("ironhollow").unwrap().1.primary.url_from_env())
        .await
        .unwrap();
    let (_, token) = h.account(Role::Player).await;
    let mut ids = Vec::new();
    for _ in 0..8 {
        let id = h.character("ironhollow", &token).await;
        set_gold(&db, id, 10_000).await;
        ids.push(id);
    }
    let total = || async {
        let t: i64 = sqlx::query_scalar(
            "SELECT sum(gold)::bigint FROM character WHERE character_id = ANY($1)",
        )
        .bind(&ids)
        .fetch_one(&db)
        .await
        .unwrap();
        t
    };
    assert_eq!(total().await, 80_000);

    let ordered = run_trades(&pool, &ids, 200, 5, mode(LockOrder::Ordered, 5), 8).await;
    assert_eq!(ordered.committed, 200, "{ordered:?}");
    assert_eq!(
        ordered.deadlocks, 0,
        "fixed lock order can't deadlock: {ordered:?}"
    );
    assert_eq!(total().await, 80_000);

    let unordered = run_trades(&pool, &ids, 200, 5, mode(LockOrder::Unordered, 30), 8).await;
    assert_eq!(
        unordered.committed, 200,
        "every trade eventually commits: {unordered:?}"
    );
    assert!(
        unordered.deadlocks >= 1,
        "unordered locking deadlocks: {unordered:?}"
    );
    assert_eq!(total().await, 80_000, "gold is conserved");
}

/// The push sums total_xp per account over this region's realms into the global primary, and
/// the result reaches the regional replicas (eventual consistency, Part 1 Table 4).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn leaderboard_push_reaches_the_replicas() {
    let h = start("eu").await;
    let (account, token) = h.account(Role::Player).await;
    let a = h.character("silverpine", &token).await;
    let b = h.character("ironhollow", &token).await;
    for (realm, id) in [("silverpine", a), ("ironhollow", b)] {
        h.train(realm, &token, id, 2).await;
    }
    let mut expected = 0i64;
    for realm in ["silverpine", "ironhollow"] {
        let xp: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(total_xp), 0)::bigint FROM character WHERE account_id = $1",
        )
        .bind(account)
        .fetch_one(&h.realm_db(realm).await)
        .await
        .unwrap();
        expected += xp;
    }
    assert!(expected > 0);

    game_server::leaderboard::push_leaderboard(&h.state)
        .await
        .unwrap();
    let pushed: i64 = sqlx::query_scalar(
        "SELECT total_xp FROM leaderboard_entry WHERE account_id = $1 AND region_id = 'eu'",
    )
    .bind(account)
    .fetch_one(&h.global)
    .await
    .unwrap();
    assert_eq!(pushed, expected);

    for region in &h.topo.regions {
        let rep = common::db::connect(&region.replica, 1).await.unwrap();
        let mut seen = None;
        for _ in 0..20 {
            seen = sqlx::query_scalar::<_, i64>(
                "SELECT total_xp FROM leaderboard_entry WHERE account_id = $1 AND region_id = 'eu'",
            )
            .bind(account)
            .fetch_optional(&rep)
            .await
            .unwrap();
            if seen == Some(expected) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(seen, Some(expected), "{}", region.replica.service);
    }
    let (_, board) = h.get("/leaderboard?limit=1", &token).await;
    assert_eq!(board["data"]["me"]["total_xp"], expected);
}
