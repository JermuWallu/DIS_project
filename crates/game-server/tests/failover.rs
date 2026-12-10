//! Integration test for Task 10: automatic realm failover (SPEC Success Criterion 4, Part 1 §3.4).
//!
//! Disruptive: kills `silverpine-primary` and rebuilds the Silverpine cluster, twice. Run alone:
//! `cargo test -p game-server --test failover -- --ignored` (the last step of
//! `scripts/test_all.sh`).

mod support;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use common::auth::Role;
use game_server::Options;
use reqwest::StatusCode;
use serde_json::json;
use support::{start, start_with, unique};

/// Runs a script from `scripts/` and fails the test if it fails.
///
/// **Inputs:** `name`, `arg`. **Output:** none.
fn script(name: &str, arg: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts")
        .join(name);
    let status = Command::new(path).arg(arg).status().unwrap();
    assert!(status.success(), "{name} {arg} failed");
}

/// Kill the primary → the standby is promoted → play (trade, chat) continues within ~10 s with
/// no gold lost; other realms and the other region are unaffected; after `reset_realm.sh` the
/// realm is back on its primary, and the whole cycle works a second time.
#[tokio::test]
#[ignore = "disruptive: kills and rebuilds the Silverpine cluster"]
async fn failover_keeps_the_realm_playable() {
    let opts = Options {
        background_jobs: true,
        health_interval: Duration::from_secs(1),
        ..Options::default()
    };
    let h = start_with("eu", opts).await;
    let na = start("na").await;
    let (_, token) = h.account(Role::Player).await;
    let a = h.character("silverpine", &token).await;
    let b = h.character("silverpine", &token).await;
    let iron = h.character("ironhollow", &token).await;
    let handle = h.state.realm("silverpine").unwrap();
    let realm_gold = || async {
        let total: i64 = sqlx::query_scalar("SELECT sum(gold)::bigint FROM character")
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
    let trade = json!({"from_character_id": a, "to_character_id": b, "amount": 1});

    for round in 1..=2 {
        let before = realm_gold().await;
        script("fail_realm.sh", "silverpine");
        let started = Instant::now();
        loop {
            let (s, _) = h
                .post("/realms/silverpine/trade", &token, trade.clone())
                .await;
            if s == StatusCode::OK {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "round {round}: no trade within 20 s (last {s})"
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
        assert_eq!(
            realm_gold().await,
            before,
            "round {round}: no gold lost or created"
        );

        let text = unique("after failover ", 30);
        let (s, _) = h
            .post(
                "/realms/silverpine/chat",
                &token,
                json!({"character_id": a, "body": text}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "chat works on the promoted standby");
        let (_, chat) = h.get("/realms/silverpine/chat?limit=10", &token).await;
        assert!(
            chat["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["body"] == text.as_str())
        );

        let (s, _) = h
            .post(
                &format!("/realms/ironhollow/characters/{iron}/train"),
                &token,
                json!({"skill_id": 3}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "Ironhollow is unaffected");
        let (s, body) = na.get("/realms", &token).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body[0]["status"], "online", "the NA region is unaffected");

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
        assert_eq!(
            realm_gold().await,
            before,
            "round {round}: data survived the rebuild"
        );
        let (s, _) = h
            .post("/realms/silverpine/trade", &token, trade.clone())
            .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "round {round}: trading on the rebuilt primary"
        );
    }
}
