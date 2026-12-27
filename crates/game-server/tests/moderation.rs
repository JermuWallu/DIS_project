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

/// Moderators find a player by the name of a character, on every realm of the region: the exact
/// name first, read from the async replicas, with the account behind it. Players get 403.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn characters_are_found_by_name() {
    let h = start("eu").await;
    let (_, mod_token) = h.account(Role::Moderator).await;
    let (player, token) = h.account(Role::Player).await;
    let nick: String =
        sqlx::query_scalar("SELECT nickname FROM account_profile WHERE account_id = $1")
            .bind(player)
            .fetch_one(&h.global)
            .await
            .unwrap();
    // The short name is a prefix of the long one, which sorts first by realm.
    let short = unique("Fi", 16);
    let long = format!("{short} II");
    let mut ids = Vec::new();
    for (realm, name) in [("silverpine", &long), ("ironhollow", &short)] {
        let path = format!("/realms/{realm}/characters");
        let (s, body) = h.post(&path, &token, json!({"name": name})).await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
        ids.push(body["data"]["character_id"].clone());
    }

    let path = format!("/mod/characters?name={}", short.to_uppercase());
    let mut body = Value::Null;
    for _ in 0..40 {
        body = h.get(&path, &mod_token).await.1;
        if body["matches"].as_array().is_some_and(|m| m.len() == 2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let hit = |id: &Value, name: &str, realm: &str, realm_name: &str| {
        json!({
            "character_id": id, "name": name, "realm_id": realm, "realm_name": realm_name,
            "account_id": player, "nickname": nick,
        })
    };
    let expected = json!({
        "matches": [
            hit(&ids[1], &short, "ironhollow", "Ironhollow"),
            hit(&ids[0], &long, "silverpine", "Silverpine"),
        ],
        "unavailable": [],
    });
    assert_eq!(body, expected);

    for (query, token, status) in [
        (&short[..], &token, StatusCode::FORBIDDEN),
        ("%20", &mod_token, StatusCode::BAD_REQUEST),
    ] {
        let (s, _) = h.get(&format!("/mod/characters?name={query}"), token).await;
        assert_eq!(s, status, "{query:?}");
    }
    // A wildcard is an ordinary character, and no name contains one.
    let (_, body) = h.get("/mod/characters?name=%25", &mod_token).await;
    assert_eq!(body["matches"], json!([]));
}

/// While the replica of one realm can't be read, the others are still searched, and the answer
/// says which realm is missing.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn character_search_names_the_realms_it_could_not_read() {
    let h = start("eu").await;
    let (_, mod_token) = h.account(Role::Moderator).await;
    h.state.realm("ironhollow").unwrap().replica.close().await;
    let (s, body) = h.get("/mod/characters?name=Aria", &mod_token).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["unavailable"], json!(["Ironhollow"]));
    assert_eq!(body["matches"][0]["name"], "Aria");
    assert_eq!(body["matches"][0]["nickname"], "AriaStormvale");
}

/// A chat message reaches the moderator's view through the async replica.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn moderator_sees_new_chat_from_the_replica() {
    let h = start("eu").await;
    let (_, mod_token) = h.account(Role::Moderator).await;
    let (player, token) = h.account(Role::Player).await;
    let c = h.character("silverpine", &token).await;
    let text = unique("rude words ", 30);
    let speaker = h.enter("silverpine", &token, c);
    speaker.wait_player(c, |_| true);
    speaker.say(&text);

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
