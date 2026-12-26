//! Shared helpers for the account-service integration tests.
//!
//! A [`Harness`] runs the account service in-process on a free port against the running
//! database stack. Tests create their own accounts, so seeded accounts are only read.
#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use account_service::{AppState, app};
use common::auth::{Claims, JwtKeys, Role};
use common::db::connect;
use common::topology::Topology;
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

/// A running account service plus handles the tests need.
pub struct Harness {
    pub base: String,
    pub http: Client,
    pub global: PgPool,
    pub topo: Topology,
    pub jwt: JwtKeys,
}

/// Starts the service on 127.0.0.1 with a random port.
///
/// **Inputs:** none (topology and DB environment as for the real service).
/// **Output:** a [`Harness`] whose `base` URL points at the running service.
pub async fn start() -> Harness {
    start_with(false).await
}

/// Starts the service; `test_hooks` enables failure injection (e.g. `?fail_prepare=`).
///
/// **Inputs:** `test_hooks`. **Output:** a [`Harness`].
pub async fn start_with(test_hooks: bool) -> Harness {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 4).await.unwrap();
    let jwt = JwtKeys::from_env();
    let mut state = AppState::new(global.clone(), jwt.clone(), topo.clone());
    state.test_hooks = test_hooks;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    Harness {
        base,
        http: Client::new(),
        global,
        topo,
        jwt,
    }
}

/// Makes a nickname that no other test run uses (letters and digits, ≤ 16 characters).
///
/// **Inputs:** `prefix` – 1–3 letters. **Output:** e.g. `su1a2b3c4d5e6`.
pub fn unique_nick(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // Tests run in parallel and can read the same clock value, so add a counter.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) % 0x100;
    format!("{prefix}{n:02x}{:x}", nanos / 1000 % 0xff_ffff_ffff)
}

impl Harness {
    /// POSTs JSON and returns the status and the JSON body (Null if none).
    ///
    /// **Inputs:** `path`, `body`. **Output:** `(status, json)`.
    pub async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// GETs a path with an optional bearer token.
    ///
    /// **Inputs:** `path`, `token`. **Output:** `(status, json)`.
    pub async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        let r = req.send().await.unwrap();
        let status = r.status();
        (status, r.json().await.unwrap_or(Value::Null))
    }

    /// Signs up a fresh account and returns `(nickname, email, account_id)`.
    ///
    /// **Inputs:** none. **Output:** the new account's identifiers.
    pub async fn signup(&self) -> (String, String, i64) {
        let nick = unique_nick("su");
        let email = format!("{nick}@example.test");
        let (status, body) = self
            .post(
                "/register",
                json!({"email": email, "nickname": nick, "password": "correct horse"}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        (nick, email, body["account_id"].as_i64().unwrap())
    }

    /// Counts audit rows for a target account and action.
    ///
    /// **Inputs:** `target` – account id; `action` – audit action name. **Output:** the count.
    pub async fn audits(&self, target: i64, action: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE target_id = $1 AND action = $2")
            .bind(target)
            .bind(action)
            .fetch_one(&self.global)
            .await
            .unwrap()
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

    /// Signs up a fresh account, gives it `role` directly in the DB, and returns
    /// `(account_id, nickname, token)`. Used to get staff accounts without touching seeded ones.
    ///
    /// **Inputs:** `role`. **Output:** the account id, nickname and a valid JWT.
    pub async fn account(&self, role: Role) -> (i64, String, String) {
        let (nick, _, id) = self.signup().await;
        sqlx::query("UPDATE account_profile SET role = $2 WHERE account_id = $1")
            .bind(id)
            .bind(role.as_str())
            .execute(&self.global)
            .await
            .unwrap();
        let token = self.jwt.encode(&Claims::new(id, &nick, role)).unwrap();
        (id, nick, token)
    }

    /// A pool on a realm's primary.
    ///
    /// **Inputs:** `realm` id. **Output:** the pool.
    pub async fn realm_db(&self, realm: &str) -> PgPool {
        connect(&self.topo.realm(realm).unwrap().1.primary, 2)
            .await
            .unwrap()
    }

    /// Gives an account a character on a realm, written straight to the realm primary (the
    /// account service has no character endpoint). Includes skills and a chat message so the
    /// derived fragments are covered too.
    ///
    /// **Inputs:** `realm`, `account`. **Output:** the character id.
    pub async fn realm_character(&self, realm: &str, account: i64) -> i64 {
        let db = self.realm_db(realm).await;
        let name = unique_nick("C").chars().take(20).collect::<String>();
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO character (account_id, name) VALUES ($1, $2) RETURNING character_id",
        )
        .bind(account)
        .bind(&name)
        .fetch_one(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO character_skill (character_id, skill_id) SELECT $1, skill_id FROM skill",
        )
        .bind(id)
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO chat_message (character_id, account_id, body) VALUES ($1, $2, 'hello')",
        )
        .bind(id)
        .bind(account)
        .execute(&db)
        .await
        .unwrap();
        id
    }
}
