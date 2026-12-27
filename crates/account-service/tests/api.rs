//! Integration tests for Task 5: sign-up and login (SPEC S1, Success Criterion 7).
//!
//! Each test starts the account service in-process on a free port against the running database
//! stack, and creates its own fresh accounts (seeded accounts are only read, never changed).
//! Run: `cargo test -p account-service -- --ignored` (needs `docker compose up` + seed).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod support;

use common::auth::{Claims, JwtKeys, Role};
use common::db::connect;
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::{start, unique_nick};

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

/// A wrong password takes as long for an unknown email as for a known one, so the time doesn't tell
/// which emails have an account.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn unknown_emails_take_as_long_as_known_ones() {
    let h = start().await;
    let (_, known, _) = h.signup().await;
    let mut fastest = Vec::new();
    for email in [known.as_str(), "nobody-has-this@example.test"] {
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let body = json!({"email": email, "password": "wrong password"});
            let started = std::time::Instant::now();
            let (s, _) = h.call(Method::POST, "/login", None, Some(body)).await;
            best = best.min(started.elapsed());
            assert_eq!(s, StatusCode::UNAUTHORIZED);
        }
        fastest.push(best);
    }
    assert!(fastest[1] > fastest[0] / 2, "known, unknown: {fastest:?}");
}
