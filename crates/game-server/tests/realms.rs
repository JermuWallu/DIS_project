//! Integration tests for Task 6: region and realm selection (Fig 2, SPEC S2).
//! Run: `cargo test -p game-server --test realms -- --ignored` (needs the stack + seed).

mod support;

use common::auth::Role;
use reqwest::StatusCode;
use serde_json::json;
use support::{start, unique};

/// The EU server lists exactly its own realms, each online with a population.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn realm_list_is_per_region() {
    let h = start("eu").await;
    let (_, token) = h.seeded("AriaStormvale").await;
    let (s, body) = h.get("/realms", &token).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let realms = body.as_array().unwrap();
    let ids: Vec<_> = realms.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["silverpine", "ironhollow"]);
    assert!(
        realms
            .iter()
            .all(|r| r["status"] == "online" && r["population"].as_i64().unwrap() > 0)
    );
    assert_eq!(realms[0]["your_characters"], 2, "Aria and Bramblewick");
    assert_eq!(realms[0]["primary_node"], "silverpine-primary");

    let na = start("na").await;
    let (_, body) = na.get("/realms", &token).await;
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["id"], "stonebrook");
}

/// A new character gets 10 level-1 skills in one transaction and exists only on its own realm.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn character_is_created_on_one_realm_only() {
    let h = start("eu").await;
    let (account, token) = h.account(Role::Player).await;
    let name = unique("Hero", 20);
    let (s, body) = h
        .post(
            "/realms/silverpine/characters",
            &token,
            json!({"name": name}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(body["source"], "silverpine-primary");
    let ch = &body["data"];
    assert_eq!(ch["skills"].as_array().unwrap().len(), 10);
    assert!(
        ch["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["level"] == 1 && s["xp"] == 0)
    );
    assert_eq!(ch["total_xp"], 0);

    let (_, list) = h.get("/realms/silverpine/characters", &token).await;
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    let (_, list) = h.get("/realms/ironhollow/characters", &token).await;
    assert_eq!(
        list["data"].as_array().unwrap().len(),
        0,
        "not visible on Ironhollow"
    );

    // Check the databases directly: the row is in Silverpine's fragment, not Ironhollow's.
    for (realm, expected) in [("silverpine", 1i64), ("ironhollow", 0)] {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM character WHERE account_id = $1")
            .bind(account)
            .fetch_one(&h.realm_db(realm).await)
            .await
            .unwrap();
        assert_eq!(n, expected, "{realm}");
    }
}

/// Duplicate names on a realm get 409; bad names get 400; realms of another region get 404.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn character_creation_rules() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Player).await;
    let (s, _) = h
        .post(
            "/realms/silverpine/characters",
            &token,
            json!({"name": "Aria"}),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "Aria already exists on Silverpine");
    for bad in ["x", "", "This name is far too long", "Bad<Name>"] {
        let (s, _) = h
            .post(
                "/realms/silverpine/characters",
                &token,
                json!({"name": bad}),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    let (s, _) = h
        .post(
            "/realms/stonebrook/characters",
            &token,
            json!({"name": unique("Na", 20)}),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "Stonebrook belongs to the NA game server"
    );
}

/// The cross-database account check (§4.1): a token for an account that isn't in the global DB
/// can't create a character.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn unknown_account_cannot_create_characters() {
    let h = start("eu").await;
    let ghost = 9_000_000_000i64;
    let token = h.token(ghost, "Ghost", Role::Player);
    let (s, _) = h
        .post(
            "/realms/silverpine/characters",
            &token,
            json!({"name": unique("Gh", 20)}),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM character WHERE account_id = $1")
        .bind(ghost)
        .fetch_one(&h.realm_db("silverpine").await)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

/// Friends come from the regional replica of the global DB, with the realms each friend plays on
/// read from the realm DBs (Fig 2 reads several databases at once).
#[tokio::test]
#[ignore = "needs the running stack"]
async fn friends_come_from_the_regional_replica() {
    let h = start("eu").await;
    let (_, token) = h.seeded("AriaStormvale").await;
    let (s, body) = h.get("/friends", &token).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "global-replica-eu");
    let friends = body["data"].as_array().unwrap();
    let kelvorn = friends
        .iter()
        .find(|f| f["nickname"] == "Kelvorn")
        .expect("Kelvorn is a friend");
    assert_eq!(kelvorn["realms"], json!(["Silverpine"]));
    let grimtusk = friends
        .iter()
        .find(|f| f["nickname"] == "Grimtusk")
        .unwrap();
    assert_eq!(grimtusk["realms"], json!(["Ironhollow"]));
}

/// The leaderboard comes from the regional replica, sorted by XP, with the caller's own rank.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn leaderboard_from_the_regional_replica() {
    let h = start("na").await;
    let (aria, token) = h.seeded("AriaStormvale").await;
    let (s, body) = h.get("/leaderboard?limit=10", &token).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "global-replica-na");
    let top = body["data"]["top"].as_array().unwrap();
    assert_eq!(top.len(), 10);
    assert_eq!(top[0]["rank"], 1);
    assert!(
        top.windows(2)
            .all(|w| w[0]["total_xp"].as_i64() >= w[1]["total_xp"].as_i64())
    );
    assert_eq!(body["data"]["me"]["account_id"], aria);
}
