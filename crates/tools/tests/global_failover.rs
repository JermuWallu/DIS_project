//! Integration test for Tasks 52 and 53: the global standby takes over, both regions follow it, and
//! the cluster is rebuilt (SPEC Decision 15).
//!
//! Disruptive: kills `global-primary` and rebuilds the global cluster, twice. Run alone:
//! `cargo test -p tools --test global_failover -- --ignored`.

use std::process::Command;
use std::time::{Duration, Instant};

use common::api::{CharacterInfo, LoginResponse, Sourced};
use common::auth::{Claims, JwtKeys, Role};
use common::backup::Vault;
use common::cluster::Watch;
use common::db::connect;
use common::map::town;
use common::topology::{Node, Topology};
use common::world_client::WorldConn;
use common::world_msg::{ClientMsg, ServerMsg};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Runs a program in the repository. **Inputs:** `program`, `args`. **Output:** none; panics with
/// its output if it fails.
fn run(program: &str, args: &[&str]) {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let out = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{program} {args:?}: {text}");
}

/// Serves a router on a free port. **Inputs:** `router`. **Output:** its URL.
async fn serve(router: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// Waits until something is true. **Inputs:** `what` – for the message; `within`; `check`.
/// **Output:** how long it took. Panics when the time is over.
async fn until(what: &str, within: Duration, mut check: impl AsyncFnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !check().await {
        assert!(start.elapsed() < within, "{what}: not within {within:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    start.elapsed()
}

/// The account service of this test, with what is needed to talk to it.
struct Accounts {
    http: Client,
    url: String,
}

impl Accounts {
    /// Sends a request. **Inputs:** `method`, `path`, `token`, `body`. **Output:** status and body.
    async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.url));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let answer = req.json(&body).send().await.unwrap();
        (answer.status(), answer.json().await.unwrap_or(Value::Null))
    }

    /// Signs somebody up. **Inputs:** `nick`. **Output:** the account id if it worked.
    async fn sign_up(&self, nick: &str) -> Option<i64> {
        let body = json!({"email": format!("{nick}@example.test"), "nickname": nick,
                          "password": "correct horse"});
        let (status, body) = self.call(Method::POST, "/register", None, body).await;
        (status == StatusCode::CREATED).then(|| body["account_id"].as_i64().unwrap())
    }

    /// Logs somebody in. **Inputs:** `nick`. **Output:** the token if it worked.
    async fn log_in(&self, nick: &str) -> Option<String> {
        let body = json!({"email": format!("{nick}@example.test"), "password": "correct horse"});
        let (status, body) = self.call(Method::POST, "/login", None, body).await;
        let session = || serde_json::from_value::<LoginResponse>(body).unwrap();
        (status == StatusCode::OK).then(|| session().token)
    }
}

/// Whether a regional copy knows an account. **Inputs:** `copy`, `id`. **Output:** `true` if so.
async fn knows(copy: &PgPool, id: i64) -> bool {
    let sql = "SELECT EXISTS (SELECT FROM account_profile WHERE account_id = $1)";
    let found = sqlx::query_scalar(sql).bind(id).fetch_one(copy).await;
    found.unwrap_or(false)
}

/// Accounts and friendships, which the regions have a copy of. The leaderboard isn't counted: the game
/// servers add to it every minute, also during this test.
///
/// **Inputs:** `db`. **Output:** the counts.
async fn sizes(db: &PgPool) -> Vec<i64> {
    let sql = "SELECT count(*) FROM account_profile UNION ALL SELECT count(*) FROM friendship";
    sqlx::query_scalar(sql)
        .fetch_all(db)
        .await
        .unwrap_or_default()
}

/// The global primary is killed twice, and rebuilt each time.
///
/// Each time: somebody plays on without noticing. Signing up and logging in work again within
/// seconds. What was committed right before the crash, and what comes after it, reaches both regions.
/// Accounts can be deleted. A service that starts now finds the promoted standby, also when the old
/// primary is running again. After the rebuild everybody is back on the primary, and nothing is lost.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "disruptive: kills and rebuilds the global cluster"]
async fn the_global_standby_takes_over() {
    let topo = Topology::load_default().unwrap();
    let jwt = JwtKeys::from_env();
    let state = account_service::AppState::new(jwt.clone(), topo.clone()).unwrap();
    let global = state.global.clone();
    tokio::spawn(account_service::watch(
        global.clone(),
        Duration::from_secs(1),
    ));
    let accounts = Accounts {
        http: Client::new(),
        url: serve(account_service::app(state)).await,
    };
    let mut games = Vec::new();
    for region in ["eu", "na"] {
        let dir = std::env::temp_dir().join(format!("woah-global-{}-{region}", std::process::id()));
        let opts = game_server::Options {
            background_jobs: true,
            health_interval: Duration::from_secs(1),
            vault: Vault::new(dir, "test", 3),
            ..Default::default()
        };
        let st = game_server::AppState::new(topo.clone(), region, jwt.clone(), opts).unwrap();
        let url = serve(game_server::app(st.clone())).await;
        game_server::spawn_background_jobs(&st);
        games.push((st, url));
    }
    let copy = async |node: &Node| connect(node, 2).await.unwrap();
    let copies = [
        copy(&topo.regions[0].replica).await,
        copy(&topo.regions[1].replica).await,
    ];
    let admin: i64 =
        sqlx::query_scalar("SELECT account_id FROM account_profile WHERE nickname = 'AdminRowan'")
            .fetch_one(&copies[0])
            .await
            .unwrap();
    let admin = jwt
        .encode(&Claims::new(admin, "AdminRowan", Role::Admin))
        .unwrap();
    let run_id = format!("{:x}", std::process::id());

    // Somebody who trains in Silverpine all along.
    let trainee = format!("gt{run_id}");
    accounts.sign_up(&trainee).await.unwrap();
    let token = accounts.log_in(&trainee).await.unwrap();
    let (eu, eu_url) = &games[0];
    let made: Sourced<CharacterInfo> = accounts
        .http
        .post(format!("{eu_url}/realms/silverpine/characters"))
        .bearer_auth(&token)
        .json(&json!({"name": format!("T{run_id}")}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let at = town().training_tile(5).unwrap();
    sqlx::query("UPDATE character SET pos_x = $2, pos_y = $3 WHERE character_id = $1")
        .bind(made.data.character_id)
        .bind(at.0)
        .bind(at.1)
        .execute(&eu.realm("silverpine").unwrap().primary().pool)
        .await
        .unwrap();
    let id = made.data.character_id;
    let player = WorldConn::open(eu_url, "silverpine", &token, id, || {});
    while !matches!(
        player.recv(Duration::from_secs(5)),
        Some(ServerMsg::Entities { .. })
    ) {}
    player.send(ClientMsg::Interact);

    for round in 1..=2 {
        until("healthy", Duration::from_secs(60), async || {
            let slots: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_replication_slots
                  WHERE synced AND NOT temporary AND invalidation_reason IS NULL",
            )
            .fetch_one(&global.standby)
            .await
            .unwrap_or(0);
            slots == 2 && !global.is_failed_over()
        })
        .await;
        while player.try_recv().is_some() {}
        let (before, after) = (format!("gb{round}{run_id}"), format!("ga{round}{run_id}"));
        let last = accounts.sign_up(&before).await.unwrap();
        run("scripts/fail_global.sh", &[]);
        let killed = Instant::now();
        let took = until("log in", Duration::from_secs(20), async || {
            accounts.log_in(&before).await.is_some()
        })
        .await;
        println!("round {round}: logging in works again after {took:.1?}");
        assert_eq!(global.primary().name, "global-standby");
        let new = accounts.sign_up(&after).await.expect("signing up works");
        for (copy, region) in copies.iter().zip(["eu", "na"]) {
            until(region, Duration::from_secs(20), async || {
                knows(copy, last).await && knows(copy, new).await
            })
            .await;
        }
        println!(
            "round {round}: both regions follow after {:.1?}",
            killed.elapsed()
        );
        // They went on where they were. A copy that is made again would have a new slot.
        let kept: Vec<bool> = sqlx::query_scalar(
            "SELECT synced FROM pg_replication_slots WHERE slot_type = 'logical' AND active",
        )
        .fetch_all(&global.primary().pool)
        .await
        .unwrap();
        assert_eq!(kept, [true, true]);

        // The player has heard of nothing but their own progress.
        let mut trained = 0;
        while let Some(msg) = player.try_recv() {
            assert!(
                !matches!(msg, ServerMsg::Closed { .. } | ServerMsg::Welcome { .. }),
                "{msg:?}"
            );
            trained += i32::from(matches!(msg, ServerMsg::Trained { .. }));
        }
        let expected = killed.elapsed().as_secs() as i32 / 2 - 2;
        assert!(
            trained >= expected,
            "{trained} sessions, expected {expected}"
        );

        let path = format!("/admin/accounts/{new}");
        let (status, body) = accounts
            .call(Method::DELETE, &path, Some(&admin), Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["participants"][0], "global-standby");
        until(
            "deleted in both regions",
            Duration::from_secs(10),
            async || !knows(&copies[0], new).await && !knows(&copies[1], new).await,
        )
        .await;
        let status: Value = accounts
            .http
            .get(format!("{eu_url}/admin/cluster"))
            .bearer_auth(&admin)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status[0]["status"], "failover", "{status}");
        assert_eq!(status[0]["nodes"][1]["role"], "primary", "{status}");
        assert_eq!(status[0]["nodes"][3]["sync_state"], "async", "{status}");

        if round == 2 {
            // The old primary is back, writable, and knows nothing of what has happened since.
            run("docker", &["compose", "start", "global-primary"]);
            tokio::time::sleep(Duration::from_secs(4)).await;
            for (st, _) in &games {
                assert_eq!(st.global.primary().name, "global-standby");
            }
        }
        assert_eq!(global.primary().name, "global-standby");
        let fresh = account_service::AppState::new(jwt.clone(), topo.clone()).unwrap();
        fresh.global.check(Watch::Promote).await;
        assert_eq!(fresh.global.primary().name, "global-standby");

        let all = sizes(&global.primary().pool).await;
        run("scripts/reset_global.sh", &[]);
        let everybody = [&global, &games[0].0.global, &games[1].0.global];
        until("back on the primary", Duration::from_secs(30), async || {
            everybody
                .iter()
                .all(|c| c.primary().name == "global-primary")
        })
        .await;
        assert_eq!(sizes(&global.primary().pool).await, all, "round {round}");
        for (copy, region) in copies.iter().zip(["eu", "na"]) {
            until(region, Duration::from_secs(30), async || {
                sizes(copy).await == sizes(&global.primary().pool).await
            })
            .await;
        }
        accounts.log_in(&before).await.expect("nothing is lost");
        let newest = accounts
            .sign_up(&format!("gc{round}{run_id}"))
            .await
            .unwrap();
        for copy in &copies {
            until("goes on", Duration::from_secs(10), async || {
                knows(copy, newest).await
            })
            .await;
        }
    }
}
