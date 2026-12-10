//! Integration tests for Task 7b: realm chat (SPEC Assumption 8).
//! Run: `cargo test -p game-server --test chat -- --ignored` (needs the stack + seed).

mod support;

use std::time::Duration;

use common::auth::Role;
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
#[tokio::test]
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

    let text = unique("hello silverpine ", 40);
    let (s, posted) = h
        .post(
            "/realms/silverpine/chat",
            &alice,
            json!({"character_id": a, "body": format!("  {text}  ")}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{posted}");
    assert_eq!(posted["source"], "silverpine-primary");
    assert_eq!(posted["data"]["body"], text, "body is trimmed");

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

/// Bodies must be 1–200 characters after trimming; you speak only as your own character.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn chat_rules() {
    let h = start("eu").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    for bad in ["", "   ", &"x".repeat(201)] {
        let (s, _) = h
            .post(
                "/realms/silverpine/chat",
                &alice,
                json!({"character_id": a, "body": bad}),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{} chars", bad.len());
    }
    let (s, _) = h
        .post(
            "/realms/silverpine/chat",
            &alice,
            json!({"character_id": a, "body": "é".repeat(200)}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "200 characters is allowed");
    let (s, _) = h
        .post(
            "/realms/silverpine/chat",
            &bob,
            json!({"character_id": a, "body": "not mine"}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A character of another realm can't speak there. Character ids are per realm database, so
    // the same number on Ironhollow is either nobody's (404) or someone else's character (403).
    let (s, _) = h
        .post(
            "/realms/ironhollow/chat",
            &alice,
            json!({"character_id": a, "body": "wrong realm"}),
        )
        .await;
    assert!(
        s == StatusCode::NOT_FOUND || s == StatusCode::FORBIDDEN,
        "{s}"
    );
    let db = h.realm_db("ironhollow").await;
    let stored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM chat_message WHERE body = 'wrong realm'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(stored, 0);
}

/// A muted player can read chat but not post.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn muted_players_cannot_post() {
    let h = start("eu").await;
    let (id, token) = h.account(Role::Player).await;
    let c = h.character("silverpine", &token).await;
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
    let (s, _) = h
        .post(
            "/realms/silverpine/chat",
            &token,
            json!({"character_id": c, "body": "can you hear me"}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = h.get("/realms/silverpine/chat", &token).await;
    assert_eq!(s, StatusCode::OK);
}
