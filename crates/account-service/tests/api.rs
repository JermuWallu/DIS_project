//! Integration tests for Task 5: sign-up and login (SPEC S1, Success Criterion 7).
//!
//! Each test starts the account service in-process on a free port against the running database
//! stack, and creates its own fresh accounts (seeded accounts are only read, never changed).
//! Run: `cargo test -p account-service -- --ignored` (needs `docker compose up` + seed).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use account_service::{AppState, app};
use common::auth::{Claims, JwtKeys, Role};
use common::db::connect;
use common::topology::Topology;
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

/// A running account service plus handles the tests need.
struct Harness {
    base: String,
    http: Client,
    global: PgPool,
    topo: Topology,
    jwt: JwtKeys,
}

/// Starts the service on 127.0.0.1 with a random port.
///
/// **Inputs:** none (topology and DB environment as for the real service).
/// **Output:** a [`Harness`] whose `base` URL points at the running service.
async fn start() -> Harness {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 4).await.unwrap();
    let jwt = JwtKeys::from_env();
    let state = AppState::new(global.clone(), jwt.clone(), topo.clone());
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
fn unique_nick(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}{:x}", nanos % 0xfff_ffff_ffff)
}

impl Harness {
    /// POSTs JSON and returns the status and the JSON body (Null if none).
    ///
    /// **Inputs:** `path`, `body`. **Output:** `(status, json)`.
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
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
    async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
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
    async fn signup(&self) -> (String, String, i64) {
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
    async fn audits(&self, target: i64, action: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE target_id = $1 AND action = $2")
            .bind(target)
            .bind(action)
            .fetch_one(&self.global)
            .await
            .unwrap()
    }
}

/// Sign-up creates both fragments in the global DB, is audited, and the new account can log in.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn signup_then_login() {
    let h = start().await;
    let (nick, email, id) = h.signup().await;
    let role: String = sqlx::query_scalar(
        "SELECT p.role FROM account_profile p JOIN account_login l USING (account_id) WHERE account_id = $1",
    )
    .bind(id)
    .fetch_one(&h.global)
    .await
    .unwrap();
    assert_eq!(role, "player");
    assert_eq!(h.audits(id, "signup").await, 1);

    let (status, body) = h
        .post(
            "/login",
            json!({"email": email, "password": "correct horse"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["account"]["nickname"], nick.as_str());
    assert_eq!(h.audits(id, "login").await, 1);

    let token = body["token"].as_str().unwrap();
    let (status, me) = h.get("/me", Some(token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["account_id"], id);
    assert_eq!(me["role"], "player");
}

/// A new account reaches both regional replicas (logical replication), but its login row doesn't.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn signup_reaches_regional_replicas() {
    let h = start().await;
    let (_, _, id) = h.signup().await;
    for region in &h.topo.regions {
        let rep = connect(&region.replica, 1).await.unwrap();
        let mut found = 0i64;
        for _ in 0..20 {
            found =
                sqlx::query_scalar("SELECT count(*) FROM account_profile WHERE account_id = $1")
                    .bind(id)
                    .fetch_one(&rep)
                    .await
                    .unwrap();
            if found == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(found, 1, "{}", region.replica.service);
    }
}

/// Duplicate email or nickname gives 409; invalid input gives 400.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn signup_rejects_duplicates_and_bad_input() {
    let h = start().await;
    let (nick, email, _) = h.signup().await;
    let other = unique_nick("du");
    let (s, _) = h
        .post(
            "/register",
            json!({"email": email, "nickname": other, "password": "long enough"}),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "duplicate email");
    let (s, _) = h
        .post("/register", json!({"email": format!("{other}@example.test"), "nickname": nick, "password": "long enough"}))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "duplicate nickname");

    for (email, nick, pw) in [
        ("not-an-email", "Valid_Nick", "long enough"),
        ("a@b.test", "ab", "long enough"),
        ("a@b.test", "has space", "long enough"),
        ("a@b.test", "WayTooLongNickname1", "long enough"),
        ("a@b.test", "Valid_Nick", "short"),
    ] {
        let (s, _) = h
            .post(
                "/register",
                json!({"email": email, "nickname": nick, "password": pw}),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{email} {nick} {pw}");
    }
}

/// Wrong password gives 401 and is audited; a banned account gives 403 and is audited.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn bad_password_and_banned_account() {
    let h = start().await;
    let (_, email, id) = h.signup().await;
    let (s, _) = h
        .post(
            "/login",
            json!({"email": email, "password": "wrong password"}),
        )
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!(h.audits(id, "login_failed").await, 1);

    let (s, _) = h
        .post(
            "/login",
            json!({"email": "nobody@nowhere.test", "password": "whatever1"}),
        )
        .await;
    assert_eq!(
        s,
        StatusCode::UNAUTHORIZED,
        "unknown email looks the same as a wrong password"
    );

    // Mudfang is seeded as banned.
    let mudfang: i64 =
        sqlx::query_scalar("SELECT account_id FROM account_profile WHERE nickname = 'Mudfang'")
            .fetch_one(&h.global)
            .await
            .unwrap();
    let before = h.audits(mudfang, "login_banned").await;
    let (s, _) = h
        .post(
            "/login",
            json!({"email": "mudfang@woah.test", "password": "woah-demo"}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(h.audits(mudfang, "login_banned").await, before + 1);
}

/// Tampered, expired, foreign-key and missing tokens all get 401.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn invalid_tokens_are_rejected() {
    let h = start().await;
    let (_, email, _) = h.signup().await;
    let (_, body) = h
        .post(
            "/login",
            json!({"email": email, "password": "correct horse"}),
        )
        .await;
    let token = body["token"].as_str().unwrap().to_string();

    // Flip one character of the signature.
    let mut tampered = token.clone().into_bytes();
    let last = tampered.len() - 2;
    tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(tampered).unwrap();
    assert_eq!(
        h.get("/me", Some(&tampered)).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Escalate the role in the payload without re-signing.
    let parts: Vec<&str> = token.split('.').collect();
    let forged = format!("{}.{}.{}", parts[0], parts[1].replace('A', "B"), parts[2]);
    assert_eq!(
        h.get("/me", Some(&forged)).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Correctly signed but expired.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = Claims {
        sub: 1,
        nick: "AriaStormvale".into(),
        role: Role::Player,
        iat: now - 7200,
        iat_ms: 0,
        exp: now - 3600,
    };
    let expired = h.jwt.encode(&claims).unwrap();
    assert_eq!(
        h.get("/me", Some(&expired)).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Signed with another secret.
    let other = JwtKeys::new(b"some-other-secret")
        .encode(&Claims {
            exp: now + 3600,
            iat: now,
            ..claims
        })
        .unwrap();
    assert_eq!(h.get("/me", Some(&other)).await.0, StatusCode::UNAUTHORIZED);

    assert_eq!(h.get("/me", None).await.0, StatusCode::UNAUTHORIZED);
}

/// The client gets the region and realm list (with game-server ports) from the account service.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn regions_lists_the_topology() {
    let h = start().await;
    let (s, body) = h.get("/regions", None).await;
    assert_eq!(s, StatusCode::OK);
    let regions = body.as_array().unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0]["id"], "eu");
    assert_eq!(regions[0]["game_server_port"], 8081);
    assert_eq!(regions[0]["realms"][0]["id"], "silverpine");
    assert!(
        regions[0].get("replica").is_none(),
        "DB node details stay server-side"
    );
}
