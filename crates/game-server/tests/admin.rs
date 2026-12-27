//! Integration tests for Task 9 on the game server: world-entity spawn/edit/delete on the realm
//! primary (SPEC S4, Part 1 Fig 4). Run: `cargo test -p game-server --test admin -- --ignored`.

mod support;

use common::auth::Role;
use common::map::town;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{Harness, start};

/// Templates used here (see `common::static_data::ENTITY_TEMPLATES`).
const WOLF: i32 = 1;
const SOLDIER: i32 = 14;

/// The path of a realm's entities. **Inputs:** `realm`; `id` – one of them. **Output:** the path.
fn entities(realm: &str, id: Option<i64>) -> String {
    let id = id.map(|id| format!("/{id}")).unwrap_or_default();
    format!("/admin/realms/{realm}/entities{id}")
}

/// Sends a change of an entity on Silverpine.
///
/// **Inputs:** `h`, `token`, `id`, `body`. **Output:** `(status, json)`.
async fn patch(h: &Harness, token: &str, id: i64, body: Value) -> (StatusCode, Value) {
    let path = entities("silverpine", Some(id));
    h.call(Method::PATCH, &path, Some(token), Some(body)).await
}

/// Removes an entity from Silverpine. **Inputs:** `h`, `token`, `id`. **Output:** the status.
async fn delete(h: &Harness, token: &str, id: i64) -> StatusCode {
    let path = entities("silverpine", Some(id));
    h.call(Method::DELETE, &path, Some(token), None).await.0
}

/// Places, lists, changes, moves and deletes an entity; each change is on Silverpine only and
/// audited there.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn admin_manages_world_entities() {
    let h = start("eu").await;
    let (admin, token) = h.account(Role::Admin).await;
    let silver = h.realm_db("silverpine").await;
    let iron = h.realm_db("ironhollow").await;

    // A soldier, by default with the name, level and role of the template.
    let (s, body) = h
        .post(
            &entities("silverpine", None),
            &token,
            json!({"template_id": SOLDIER, "x": 34, "y": 17}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    assert_eq!(body["source"], "silverpine-primary");
    let soldier = &body["data"];
    let id = soldier["entity_id"].as_i64().unwrap();
    assert_eq!(soldier["spawned_by"], admin);
    assert_eq!((&soldier["x"], &soldier["y"]), (&json!(34), &json!(17)));
    assert_eq!(
        (&soldier["name"], &soldier["kind"], &soldier["npc_role"]),
        (&json!("Soldier"), &json!("npc"), &json!("soldier"))
    );

    let (s, list) = h.get(&entities("silverpine", None), &token).await;
    assert_eq!(s, StatusCode::OK);
    let rows = list["data"].as_array().unwrap();
    let row = rows.iter().find(|e| e["entity_id"] == id).expect("listed");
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

    // A new name and role; what isn't mentioned stays.
    let change = json!({"name": " Old Hobb ", "npc_role": "towner"});
    let (s, body) = patch(&h, &token, id, change).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let e = &body["data"];
    assert_eq!(
        (&e["name"], &e["npc_role"]),
        (&json!("Old Hobb"), &json!("towner"))
    );
    assert_eq!((&e["x"], &e["y"]), (&json!(34), &json!(17)));
    // Moved; an empty name is the template's again.
    let (s, body) = patch(&h, &token, id, json!({"place": [35, 18], "name": ""})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let e = &body["data"];
    assert_eq!((&e["x"], &e["y"]), (&json!(35), &json!(18)));
    assert_eq!(
        (&e["name"], &e["npc_role"]),
        (&json!("Soldier"), &json!("towner"))
    );

    assert_eq!(delete(&h, &token, id).await, StatusCode::NO_CONTENT);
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
    assert_eq!(
        audited,
        [
            "entity_spawn",
            "entity_edit",
            "entity_edit",
            "entity_delete"
        ]
    );
}

/// Two admins who want the same tile at the same moment: one gets it, the other is told so, and
/// nothing can be moved onto a taken tile either.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn a_tile_holds_one_entity() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Admin).await;
    let path = entities("silverpine", None);
    let wolf = |x: i32| json!({"template_id": WOLF, "x": x, "y": 21, "level": 7});
    let (a, b) = tokio::join!(
        h.post(&path, &token, wolf(24)),
        h.post(&path, &token, wolf(24))
    );
    let (won, lost) = if a.0 == StatusCode::CREATED {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(won.0, StatusCode::CREATED, "{}", won.1);
    assert_eq!(lost.0, StatusCode::CONFLICT, "{}", lost.1);
    assert!(lost.1["error"].as_str().unwrap().contains("24, 21"));
    let first = won.1["data"]["entity_id"].as_i64().unwrap();

    let (s, second) = h.post(&path, &token, wolf(23)).await;
    assert_eq!(s, StatusCode::CREATED, "{second}");
    let second = second["data"]["entity_id"].as_i64().unwrap();
    let (s, _) = patch(&h, &token, second, json!({"place": [24, 21]})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, list) = h.get(&path, &token).await;
    let rows = list["data"].as_array().unwrap();
    let still = rows.iter().find(|e| e["entity_id"] == second).unwrap();
    assert_eq!((&still["x"], &still["level"]), (&json!(23), &json!(7)));
    for id in [first, second] {
        assert_eq!(delete(&h, &token, id).await, StatusCode::NO_CONTENT);
    }
}

/// Only admins edit the world; bad input is refused.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn world_editor_rules() {
    let h = start("eu").await;
    let (_, admin) = h.account(Role::Admin).await;
    let (_, moderator) = h.account(Role::Moderator).await;
    let path = entities("silverpine", None);
    let wolf = json!({"template_id": WOLF, "x": 36, "y": 9});

    let (s, _) = h.post(&path, &moderator, wolf.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = h.get(&path, &moderator).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = h.post(&entities("stonebrook", None), &admin, wolf).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "other region");

    let (spawn, plate) = (town().spawn, town().training_tile(5).unwrap());
    let at = |template: i32, (x, y): (i32, i32)| json!({"template_id": template, "x": x, "y": y});
    let with = |template: i32, key: &str, value: Value| {
        let mut body = at(template, (36, 9));
        body[key] = value;
        body
    };
    for bad in [
        at(9999, (36, 9)),
        at(WOLF, (0, 0)),    // a tree
        at(WOLF, (-3, 900)), // not on the map
        at(WOLF, spawn),
        at(WOLF, plate),
        with(WOLF, "level", json!(0)),
        with(WOLF, "level", json!(100)),
        with(WOLF, "name", json!("<b>Wolf</b>")),
        with(WOLF, "npc_role", json!("soldier")), // wolves don't talk
        with(SOLDIER, "npc_role", json!("king")),
    ] {
        let (s, body) = h.post(&path, &admin, bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }

    // The same rules hold for changes.
    let (s, body) = h.post(&path, &admin, at(WOLF, (36, 9))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let id = body["data"]["entity_id"].as_i64().unwrap();
    for bad in [
        json!({"place": [0, 0]}),
        json!({"place": spawn}),
        json!({"level": 100}),
        json!({"name": "x"}),
        json!({"npc_role": "towner"}),
    ] {
        let (s, body) = patch(&h, &admin, id, bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    assert_eq!(delete(&h, &admin, id).await, StatusCode::NO_CONTENT);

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
