//! Integration tests for Task 13: the 2D world over a real WebSocket (SPEC Decision 10).
//! Run: `cargo test -p game-server --test tick_world -- --ignored` (needs the stack + seed).

mod support;

use std::time::Duration;

use common::api::NodeHealth;
use common::auth::Role;
use common::map::{Dir, town};
use common::world_msg::{ClientMsg, SaveKind, SaveState, ServerMsg};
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

    // Carol gets updates of her own world, and Alice and Bob are never in them. Character ids
    // are per realm database, so compare names.
    carol.send(ClientMsg::Walk { dir: Some(Dir::Up) });
    carol.wait_player(c, |p| p.y < spawn.1);
    let names: Vec<String> = carol
        .drain_players(Duration::from_millis(600))
        .into_iter()
        .map(|p| p.name)
        .collect();
    let (_, mine) = h
        .get("/realms/silverpine/characters", &h.last_token(a))
        .await;
    let alice_name = mine["data"][0]["name"].as_str().unwrap().to_string();
    assert!(!names.is_empty());
    assert!(!names.contains(&alice_name), "{names:?}");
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
    while admin.conn.try_recv().is_some() {}
    others.push(admin);
    let end = std::time::Instant::now() + Duration::from_secs(2);
    let mut updates = 0;
    while std::time::Instant::now() < end {
        for o in &others {
            match o.conn.recv(Duration::from_millis(10)) {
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
