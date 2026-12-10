//! Shared helpers for the game-server integration tests.
//!
//! A [`Harness`] runs one regional game server in-process on a free port against the running
//! database stack. Tests create their own accounts and characters, so they never change the
//! seeded demo data and can run in parallel.
#![allow(dead_code)]

use std::time::{SystemTime, UNIX_EPOCH};

use common::auth::{Claims, JwtKeys, Role};
use common::db::connect;
use common::topology::Topology;
use game_server::{AppState, Options, app};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use sqlx::PgPool;

/// A running game server plus database handles for assertions.
pub struct Harness {
    pub base: String,
    pub http: Client,
    pub topo: Topology,
    pub global: PgPool,
    pub jwt: JwtKeys,
    pub state: AppState,
}

/// Starts the game server of a region with background jobs disabled.
///
/// **Inputs:** `region` – `eu` or `na`. **Output:** a [`Harness`].
pub async fn start(region: &str) -> Harness {
    start_with(
        region,
        Options {
            background_jobs: false,
            ..Options::default()
        },
    )
    .await
}

/// Starts the game server of a region with explicit options.
///
/// **Inputs:** `region`; `opts` – server options. **Output:** a [`Harness`].
pub async fn start_with(region: &str, opts: Options) -> Harness {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 4).await.unwrap();
    let jwt = JwtKeys::from_env();
    let state = AppState::new(topo.clone(), region, jwt.clone(), opts).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = app(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    game_server::spawn_background_jobs(&state);
    Harness {
        base,
        http: Client::new(),
        topo,
        global,
        jwt,
        state,
    }
}

/// A name no other test run uses: `prefix` + hex time, at most `max` characters.
///
/// **Inputs:** `prefix`, `max`. **Output:** the name.
pub fn unique(prefix: &str, max: usize) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let s = format!("{prefix}{:x}", nanos % 0xffff_ffff_ffff);
    s.chars().take(max).collect()
}

impl Harness {
    /// Creates a fresh account directly on the global primary and returns `(account_id, token)`.
    ///
    /// **Inputs:** `role`. **Output:** the new account id and a valid JWT for it.
    pub async fn account(&self, role: Role) -> (i64, String) {
        let nick = unique("t", 16);
        let id: i64 = sqlx::query_scalar(
            // Both vertical fragments, like a real sign-up (the login row is never used).
            "WITH p AS (INSERT INTO account_profile (nickname, role) VALUES ($1, $2) RETURNING account_id)
             INSERT INTO account_login (account_id, email, password_hash)
             SELECT account_id, $1 || '@test.invalid', 'not-a-hash' FROM p RETURNING account_id",
        )
        .bind(&nick)
        .bind(role.as_str())
        .fetch_one(&self.global)
        .await
        .unwrap();
        (id, self.token(id, &nick, role))
    }

    /// Signs a token for an account id. **Inputs:** `id`, `nick`, `role`. **Output:** the JWT.
    pub fn token(&self, id: i64, nick: &str, role: Role) -> String {
        self.jwt.encode(&Claims::new(id, nick, role)).unwrap()
    }

    /// Logs in a seeded account by nickname (token only; the account is not modified).
    ///
    /// **Inputs:** `nick`. **Output:** `(account_id, token)`.
    pub async fn seeded(&self, nick: &str) -> (i64, String) {
        let (id, role): (i64, String) =
            sqlx::query_as("SELECT account_id, role FROM account_profile WHERE nickname = $1")
                .bind(nick)
                .fetch_one(&self.global)
                .await
                .unwrap();
        (id, self.token(id, nick, Role::parse(&role).unwrap()))
    }

    /// Sends a request with an optional token and JSON body.
    ///
    /// **Inputs:** `method`, `path`, `token`, `body`. **Output:** `(status, json body or Null)`.
    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r = req.send().await.unwrap();
        let status = r.status();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// GET shortcut. **Inputs:** `path`, `token`. **Output:** `(status, json)`.
    pub async fn get(&self, path: &str, token: &str) -> (StatusCode, Value) {
        self.call(reqwest::Method::GET, path, Some(token), None)
            .await
    }

    /// POST shortcut. **Inputs:** `path`, `token`, `body`. **Output:** `(status, json)`.
    pub async fn post(&self, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.call(reqwest::Method::POST, path, Some(token), Some(body))
            .await
    }

    /// Creates a character for a token on a realm and returns its id.
    ///
    /// **Inputs:** `realm`, `token`. **Output:** the new `character_id`.
    pub async fn character(&self, realm: &str, token: &str) -> i64 {
        let (s, body) = self
            .post(
                &format!("/realms/{realm}/characters"),
                token,
                serde_json::json!({"name": unique("C", 20)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
        body["data"]["character_id"].as_i64().unwrap()
    }

    /// Pool on a realm's current primary node (from the topology).
    ///
    /// **Inputs:** `realm`. **Output:** a small pool.
    pub async fn realm_db(&self, realm: &str) -> PgPool {
        connect(&self.topo.realm(realm).unwrap().1.primary, 2)
            .await
            .unwrap()
    }
}
