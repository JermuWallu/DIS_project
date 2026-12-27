//! Integration test for Task 10: automatic realm failover (SPEC Success Criterion 4, Part 1 §3.4).
//!
//! Disruptive: kills `silverpine-primary` and rebuilds the Silverpine cluster, twice. Run alone:
//! `cargo test -p game-server --test failover -- --ignored` (the last step of
//! `scripts/test_all.sh`).

mod support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use common::api::NodeHealth::{self, Down, Healthy, OutOfDate, Promoted};
use common::auth::Role;
use common::map::Dir;
use common::world_msg::{ClientMsg, SaveState, ServerMsg};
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

/// Only one test at a time may break the Silverpine cluster.
static CLUSTER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Runs a `docker compose` command on the Silverpine standby. **Inputs:** `action`. **Output:** none.
fn standby(action: &str) {
    let done = Command::new("docker")
        .args(["compose", action, "silverpine-standby"])
        .status()
        .unwrap();
    assert!(done.success());
}

/// Stopping only the standby: commits wait for it, because it is synchronous. With more players
/// saving than the server has connections, the primary still counts as healthy, nothing is
/// promoted, and every save that waited is committed once the standby is back.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "disruptive: stops the Silverpine standby"]
async fn a_stopped_standby_causes_no_failover() {
    let _alone = CLUSTER.lock().await;
    let opts = Options {
        background_jobs: true,
        health_interval: Duration::from_secs(1),
        ..support::test_options()
    };
    let h = start_with("eu", opts).await;
    let handle = h.state.realm("silverpine").unwrap();
    let (_, admin_token) = h.account(Role::Admin).await;
    let e = h.character("silverpine", &admin_token).await;
    let admin = h.enter("silverpine", &admin_token, e);
    let crystals = |states: [NodeHealth; 3]| {
        admin.wait_cluster(|c| c.nodes.iter().map(|n| c.health(n)).eq(states));
    };
    crystals([Healthy; 3]);
    let (_, token) = h.account(Role::Player).await;
    let mut trainees = Vec::new();
    for _ in 0..46 {
        let id = h.character("silverpine", &token).await;
        trainees.push(h.start_training("silverpine", &token, id, 7).await);
    }

    admin.skip();
    standby("stop");
    let stopped = Instant::now();
    let mut waiting = HashMap::new();
    let mut seen_down = false;
    while stopped.elapsed() < Duration::from_secs(10) {
        match admin.recv(Duration::from_millis(100)) {
            Some(ServerMsg::Save { id, state, .. }) => match state {
                SaveState::Started => {
                    waiting.insert(id, Instant::now());
                }
                SaveState::Committed { .. } if stopped.elapsed() > Duration::from_secs(1) => {
                    panic!("committed without the standby")
                }
                _ => {
                    waiting.remove(&id);
                }
            },
            Some(ServerMsg::Cluster { realm }) => {
                let states: Vec<_> = realm.nodes.iter().map(|n| realm.health(n)).collect();
                seen_down |= states[1] == Down;
                if seen_down {
                    assert_eq!(states, [Healthy, Down, Healthy], "the primary is fine");
                }
            }
            _ => {}
        }
    }
    assert!(seen_down);
    // A save without a connection is given up after 3 s; the others are waiting for the standby.
    waiting.retain(|_, started| started.elapsed() > Duration::from_secs(4));
    println!("{} saves wait for the standby", waiting.len());
    assert!(waiting.len() >= 36, "a full town has a connection each");
    assert!(!handle.is_failed_over());

    standby("start");
    let end = Instant::now() + Duration::from_secs(30);
    while !waiting.is_empty() {
        assert!(Instant::now() < end, "{} saves never ended", waiting.len());
        if let Some(ServerMsg::Save { id, state, .. }) = admin.recv(Duration::from_millis(100)) {
            match state {
                SaveState::Committed { nodes, .. } => {
                    assert_eq!(nodes, ["silverpine-primary", "silverpine-standby"]);
                    waiting.remove(&id);
                }
                SaveState::Failed => {
                    assert!(!waiting.contains_key(&id), "a waiting save was lost");
                }
                _ => {}
            }
        }
    }
    crystals([Healthy; 3]);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!handle.is_failed_over(), "nothing was promoted");
    assert_eq!(handle.primary().name, "silverpine-primary");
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
    let _alone = CLUSTER.lock().await;
    let opts = Options {
        background_jobs: true,
        health_interval: Duration::from_secs(1),
        ..support::test_options()
    };
    let h = start_with("eu", opts.clone()).await;
    let na = start("na").await;
    let (_, token) = h.account(Role::Player).await;
    let a = h.character("silverpine", &token).await;
    let b = h.character("silverpine", &token).await;
    let iron = h.character("ironhollow", &token).await;
    let c = h.character("silverpine", &token).await;
    let d = h.character("silverpine", &token).await;
    let guest = h.character("silverpine", &token).await;
    let handle = h.state.realm("silverpine").unwrap();
    // More trainees, with the number of sessions each was shown as done.
    let mut crowd = Vec::new();
    for _ in 0..10 {
        let id = h.character("silverpine", &token).await;
        let player = h.start_training("silverpine", &token, id, 7).await;
        crowd.push((id, player, 0i64));
    }
    let trainees: Vec<i64> = crowd.iter().map(|(id, ..)| *id).chain([c]).collect();
    let realm_gold = || async {
        // Without the trainees, who earn gold all the time and are checked separately.
        let total: i64 = sqlx::query_scalar(
            "SELECT sum(gold)::bigint FROM character WHERE character_id <> ALL($1)",
        )
        .bind(&trainees)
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
        // Placed by an admin just before the crash.
        let post = "/admin/realms/silverpine/entities";
        let wolf = serde_json::json!({"template_id": 1, "x": 36, "y": 9});
        let (s, wolf) = h.post(post, &admin_token, wolf).await;
        assert_eq!(s, StatusCode::CREATED, "round {round}: {wolf}");
        let wolf = wolf["data"]["entity_id"].as_i64().unwrap();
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
        // A server that can't change the settings of the promoted standby doesn't use it yet: every
        // save would wait for a standby of its own.
        let fresh = start("eu").await;
        let blocked = fresh.state.realm("silverpine").unwrap();
        blocked.standby.close().await;
        assert!(!game_server::failover::fail_over(&blocked).await);
        assert_eq!(blocked.primary().name, "silverpine-primary");

        // The wolf is still there for whoever enters now, read from the promoted standby.
        let (_, list) = h.get(post, &admin_token).await;
        assert_eq!(list["source"], "silverpine-standby");
        let rows = list["data"].as_array().unwrap();
        assert!(rows.iter().any(|e| e["entity_id"] == wolf), "round {round}");
        let visitor = h.enter("silverpine", &token, guest);
        visitor.wait_entities(|all| all.iter().any(|e| e.entity_id == wolf));
        // Saves now reach one node only, and the admin is told so.
        let (_, saved) = admin.wait_save(
            c,
            |s| matches!(s, SaveState::Committed { nodes, .. } if nodes[0] == "silverpine-standby"),
        );
        assert!(
            matches!(saved, SaveState::Committed { nodes, .. } if nodes == ["silverpine-standby"])
        );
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
                    progress, source, ..
                } = msg
                else {
                    unreachable!()
                };
                assert!(progress.total_xp > shown, "round {round}: XP was lost");
                shown = progress.total_xp;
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
        let path = format!("{post}/{wolf}");
        let (s, _) = h
            .call(reqwest::Method::DELETE, &path, Some(&admin_token), None)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT, "round {round}: wolf kept");
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_message WHERE body = $1")
            .bind(&text)
            .fetch_one(&handle.primary().pool)
            .await
            .unwrap();
        assert_eq!(
            kept, 1,
            "round {round}: writes made after the failover survived the rebuild"
        );
        // They trained all along, also while the realm was rebuilt: nothing that anybody was
        // shown as done is missing.
        for (id, player, shown) in &mut crowd {
            while let Some(msg) = player.recv(Duration::ZERO) {
                *shown += i64::from(matches!(msg, ServerMsg::Trained { .. }));
            }
            let stored: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM activity_log WHERE character_id = $1 AND kind = 'skill_up'",
            )
            .bind(*id)
            .fetch_one(&handle.primary().pool)
            .await
            .unwrap();
            assert!(
                stored >= *shown,
                "round {round}: {shown} sessions done, {stored} stored"
            );
        }
        let slots: Vec<String> =
            sqlx::query_scalar("SELECT wal_status FROM pg_replication_slots ORDER BY slot_name")
                .fetch_all(&handle.primary().pool)
                .await
                .unwrap();
        assert_eq!(slots, ["reserved", "reserved"], "both can catch up later");
        trader
            .trade(b, 1)
            .unwrap_or_else(|e| panic!("round {round}: trading on the rebuilt primary: {e}"));
    }
}

/// Backups and restores also work while a realm runs on its promoted standby: the backup is read from
/// there, because the replica no longer follows, and a restore changes that node.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "disruptive: kills and rebuilds the Ironhollow cluster"]
async fn failover_doesnt_stop_backups() {
    let _alone = CLUSTER.lock().await;
    let opts = Options {
        background_jobs: true,
        health_interval: Duration::from_secs(1),
        restore_warning: Duration::ZERO,
        ..support::test_options()
    };
    let h = start_with("eu", opts).await;
    let handle = h.state.realm("ironhollow").unwrap();
    let (_, admin) = h.account(Role::Admin).await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("ironhollow", &token).await;
    let gold = async |set: Option<i64>| -> i64 {
        sqlx::query_scalar(
            "UPDATE character SET gold = coalesce($2, gold) WHERE character_id = $1 RETURNING gold",
        )
        .bind(id)
        .bind(set)
        .fetch_one(&handle.primary().pool)
        .await
        .unwrap()
    };
    script("fail_realm.sh", "ironhollow");
    let started = Instant::now();
    while !handle.is_failed_over() {
        assert!(started.elapsed() < Duration::from_secs(20), "no failover");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    gold(Some(500)).await;
    let path = "/admin/realms/ironhollow/backups";
    // The daily one may be under way.
    let made = loop {
        let (status, made) = h.post(path, &admin, serde_json::json!(null)).await;
        if status == StatusCode::CREATED {
            break made;
        }
        assert_eq!(status, StatusCode::CONFLICT, "{made}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(made["source"], "ironhollow-standby");
    gold(Some(3)).await;
    let restore = format!("{path}/{}/restore", made["id"].as_str().unwrap());
    let (status, body) = h.post(&restore, &admin, serde_json::json!(null)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let started = Instant::now();
    loop {
        let list = h.get(path, &admin).await.1;
        if list["doing"].is_null() {
            assert!(list["error"].is_null(), "{list}");
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(gold(None).await, 500);
    script("reset_realm.sh", "ironhollow");
    while handle.is_failed_over() {
        assert!(started.elapsed() < Duration::from_secs(120), "not back");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(gold(None).await, 500, "kept by the rebuild");
}
