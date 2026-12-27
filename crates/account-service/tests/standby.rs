//! What the account service does while a synchronous standby is away, when every commit on its
//! primary waits. Disruptive: stops two standbys for a moment, so run it alone:
//! `cargo test -p account-service --test standby -- --ignored`.

mod support;

use std::process::Command;
use std::time::{Duration, Instant};

use common::auth::Role;
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::start;

/// A stopped container that is started again when the test ends, also when it fails.
struct Stopped(&'static str);

impl Stopped {
    /// Stops a database. **Inputs:** `service` – its compose name. **Output:** the guard.
    fn new(service: &'static str) -> Stopped {
        compose(&["stop", service]);
        Stopped(service)
    }
}

impl Drop for Stopped {
    /// Starts the database again and waits until it is healthy. **Inputs:** `self`. **Output:** none.
    fn drop(&mut self) {
        compose(&["up", "-d", "--wait", self.0]);
    }
}

/// Runs `docker compose`. **Inputs:** `args`. **Output:** none; panics if it fails.
fn compose(args: &[&str]) {
    let done = Command::new("docker")
        .arg("compose")
        .args(args)
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .status()
        .unwrap();
    assert!(done.success(), "docker compose {args:?}");
}

/// Without a realm's standby a deletion could not finish, so it is refused at once and changes
/// nothing. Without the global standby people can still log in.
#[tokio::test]
#[ignore = "disruptive: stops two standbys"]
async fn a_missing_standby_blocks_deletion_but_not_login() {
    let h = start().await;
    let (_, _, admin) = h.account(Role::Admin).await;
    let (_, email, target) = h.signup().await;
    let character = h.realm_character("ironhollow", target).await;
    let path = format!("/admin/accounts/{target}");
    {
        let _away = Stopped::new("ironhollow-standby");
        let asked = Instant::now();
        let call = h.call(Method::DELETE, &path, Some(&admin), None);
        let (s, body) = tokio::time::timeout(Duration::from_secs(20), call)
            .await
            .expect("an answer");
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(asked.elapsed() < Duration::from_secs(8), "{asked:?}");
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("ironhollow-standby"), "{error}");
        assert!(error.contains("nothing was changed"), "{error}");
        let pending = "SELECT count(*) FROM pg_prepared_xacts";
        for db in [h.global.clone(), h.realm_db("ironhollow").await] {
            let n: i64 = sqlx::query_scalar(pending).fetch_one(&db).await.unwrap();
            assert_eq!(n, 0, "nothing was prepared");
        }
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM character WHERE character_id = $1")
        .bind(character)
        .fetch_one(&h.realm_db("ironhollow").await)
        .await
        .unwrap();
    assert_eq!(left, 1);

    {
        let _away = Stopped::new("global-standby");
        for (password, expected) in [
            ("correct horse", StatusCode::OK),
            ("wrong", StatusCode::UNAUTHORIZED),
        ] {
            let login = json!({"email": email, "password": password});
            let call = h.call(Method::POST, "/login", None, Some(login));
            let (s, _) = tokio::time::timeout(Duration::from_secs(5), call)
                .await
                .expect("logging in doesn't wait for the standby");
            assert_eq!(s, expected);
        }
        // Both attempts are in the audit log all the same.
        let audited: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE target_id = $1 AND action LIKE 'login%'",
        )
        .bind(target)
        .fetch_one(&h.global)
        .await
        .unwrap();
        assert_eq!(audited, 2);
    }

    // With both back the same deletion goes through.
    let mut done = StatusCode::SERVICE_UNAVAILABLE;
    for _ in 0..20 {
        done = h.call(Method::DELETE, &path, Some(&admin), None).await.0;
        if done == StatusCode::OK {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(done, StatusCode::OK);
}
