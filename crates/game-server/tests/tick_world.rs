//! Integration tests for Task 13: the 2D world over a real WebSocket (SPEC Decision 10).
//! Run: `cargo test -p game-server --test tick_world -- --ignored` (needs the stack + seed).

mod support;

use std::time::{Duration, Instant};

use common::api::NodeHealth;
use common::auth::Role;
use common::map::{Dir, town};
use common::world_msg::{ClientMsg, SaveKind, SaveState, ServerMsg};
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::{start, start_with};

/// Two players in one realm see each other walk; a player in another realm sees neither.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn players_see_each_other_only_within_their_realm() {
    let h = start("eu").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let (_, carol) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    let b = h.character("silverpine", &bob).await;
    let c = h.character("ironhollow", &carol).await;
    let alice = h.enter("silverpine", &alice, a);
    let bob = h.enter("silverpine", &bob, b);
    let carol = h.enter("ironhollow", &carol, c);

    let spawn = town().spawn;
    let seen = bob.wait_player(a, |p| (p.x, p.y) == spawn);
    assert_eq!((seen.x, seen.y), spawn, "new characters start at the spawn");

    alice.send(ClientMsg::Walk {
        dir: Some(Dir::Left),
    });
    bob.wait_player(a, |p| p.x <= spawn.0 - 3 && p.dir == Dir::Left);
    alice.send(ClientMsg::Walk { dir: None });

    // Carol gets updates of her own world, and never hears of Alice and Bob. Character ids are per
    // realm database, so compare names.
    carol.send(ClientMsg::Walk { dir: Some(Dir::Up) });
    carol.wait_player(c, |p| p.y < spawn.1);
    carol.drain_players(Duration::from_millis(600));
    let names = carol.names();
    let (_, mine) = h
        .get("/realms/silverpine/characters", &h.last_token(a))
        .await;
    let alice_name = mine["data"][0]["name"].as_str().unwrap().to_string();
    assert!(names.contains_key(&c), "herself");
    assert!(!names.values().any(|n| *n == alice_name), "{names:?}");
    assert_eq!(bob.names()[&a], alice_name);
}

/// A bad token, somebody else's character and an unknown character are refused with a reason.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn entering_is_checked() {
    let h = start("eu").await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    for (token, id, expect) in [
        ("not-a-token", a, "token"),
        (bob.as_str(), a, "not your character"),
        (alice.as_str(), i64::MAX, "not found"),
    ] {
        let reason = h.enter("silverpine", token, id).wait_closed();
        assert!(reason.contains(expect), "{reason}");
    }
}

/// A second connection with the same character takes over; the first one is closed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_new_connection_replaces_the_old_one() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let first = h.enter("silverpine", &token, id);
    first.wait_player(id, |_| true);
    let second = h.enter("silverpine", &token, id);
    second.wait_player(id, |_| true);
    assert!(first.wait_closed().contains("another"));
    second.send(ClientMsg::Walk { dir: Some(Dir::Up) });
    second.wait_player(id, |p| p.y < town().spawn.1);
}

/// Banning an account ends its open connection within a few seconds.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_ban_ends_an_open_session() {
    let h = start("eu").await;
    let (account, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let conn = h.enter("silverpine", &token, id);
    conn.wait_player(id, |_| true);
    sqlx::query("UPDATE account_profile SET status = 'banned' WHERE account_id = $1")
        .bind(account)
        .execute(&h.global)
        .await
        .unwrap();
    assert!(conn.wait_closed().contains("banned"));
}

/// The position is kept when leaving, and by a freshly started server (it is in the database).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn position_survives_leaving_and_a_server_restart() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let conn = h.enter("silverpine", &token, id);
    conn.wait_player(id, |_| true);
    conn.send(ClientMsg::Walk {
        dir: Some(Dir::Left),
    });
    let walking = conn.wait_player(id, |p| p.x <= town().spawn.0 - 2);
    conn.send(ClientMsg::Walk { dir: None });
    let rest = conn
        .drain_players(Duration::from_millis(700))
        .into_iter()
        .rfind(|p| p.character_id == id);
    // No more updates means the player already stood still.
    let last = rest.unwrap_or(walking);
    let at = (last.x, last.y);
    drop(conn);

    let again = h.enter("silverpine", &token, id);
    let p = again.wait_player(id, |_| true);
    assert_eq!((p.x, p.y), at, "same server");
    drop(again);

    let db = h.realm_db("silverpine").await;
    let mut stored = (None, None);
    for _ in 0..20 {
        stored = sqlx::query_as::<_, (Option<i32>, Option<i32>)>(
            "SELECT pos_x, pos_y FROM character WHERE character_id = $1",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap();
        if stored == (Some(at.0), Some(at.1)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(stored, (Some(at.0), Some(at.1)), "saved on leaving");

    let fresh = start_with("eu", h.state.opts.clone()).await;
    let p = fresh
        .enter("silverpine", &token, id)
        .wait_player(id, |_| true);
    assert_eq!((p.x, p.y), at, "new server");
}

/// The welcome message says who you are, how fast the world ticks and which database answered.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn welcome_describes_the_session() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let conn = h.enter("silverpine", &token, id);
    let msg = conn.wait(|m| matches!(m, ServerMsg::Welcome { .. }));
    let ServerMsg::Welcome {
        character_id,
        tick_ms,
        source,
        ..
    } = msg
    else {
        unreachable!()
    };
    assert_eq!(
        (character_id, tick_ms, source.as_str()),
        (id, 200, "silverpine-primary")
    );
}

/// An admin sees every save go through: sent, committed on the primary and the synchronous
/// standby, then on the replica; or refused. The player only gets the result.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn admins_see_saves_go_through() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Admin).await;
    let id = h.character("ironhollow", &token).await;
    let admin = h.enter("ironhollow", &token, id);
    admin.wait_cluster(|_| true);

    let (_, token) = h.account(Role::Player).await;
    let t = h.character("ironhollow", &token).await;
    let player = h.start_training("ironhollow", &token, t, 5).await;
    let (first, state) = admin.wait_save(t, |_| true);
    assert_eq!(state, SaveState::Started);
    let (second, state) = admin.wait_save(t, |_| true);
    let SaveState::Committed { nodes, ms } = state else {
        panic!("{state:?}")
    };
    assert_eq!(nodes, ["ironhollow-primary", "ironhollow-standby"]);
    assert!(ms < 5000, "{ms} ms");
    let (third, state) = admin.wait_save(t, |_| true);
    let node = "ironhollow-replica".to_string();
    assert_eq!(state, SaveState::Replicated { node });
    assert_eq!((first, second), (second, third), "the same save");
    // Everything the player gets until the next session.
    let trained = player.wait(|m| {
        assert!(!matches!(m, ServerMsg::Save { .. }), "not for players");
        matches!(m, ServerMsg::Trained { .. })
    });
    let ServerMsg::Trained { source, .. } = trained else {
        unreachable!()
    };
    assert_eq!(source, nodes[0]);
    player.send(ClientMsg::Interact);

    // More gold than the player has: rolled back.
    player.send(ClientMsg::Trade {
        to: id,
        amount: 1_000_000,
    });
    let of_trade = |want: SaveState| {
        admin.wait(|m| {
            matches!(m, ServerMsg::Save { character_id, kind: SaveKind::Trade, state, .. }
                if *character_id == t && *state == want)
        })
    };
    of_trade(SaveState::Started);
    of_trade(SaveState::Failed);
    player.send(ClientMsg::Chat { body: "hi".into() });
    admin.wait(|m| {
        matches!(
            m,
            ServerMsg::Save {
                kind: SaveKind::Chat,
                state: SaveState::Committed { .. },
                ..
            }
        )
    });
}

/// Only an admin gets the state of the databases (Part 1 Table 1): three healthy nodes here. A
/// player and a moderator in the same town never get it, and an admin who loses the role stops
/// getting it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn only_admins_get_the_database_state() {
    let h = start("eu").await;
    let mut others = Vec::new();
    for role in [Role::Player, Role::Moderator] {
        let (_, token) = h.account(role).await;
        let id = h.character("ironhollow", &token).await;
        others.push(h.enter("ironhollow", &token, id));
    }
    let (account, token) = h.account(Role::Admin).await;
    let id = h.character("ironhollow", &token).await;
    let admin = h.enter("ironhollow", &token, id);

    let states = [
        ("ironhollow-primary", NodeHealth::Healthy),
        ("ironhollow-standby", NodeHealth::Healthy),
        ("ironhollow-replica", NodeHealth::Healthy),
    ];
    admin.wait_cluster(|c| {
        let seen: Vec<_> = c
            .nodes
            .iter()
            .map(|n| (&n.service[..], c.health(n)))
            .collect();
        seen == states
    });
    // It keeps coming, so the crystals follow what happens.
    for _ in 0..3 {
        admin.wait_cluster(|_| true);
    }

    sqlx::query("UPDATE account_profile SET role = 'player' WHERE account_id = $1")
        .bind(account)
        .execute(&h.global)
        .await
        .unwrap();
    // The role is checked again every 5 s; replication to the region takes a moment too.
    tokio::time::sleep(Duration::from_secs(7)).await;
    admin.skip();
    others.push(admin);
    let end = Instant::now() + Duration::from_secs(2);
    let mut updates = 0;
    while Instant::now() < end {
        for o in &others {
            match o.recv(Duration::from_millis(10)) {
                Some(m @ (ServerMsg::Cluster { .. } | ServerMsg::Save { .. })) => {
                    panic!("not for this player: {m:?}")
                }
                Some(_) => updates += 1,
                None => {}
            }
        }
    }
    println!("{updates} other messages");
    // The first two were connected all the time, so everything they ever got has been checked.
    others[2].send(ClientMsg::Walk { dir: Some(Dir::Up) });
    others[2].wait_player(id, |p| p.dir == Dir::Up);
}

/// An admin puts a wolf into Silverpine: everybody there sees it within a second and nobody can walk
/// through it; Ironhollow never hears of it. When it is deleted, the way is free again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn entities_stand_in_the_town() {
    let h = start("eu").await;
    let (_, admin) = h.account(Role::Admin).await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let other = h.character("ironhollow", &token).await;
    h.place("silverpine", id, (30, 22)).await;
    let player = h.enter("silverpine", &token, id);
    let elsewhere = h.enter("ironhollow", &token, other);
    player.wait_player(id, |p| (p.x, p.y) == (30, 22));
    elsewhere.wait_player(other, |_| true);

    let name = support::unique("Fang ", 20);
    let body = json!({"template_id": 1, "x": 31, "y": 22, "name": name});
    let (s, body) = h
        .post("/admin/realms/silverpine/entities", &admin, body)
        .await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let placed = Instant::now();
    let seen = player.wait_entities(|all| all.iter().any(|e| e.name == name));
    assert!(placed.elapsed() < Duration::from_secs(1), "{placed:?}");
    let wolf = seen.iter().find(|e| e.name == name).unwrap();
    assert_eq!((wolf.template_id, wolf.x, wolf.y), (1, 31, 22));

    player.send(ClientMsg::Walk {
        dir: Some(Dir::Right),
    });
    player.wait_player(id, |p| p.dir == Dir::Right);
    let steps = player.drain_players(Duration::from_millis(700));
    let mine = steps.iter().filter(|p| p.character_id == id);
    assert!(mine.clone().all(|p| p.x == 30), "{steps:?}");

    // Moves are seen as quickly. More than one, because the server also looks every 5 s by itself.
    let path = format!("/admin/realms/silverpine/entities/{}", wolf.entity_id);
    for y in [23, 22, 23, 22] {
        let change = json!({"place": [31, y]});
        let (s, body) = h
            .call(Method::PATCH, &path, Some(&admin), Some(change))
            .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        let moved = Instant::now();
        player.wait_entities(|all| all.iter().any(|e| e.name == name && e.y == y));
        assert!(moved.elapsed() < Duration::from_secs(1), "{moved:?}");
    }
    let (s, _) = h.call(Method::DELETE, &path, Some(&admin), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let deleted = Instant::now();
    player.wait_entities(|all| all.iter().all(|e| e.name != name));
    assert!(deleted.elapsed() < Duration::from_secs(1), "{deleted:?}");
    player.wait_player(id, |p| p.x > 30);

    while let Some(m) = elsewhere.recv(Duration::ZERO) {
        if let ServerMsg::Entities { entities } = m {
            assert!(entities.iter().all(|e| e.name != name), "not in this realm");
        }
    }
}

/// What an NPC says is for the player who talks to it: somebody right beside them gets nothing, and
/// it isn't stored as chat.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn npcs_talk_to_one_player() {
    let h = start("eu").await;
    let (_, admin) = h.account(Role::Admin).await;
    let (_, alice) = h.account(Role::Player).await;
    let (_, bob) = h.account(Role::Player).await;
    let a = h.character("silverpine", &alice).await;
    let b = h.character("silverpine", &bob).await;
    h.place("silverpine", a, (30, 21)).await;
    h.place("silverpine", b, (31, 20)).await;
    let body = json!({"template_id": 6, "x": 31, "y": 21, "name": "Elder Test"});
    let path = "/admin/realms/silverpine/entities";
    let (s, body) = h.post(path, &admin, body).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let npc = body["data"]["entity_id"].as_i64().unwrap();

    let alice_in = h.enter("silverpine", &alice, a);
    let bob_in = h.enter("silverpine", &bob, b);
    alice_in.wait_entities(|all| all.iter().any(|e| e.entity_id == npc));
    alice_in.wait_player(a, |_| true);
    bob_in.wait_player(a, |_| true);
    alice_in.send(ClientMsg::Walk {
        dir: Some(Dir::Right),
    });
    alice_in.wait_player(a, |p| p.dir == Dir::Right);
    alice_in.send(ClientMsg::Interact);
    let ServerMsg::NpcSays {
        entity_id,
        name,
        text,
    } = alice_in.wait(|m| matches!(m, ServerMsg::NpcSays { .. }))
    else {
        unreachable!()
    };
    assert_eq!((entity_id, name.as_str()), (npc, "Elder Test"));
    let hello = format!(
        "Hello, {}! I'm Elder Test. Welcome to Silverpine.",
        alice_in.names()[&a]
    );
    assert_eq!(text, hello);

    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        if let Some(m) = bob_in.recv(Duration::from_millis(50)) {
            let heard = matches!(m, ServerMsg::NpcSays { .. } | ServerMsg::Chat { .. });
            assert!(!heard, "{m:?}");
        }
    }
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_message WHERE body = $1")
        .bind(&hello)
        .fetch_one(&h.realm_db("silverpine").await)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    let (s, _) = h
        .call(Method::DELETE, &format!("{path}/{npc}"), Some(&admin), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

/// Two players at opposite ends of the town don't hear where the other one is, but they know who is
/// here, can chat and trade, and meet when one walks over. An admin sees both all the time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn far_players_are_out_of_sight() {
    let h = start("eu").await;
    // The path that crosses the whole town, where nobody stands in the way.
    let db = h.realm_db("ironhollow").await;
    let taken: Vec<i32> = sqlx::query_scalar("SELECT DISTINCT pos_y FROM world_entity")
        .fetch_all(&db)
        .await
        .unwrap();
    let y = (0..town().height)
        .filter(|y| !taken.contains(y))
        .find(|y| (3..37).all(|x| town().walkable(x, *y)))
        .unwrap();
    let mut entered = Vec::new();
    for (role, x) in [(Role::Player, 3), (Role::Player, 36), (Role::Admin, 3)] {
        let (_, token) = h.account(role).await;
        let id = h.character("ironhollow", &token).await;
        h.place("ironhollow", id, (x, y)).await;
        let player = h.enter("ironhollow", &token, id);
        player.wait_player(id, |p| p.x == x);
        entered.push((player, id));
    }
    let [(alice, a), (bob, b), (admin, _)] = &entered[..] else {
        unreachable!()
    };
    admin.wait_player(*b, |_| true);
    admin.wait_player(*a, |_| true);
    for (me, other) in [(alice, b), (bob, a)] {
        me.drain_players(Duration::from_millis(500));
        assert_eq!(me.seen(*other), None, "out of sight");
        assert!(me.names().contains_key(other), "but in the realm");
    }

    let hello = format!("hello from {a}");
    alice.say(&hello);
    assert_eq!(bob.wait_chat(&hello).character_id, *a);
    sqlx::query("UPDATE character SET gold = 50 WHERE character_id = $1")
        .bind(a)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(alice.trade(*b, 20), Ok(30));

    alice.send(ClientMsg::Walk {
        dir: Some(Dir::Right),
    });
    bob.wait_player(*a, |p| p.x >= 15);
    alice.wait_player(*b, |p| p.x == 36);
    alice.send(ClientMsg::Walk {
        dir: Some(Dir::Left),
    });
    let end = Instant::now() + Duration::from_secs(10);
    while bob.seen(*a).is_some() {
        assert!(Instant::now() < end, "still there: {:?}", bob.seen(*a));
        bob.drain_players(Duration::from_millis(100));
    }
    assert!(admin.wait_player(*a, |_| true).x < 25);
}

/// Whoever is sent away hears why, even while they are still sending: here somebody who sends far too
/// much at once. If the server just hung up, the client would only notice that sending fails, and
/// come back without having seen the reason.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn the_last_message_arrives_while_sending() {
    let h = start("eu").await;
    let (_, token) = h.account(Role::Player).await;
    let id = h.character("silverpine", &token).await;
    let player = h.enter("silverpine", &token, id);
    player.wait_player(id, |_| true);
    for _ in 0..20_000 {
        player.send(ClientMsg::Walk { dir: None });
    }
    assert!(player.wait_closed().contains("too many inputs"));
}
