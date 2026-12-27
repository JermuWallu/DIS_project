//! Integration test for Task 18: a crowd of players that connect like real clients.
//! Run: `cargo test -p tools --test crowd -- --ignored` (needs the stack + seed).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::api::{CharacterInfo, CreateCharacterRequest, Sourced};
use common::auth::{Claims, JwtKeys, Role};
use common::db::connect;
use common::topology::Topology;
use common::world_client::WorldConn;
use common::world_msg::{ClientMsg, ServerMsg, TICK_MS};
use tools::crowd::{Crowd, run};
use tools::traffic::watch;

/// Serves a router on a free local port. **Inputs:** `router`. **Output:** the port.
async fn serve(router: axum::Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

/// 30 players log in over the API and fill the town. When somebody writes "give me money", each of
/// them sends 10–100 gold at once. The gold adds up exactly, and the world keeps its pace.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_crowd_pays_whoever_asks() {
    const COUNT: usize = 30;
    let mut topo = Topology::load_default().unwrap();
    let jwt = JwtKeys::from_env();
    let opts = game_server::Options {
        background_jobs: false,
        ..Default::default()
    };
    let state = game_server::AppState::new(topo.clone(), "eu", jwt.clone(), opts).unwrap();
    let game_port = serve(game_server::app(state)).await;
    // The account service tells clients where the game server is: here, on our port.
    topo.regions[0].game_server_port = game_port;
    let global = connect(&topo.global.primary, 8).await.unwrap();
    let accounts = account_service::AppState::new(global.clone(), jwt.clone(), topo.clone());
    let account_port = serve(account_service::app(accounts)).await;

    // The player who asks.
    let nick = format!("beg{:x}", std::process::id());
    let account: i64 = sqlx::query_scalar(
        "WITH p AS (INSERT INTO account_profile (nickname) VALUES ($1) RETURNING account_id)
         INSERT INTO account_login (account_id, email, password_hash)
         SELECT account_id, $1 || '@test.invalid', 'not-a-hash' FROM p RETURNING account_id",
    )
    .bind(&nick)
    .fetch_one(&global)
    .await
    .unwrap();
    let db = connect(&topo.realm("silverpine").unwrap().1.primary, 2)
        .await
        .unwrap();
    let token = jwt
        .encode(&Claims::new(account, &nick, Role::Player))
        .unwrap();
    let game = format!("http://127.0.0.1:{game_port}");
    let created: Sourced<CharacterInfo> = reqwest::Client::new()
        .post(format!("{game}/realms/silverpine/characters"))
        .bearer_auth(&token)
        .json(&CreateCharacterRequest { name: nick })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let me = created.data.character_id;

    let stop = Arc::new(AtomicBool::new(false));
    let crowd = Crowd {
        account_url: format!("http://127.0.0.1:{account_port}"),
        realm: "silverpine".into(),
        count: COUNT,
        // Training pays gold, which would blur the sums.
        train: false,
        seed: tools::DEFAULT_SEED,
    };
    let flag = stop.clone();
    let running = std::thread::spawn(move || run(&crowd, &flag));

    let conn = WorldConn::open(&game, "silverpine", &token, me, || {});
    let mut here = HashSet::new();
    let end = Instant::now() + Duration::from_secs(40);
    while here.len() < COUNT + 1 {
        assert!(Instant::now() < end, "only {} players came", here.len());
        if let Some(ServerMsg::Players { players, .. }) = conn.recv(Duration::from_millis(200)) {
            here = players.iter().map(|p| p.character_id).collect();
        }
    }
    let ids: Vec<i64> = here.into_iter().collect();
    let total = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT sum(gold)::bigint FROM character WHERE character_id = ANY($1)",
        )
        .bind(&ids)
        .fetch_one(&db)
        .await
        .unwrap()
    };
    let before = total().await;

    conn.send(ClientMsg::Chat {
        body: "Hey, give me MONEY!".into(),
    });
    let (mut got, mut givers) = (0, HashSet::new());
    let mut ticks: Vec<(u64, Instant)> = Vec::new();
    let end = Instant::now() + Duration::from_secs(15);
    while givers.len() < COUNT {
        assert!(Instant::now() < end, "only {} players paid", givers.len());
        match conn.recv(Duration::from_millis(200)) {
            Some(ServerMsg::Traded {
                from, to, amount, ..
            }) => {
                assert_eq!(to, me);
                assert!((10..=100).contains(&amount), "{amount}");
                assert!(givers.insert(from), "{from} paid twice");
                got += amount;
            }
            Some(ServerMsg::Players { tick, .. }) => ticks.push((tick, Instant::now())),
            _ => {}
        }
    }
    let mine: i64 = sqlx::query_scalar("SELECT gold FROM character WHERE character_id = $1")
        .bind(me)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(mine, got, "every payment arrived exactly once");
    assert_eq!(total().await, before, "no gold was made or lost");

    // The rush doesn't slow the world down.
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        if let Some(ServerMsg::Players { tick, .. }) = conn.recv(Duration::from_millis(200)) {
            ticks.push((tick, Instant::now()));
        }
    }
    let ((t0, at0), (t1, at1)) = (ticks[0], ticks[ticks.len() - 1]);
    let pace = (at1 - at0).as_millis() as f64 / (t1 - t0) as f64;
    println!("{COUNT} players: {pace:.0} ms per tick, {got} gold received");
    assert!(pace < TICK_MS as f64 * 1.1, "{pace:.0} ms per tick");

    // One more client, which only counts what it is sent.
    let url = format!("http://127.0.0.1:{account_port}");
    let report = tokio::task::spawn_blocking(move || {
        watch(&url, "silverpine", "aria@woah.test", Duration::from_secs(3))
    });
    let report = report.await.unwrap().unwrap();
    assert_eq!(report.players, COUNT + 2);
    let lists = report.kinds["players"];
    assert!(
        lists.messages <= 3 * 1000 / TICK_MS as usize + 1,
        "{report}"
    );
    // Some walk and some stand, so a part of what is sent is already known.
    assert!((1..report.entries).contains(&report.changed), "{report}");
    assert!((1..lists.bytes).contains(&report.changed_bytes), "{report}");

    stop.store(true, Ordering::Relaxed);
    assert_eq!(running.join().unwrap().unwrap(), COUNT);
}
