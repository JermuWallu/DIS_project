//! Integration tests for Task 7b: realm chat (SPEC Assumption 8).
//! Run: `cargo test -p game-server --test chat -- --ignored` (needs the stack + seed).

mod support;

use std::time::Duration;

use common::auth::Role;
use common::map::{Dir, town};
use common::world_msg::{ClientMsg, ServerMsg};
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{start, unique};

/// Message bodies of a chat response.
///
/// **Inputs:** `body` – JSON response. **Output:** the message texts.
fn bodies(body: &Value) -> Vec<String> {
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["body"].as_str().unwrap().to_string())
        .collect()
}

/// A message posted on Silverpine reaches another player on Silverpine and never Ironhollow.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn chat_is_per_realm() {
    let h = start("eu").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;

    let (_, before) = h.get("/realms/silverpine/chat", &bob).await;
    let last = before["data"]
        .as_array()
        .unwrap()
        .last()
        .map(|m| m["message_id"].as_i64().unwrap())
        .unwrap_or(0);

    let b = h.character("silverpine", &bob).await;
    let (_, carol) = h.account(Role::Player).await;
    let c = h.character("ironhollow", &carol).await;
    let speaker = h.enter("silverpine", &alice, a);
    let listener = h.enter("silverpine", &bob, b);
    let elsewhere = h.enter("ironhollow", &carol, c);
    listener.wait_player(a, |_| true);
    elsewhere.wait_player(c, |_| true);

    let text = unique("hello silverpine ", 40);
    let said = speaker.say(&format!("  {text}  "));
    assert_eq!(said.body, text, "body is trimmed");
    assert_eq!(said.character_id, a);
    assert_eq!(listener.wait_chat(&text), said);
    let end = std::time::Instant::now() + Duration::from_millis(800);
    while std::time::Instant::now() < end {
        let msg = elsewhere.conn.recv(Duration::from_millis(100));
        assert!(!matches!(msg, Some(ServerMsg::Chat { .. })), "{msg:?}");
    }

    let (s, after) = h
        .get(&format!("/realms/silverpine/chat?after={last}"), &bob)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(bodies(&after).contains(&text), "{after}");
    let (_, iron) = h.get("/realms/ironhollow/chat?limit=200", &bob).await;
    assert!(!bodies(&iron).contains(&text));
    let db = h.realm_db("ironhollow").await;
    let leaked: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_message WHERE body = $1")
        .bind(&text)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(leaked, 0);
}

/// Bodies must be 1–200 characters after trimming. You speak only as the character you entered
/// with, and a character can't enter a realm it doesn't belong to.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn chat_rules() {
    let h = start("eu").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    let player = h.enter("silverpine", &alice, a);
    player.wait_player(a, |_| true);
    for bad in ["", "   ", &"x".repeat(201)] {
        player.send(ClientMsg::Chat { body: bad.into() });
        let why = player.wait_notice();
        assert!(why.contains("1–200"), "{} chars: {why}", bad.len());
    }
    let longest = unique("é", 40) + &"é".repeat(160);
    player.say(&longest.chars().take(200).collect::<String>());

    let reason = h.enter("silverpine", &bob, a).wait_closed();
    assert!(reason.contains("not your character"), "{reason}");
    // Character ids are per realm database, so the same number on Ironhollow is either nobody's
    // or someone else's character.
    let reason = h.enter("ironhollow", &alice, a).wait_closed();
    assert!(
        reason.contains("not found") || reason.contains("not your character"),
        "{reason}"
    );
    // The world is the only way to speak: the old HTTP endpoint is gone.
    let (s, _) = h
        .post(
            "/realms/silverpine/chat",
            &alice,
            json!({"character_id": a, "body": "over HTTP"}),
        )
        .await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
}

/// A player muted while in the world can still walk and read chat, but not speak.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn muted_players_cannot_post() {
    let h = start("eu").await;
    let (id, token) = h.account(Role::Player).await;
    let c = h.character("silverpine", &token).await;
    let player = h.enter("silverpine", &token, c);
    player.wait_player(c, |_| true);
    player.say(&unique("not muted yet ", 40));
    sqlx::query("UPDATE account_profile SET status = 'muted' WHERE account_id = $1")
        .bind(id)
        .execute(&h.global)
        .await
        .unwrap();
    // Wait until the regional replica has the new status.
    let replica = common::db::connect(&h.topo.region("eu").unwrap().replica, 1)
        .await
        .unwrap();
    for _ in 0..40 {
        let st: Option<String> =
            sqlx::query_scalar("SELECT status FROM account_profile WHERE account_id = $1")
                .bind(id)
                .fetch_optional(&replica)
                .await
                .unwrap();
        if st.as_deref() == Some("muted") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    player.send(ClientMsg::Chat {
        body: "can you hear me".into(),
    });
    assert!(player.wait_notice().contains("muted"));
    player.send(ClientMsg::Walk {
        dir: Some(Dir::Left),
    });
    player.wait_player(c, |p| p.x < town().spawn.0);
    let (s, _) = h.get("/realms/silverpine/chat", &token).await;
    assert_eq!(s, StatusCode::OK);
}
