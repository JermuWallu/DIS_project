//! Integration test for Task 10: automatic realm failover (SPEC Success Criterion 4, Part 1 §3.4).
//!
//! Disruptive: kills `silverpine-primary` and rebuilds the Silverpine cluster, twice. Run alone:
//! `cargo test -p game-server --test failover -- --ignored` (the last step of
//! `scripts/test_all.sh`).

mod support;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use common::api::NodeHealth::{self, Down, Healthy, OutOfDate, Promoted};
use common::auth::Role;
use common::map::Dir;
use common::world_msg::{ClientMsg, ServerMsg};
use game_server::Options;
use reqwest::StatusCode;
use support::{start, start_with, unique};

/// Runs a script from `scripts/`; on failure the test fails with the script's output.
///
/// **Inputs:** `name`, `arg`. **Output:** none.
fn script(name: &str, arg: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name);
    let out = Command::new(path).arg(arg).output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("{text}");
    assert!(out.status.success(), "{name} {arg} failed:\n{text}");
}

/// Kill the primary → the standby is promoted → play (trade, chat) continues within ~10 s with
/// no gold lost; other realms and the other region are unaffected; after `reset_realm.sh` the
/// realm is back on its primary, and the whole cycle works a second time.
///
/// A player in the 2D world keeps the connection through all of it, can walk while no database
/// answers, and goes on training on the new primary without pressing anything. An admin in the
/// town sees each node's state change: the crystals.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "disruptive: kills and rebuilds the Silverpine cluster"]
async fn failover_keeps_the_realm_playable() {
    let opts = Options {
        background_jobs: true,
        health_interval: Duration::from_secs(1),
        ..Options::default()
    };
    let h = start_with("eu", opts.clone()).await;
    let na = start("na").await;
    let (_, token) = h.account(Role::Player).await;
    let a = h.character("silverpine", &token).await;
    let b = h.character("silverpine", &token).await;
    let iron = h.character("ironhollow", &token).await;
    let c = h.character("silverpine", &token).await;
    let d = h.character("silverpine", &token).await;
    let handle = h.state.realm("silverpine").unwrap();
    let realm_gold = || async {
        // Without the trainee, who earns gold all the time and is checked separately.
        let total: i64 =
            sqlx::query_scalar("SELECT sum(gold)::bigint FROM character WHERE character_id <> $1")
                .bind(c)
                .fetch_one(&handle.primary().pool)
                .await
                .unwrap();
        total
    };
    sqlx::query("UPDATE character SET gold = 1000 WHERE character_id = $1")
        .bind(a)
        .execute(&handle.primary().pool)
        .await
        .unwrap();
    let trader = h.enter("silverpine", &token, a);
    let _partner = h.enter("silverpine", &token, b);
    trader.wait_player(b, |_| true);
    let trainee = h.start_training("silverpine", &token, c, 7).await;
    let walker = h.enter("silverpine", &token, d);
    let mut walker_x = walker.wait_player(d, |_| true).x;
    let (_, admin_token) = h.account(Role::Admin).await;
    let e = h.character("silverpine", &admin_token).await;
    let admin = h.enter("silverpine", &admin_token, e);
    let crystals = |states: [NodeHealth; 3]| {
        admin.wait_cluster(|c| c.nodes.iter().map(|n| c.health(n)).eq(states));
    };
    crystals([Healthy; 3]);

    for round in 1..=2 {
        let before = realm_gold().await;
        script("fail_realm.sh", "silverpine");
        let started = Instant::now();
        // Nobody can write now, but the world goes on.
        let dir = if round == 1 { Dir::Left } else { Dir::Right };
        walker.send(ClientMsg::Walk { dir: Some(dir) });
        walker_x = walker
            .wait_player(d, |p| (p.x - walker_x).abs() >= 2 && p.dir == dir)
            .x;
        walker.send(ClientMsg::Walk { dir: None });
        assert_eq!(
            handle.primary().name,
            "silverpine-primary",
            "round {round}: walked before the failover"
        );
        while let Err(last) = trader.trade(b, 1) {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "round {round}: no trade within 20 s (last: {last})"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let took = started.elapsed();
        println!(
            "round {round}: trading again after {:.1} s",
            took.as_secs_f64()
        );
        assert!(took < Duration::from_secs(15), "round {round}: {took:?}");

        let (_, realms) = h.get("/realms", &token).await;
        let silver = realms
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "silverpine")
            .unwrap();
        assert_eq!(silver["status"], "failover");
        assert_eq!(silver["primary_node"], "silverpine-standby");
        crystals([Down, Promoted, OutOfDate]);
        assert_eq!(
            realm_gold().await,
            before,
            "round {round}: no gold lost or created"
        );

        // The trainee goes on by itself, and every session shown as done before is still there.
        let on = |node: &str| {
            let mut shown = 0;
            loop {
                let msg = trainee.wait(|m| matches!(m, ServerMsg::Trained { .. }));
                let ServerMsg::Trained {
                    character, source, ..
                } = msg
                else {
                    unreachable!()
                };
                assert!(character.total_xp > shown, "round {round}: XP was lost");
                shown = character.total_xp;
                if source == node {
                    return shown;
                }
            }
        };
        let shown = on("silverpine-standby");
        let stored: i64 =
            sqlx::query_scalar("SELECT total_xp FROM character WHERE character_id = $1")
                .bind(c)
                .fetch_one(&handle.primary().pool)
                .await
                .unwrap();
        assert!(stored >= shown, "round {round}: {stored} < {shown}");

        let text = unique("after failover ", 30);
        // Panics unless it is stored: chat works on the promoted standby.
        walker.say(&text);
        let (_, chat) = h.get("/realms/silverpine/chat?limit=10", &token).await;
        assert!(
            chat["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["body"] == text.as_str())
        );

        // Panics unless a session is committed: Ironhollow is unaffected.
        h.train("ironhollow", &token, iron, 3).await;
        let (s, body) = na.get("/realms", &token).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body[0]["status"], "online", "the NA region is unaffected");

        if round == 2 {
            // The old primary comes back (e.g. `docker compose up -d`): writable, but on the old
            // timeline without the writes made since the failover. Nothing may trust it.
            let started = Command::new("docker")
                .args(["compose", "start", "silverpine-primary"])
                .status()
                .unwrap();
            assert!(started.success());
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(
                handle.primary().name,
                "silverpine-standby",
                "running server stays on the standby"
            );
            crystals([OutOfDate, Promoted, OutOfDate]);
            // A game server started now must also pick the promoted standby.
            let fresh = start_with("eu", opts.clone()).await;
            let fresh_handle = fresh.state.realm("silverpine").unwrap();
            let started = Instant::now();
            while fresh_handle.primary().name != "silverpine-standby" {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "fresh server stuck on the stale primary"
                );
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        script("reset_realm.sh", "silverpine");
        let started = Instant::now();
        while handle.is_failed_over() {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "round {round}: did not switch back"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert_eq!(handle.primary().name, "silverpine-primary");
        crystals([Healthy; 3]);
        assert_eq!(
            realm_gold().await,
            before,
            "round {round}: data survived the rebuild"
        );
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_message WHERE body = $1")
            .bind(&text)
            .fetch_one(&handle.primary().pool)
            .await
            .unwrap();
        assert_eq!(
            kept, 1,
            "round {round}: writes made after the failover survived the rebuild"
        );
        trader
            .trade(b, 1)
            .unwrap_or_else(|e| panic!("round {round}: trading on the rebuilt primary: {e}"));
    }
}
