//! Integration tests for Task 9 on the game server: world-entity spawn/edit/delete on the realm
//! primary (SPEC S4, Part 1 Fig 4). Run: `cargo test -p game-server --test admin -- --ignored`.

mod support;

use common::auth::Role;
use common::static_data::ZONES;
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::start;

/// Spawn, list, edit and delete an entity; each change is on Silverpine only and audited there.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn admin_manages_world_entities() {
    let h = start("eu").await;
    let (admin, token) = h.account(Role::Admin).await;
    let silver = h.realm_db("silverpine").await;
    let iron = h.realm_db("ironhollow").await;

    let (s, body) = h
        .post(
            "/admin/realms/silverpine/entities",
            &token,
            json!({"template_id": 1, "zone": ZONES[0]}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(body["source"], "silverpine-primary");
    let id = body["data"]["entity_id"].as_i64().unwrap();
    assert_eq!(body["data"]["spawned_by"], admin);
    assert!(
        body["data"]["level"].as_i64().unwrap() >= 1,
        "defaults to the template level"
    );

    let (s, list) = h.get("/admin/realms/silverpine/entities", &token).await;
    assert_eq!(s, StatusCode::OK);
    let row = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["entity_id"] == id)
        .expect("listed");
    assert_ne!(row["spawned_by_name"], "system");
    let on_iron: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM world_entity WHERE entity_id = $1 AND spawned_by = $2",
    )
    .bind(id)
    .bind(admin)
    .fetch_one(&iron)
    .await
    .unwrap();
    assert_eq!(on_iron, 0, "only on Silverpine");

    let (s, body) = h
        .call(
            Method::PATCH,
            &format!("/admin/realms/silverpine/entities/{id}"),
            Some(&token),
            Some(json!({"zone": ZONES[2], "level": 77})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"]["zone"].as_str().unwrap(),
            body["data"]["level"].as_i64().unwrap()
        ),
        (ZONES[2], 77)
    );

    let (s, _) = h
        .call(
            Method::DELETE,
            &format!("/admin/realms/silverpine/entities/{id}"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM world_entity WHERE entity_id = $1")
        .bind(id)
        .fetch_one(&silver)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let audited: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM audit_log WHERE target_id = $1 AND actor_id = $2 ORDER BY audit_id",
    )
    .bind(id)
    .bind(admin)
    .fetch_all(&silver)
    .await
    .unwrap();
    assert_eq!(audited, ["entity_spawn", "entity_edit", "entity_delete"]);
}

/// Only admins edit the world; bad input is refused.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn world_editor_rules() {
    let h = start("eu").await;
    let (_, admin) = h.account(Role::Admin).await;
    let (_, moderator) = h.account(Role::Moderator).await;
    let spawn = json!({"template_id": 1, "zone": ZONES[0]});

    assert_eq!(
        h.post(
            "/admin/realms/silverpine/entities",
            &moderator,
            spawn.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.get("/admin/realms/silverpine/entities", &moderator)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.post("/admin/realms/stonebrook/entities", &admin, spawn)
            .await
            .0,
        StatusCode::NOT_FOUND,
        "other region"
    );
    for bad in [
        json!({"template_id": 9999, "zone": ZONES[0]}),
        json!({"template_id": 1, "zone": "Narnia"}),
        json!({"template_id": 1, "zone": ZONES[0], "level": 0}),
        json!({"template_id": 1, "zone": ZONES[0], "level": 100}),
    ] {
        assert_eq!(
            h.post("/admin/realms/silverpine/entities", &admin, bad.clone())
                .await
                .0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    let missing = "/admin/realms/silverpine/entities/900000000000";
    assert_eq!(
        h.call(
            Method::PATCH,
            missing,
            Some(&admin),
            Some(json!({"level": 5}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.call(Method::DELETE, missing, Some(&admin), None).await.0,
        StatusCode::NOT_FOUND
    );
}
