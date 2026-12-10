//! Integration tests for Task 8 on the game server: moderator reads come from the realm async
//! replicas, and every service honours kicks (SPEC S3, Assumption 4, Success Criteria 8 and 10).
//! Run: `cargo test -p game-server --test moderation -- --ignored`.

mod support;

use std::time::Duration;

use common::auth::Role;
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{start, unique};

/// The view of one realm in a moderator response.
///
/// **Inputs:** `body`, `realm`. **Output:** that realm's JSON object.
fn realm<'a>(body: &'a Value, realm: &str) -> &'a Value {
    body.as_array()
        .unwrap()
        .iter()
        .find(|r| r["realm_id"] == realm)
        .unwrap()
}

/// A moderator sees Aria's characters, activity and chat on every EU realm, read from each
/// realm's async replica. Players get 403.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn moderator_reads_come_from_the_realm_replicas() {
    let h = start("eu").await;
    let (_, mod_token) = h.account(Role::Moderator).await;
    let (aria, aria_token) = h.seeded("AriaStormvale").await;

    let (s, body) = h
        .get(&format!("/mod/accounts/{aria}/realms"), &mod_token)
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let silver = realm(&body, "silverpine");
    assert_eq!(silver["source"], "silverpine-replica");
    let names: Vec<&str> = silver["characters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"Aria") && names.contains(&"Bramblewick"),
        "{names:?}"
    );
    assert!(!silver["activity"].as_array().unwrap().is_empty());
    let iron = realm(&body, "ironhollow");
    assert_eq!(iron["source"], "ironhollow-replica");
    assert_eq!(iron["characters"][0]["name"], "Ashveil");

    let (s, _) = h
        .get(&format!("/mod/accounts/{aria}/realms"), &aria_token)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// A chat message reaches the moderator's view through the async replica.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn moderator_sees_new_chat_from_the_replica() {
    let h = start("eu").await;
    let (_, mod_token) = h.account(Role::Moderator).await;
    let (player, token) = h.account(Role::Player).await;
    let c = h.character("silverpine", &token).await;
    let text = unique("rude words ", 30);
    let (s, _) = h
        .post(
            "/realms/silverpine/chat",
            &token,
            json!({"character_id": c, "body": text}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);

    let mut seen = false;
    for _ in 0..40 {
        let (_, body) = h
            .get(&format!("/mod/accounts/{player}/realms"), &mod_token)
            .await;
        seen = realm(&body, "silverpine")["chat"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["body"] == text.as_str());
        if seen {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(seen, "message replicated to silverpine-replica");
}

/// After a kick, the game server rejects the old token as soon as the regional replica has the
/// new `kicked_at`.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn game_server_rejects_kicked_tokens() {
    let h = start("eu").await;
    let (id, token) = h.account(Role::Player).await;
    let (s, _) = h.get("/realms", &token).await;
    assert_eq!(s, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(5)).await;
    sqlx::query("UPDATE account_profile SET kicked_at = now() WHERE account_id = $1")
        .bind(id)
        .execute(&h.global)
        .await
        .unwrap();
    let mut status = StatusCode::OK;
    for _ in 0..40 {
        status = h.get("/realms", &token).await.0;
        if status == StatusCode::UNAUTHORIZED {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
