//! Integration tests for Task 8: moderator lookup and warn/mute/kick (SPEC S3, Assumption 4,
//! Success Criterion 8). Run: `cargo test -p account-service --test moderation -- --ignored`.

mod support;

use std::time::Duration;

use common::auth::Role;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::{Harness, start};

/// Runs a moderator action and returns `(status, body)`.
///
/// **Inputs:** `h`, `token` – actor; `target` – account id; `action` – warn/mute/unmute/kick.
/// **Output:** `(status, json)`.
async fn act(h: &Harness, token: &str, target: i64, action: &str) -> (StatusCode, Value) {
    h.call(
        Method::POST,
        &format!("/mod/accounts/{target}/{action}"),
        Some(token),
        Some(json!({"reason": "test"})),
    )
    .await
}

/// Moderators find accounts by nickname and only ever see masked emails; players get 403.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn lookup_masks_email_and_needs_moderator() {
    let h = start().await;
    let (_, _, mod_token) = h.account(Role::Moderator).await;
    let (_, _, player_token) = h.account(Role::Player).await;

    let (s, body) = h
        .call(
            Method::GET,
            "/mod/accounts?nick=AriaStorm",
            Some(&mod_token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let aria = &body["data"][0];
    assert_eq!(aria["nickname"], "AriaStormvale");
    assert_eq!(body["source"], "global-primary");
    let email = aria["email_masked"].as_str().unwrap();
    assert!(
        email.ends_with("@woah.test") && !email.starts_with("aria@"),
        "{email}"
    );
    assert!(aria["friends"].as_i64().unwrap() >= 3);
    assert!(!body.to_string().contains("password"));

    let (s, _) = h
        .call(
            Method::GET,
            "/mod/accounts?nick=Aria",
            Some(&player_token),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = h
        .call(Method::GET, "/mod/accounts?nick=Aria", None, None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

/// Staff can open an account by its id, e.g. after finding one of its characters: the same card as
/// in the nickname lookup, with the same rights.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn accounts_open_by_id() {
    let h = start().await;
    let (_, _, mod_token) = h.account(Role::Moderator).await;
    let (_, _, player_token) = h.account(Role::Player).await;
    let get = async |path: String, token| h.call(Method::GET, &path, token, None).await;

    let (_, found) = get("/mod/accounts?nick=AriaStormvale".into(), Some(&mod_token)).await;
    let aria = &found["data"][0];
    let path = format!("/mod/accounts/{}", aria["account_id"]);
    let (s, body) = get(path.clone(), Some(&mod_token)).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(&body["data"], aria);
    assert_eq!(body["source"], "global-primary");

    let (s, _) = get(path.clone(), Some(&player_token)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = get(path, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = get("/mod/accounts/9000000000".into(), Some(&mod_token)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// Warn counts and audits; mute sets the status, reaches the regional replicas, and unmute
/// clears it.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn warn_and_mute_are_audited_and_replicated() {
    let h = start().await;
    let (mod_id, _, mod_token) = h.account(Role::Moderator).await;
    let (target, _, _) = h.account(Role::Player).await;

    let (s, body) = act(&h, &mod_token, target, "warn").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["warning_count"], 1);
    let (s, body) = act(&h, &mod_token, target, "mute").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["status"], "muted");

    let actors: Vec<(String, i64)> =
        sqlx::query_as("SELECT action, actor_id FROM audit_log WHERE target_id = $1 AND action IN ('warn', 'mute') ORDER BY audit_id")
            .bind(target)
            .fetch_all(&h.global)
            .await
            .unwrap();
    assert_eq!(
        actors,
        vec![("warn".into(), mod_id), ("mute".into(), mod_id)]
    );

    for region in &h.topo.regions {
        let rep = common::db::connect(&region.replica, 1).await.unwrap();
        let mut status = String::new();
        for _ in 0..40 {
            status = sqlx::query_scalar("SELECT status FROM account_profile WHERE account_id = $1")
                .bind(target)
                .fetch_optional(&rep)
                .await
                .unwrap()
                .unwrap_or_default();
            if status == "muted" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert_eq!(status, "muted", "{}", region.replica.service);
    }

    let (s, body) = act(&h, &mod_token, target, "unmute").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(body["data"]["status"], "active");
}

/// The strictly-higher rule: moderators act on players only; admins on players and moderators;
/// nobody on an admin or on themselves.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn staff_can_only_act_on_lower_roles() {
    let h = start().await;
    let (player, _, player_token) = h.account(Role::Player).await;
    let (other_player, _, _) = h.account(Role::Player).await;
    let (moderator, _, mod_token) = h.account(Role::Moderator).await;
    let (other_mod, _, _) = h.account(Role::Moderator).await;
    let (admin, _, admin_token) = h.account(Role::Admin).await;
    let (other_admin, _, _) = h.account(Role::Admin).await;

    for (token, target, expected) in [
        (&player_token, other_player, StatusCode::FORBIDDEN),
        (&mod_token, other_mod, StatusCode::FORBIDDEN),
        (&mod_token, admin, StatusCode::FORBIDDEN),
        (&mod_token, moderator, StatusCode::FORBIDDEN),
        (&admin_token, other_admin, StatusCode::FORBIDDEN),
        (&admin_token, admin, StatusCode::FORBIDDEN),
        (&mod_token, player, StatusCode::OK),
        (&admin_token, other_mod, StatusCode::OK),
        (&mod_token, 9_000_000_000, StatusCode::NOT_FOUND),
    ] {
        let (s, body) = act(&h, token, target, "mute").await;
        assert_eq!(s, expected, "target {target}: {body}");
    }
    let refused: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM account_profile WHERE account_id = ANY($1) AND status = 'muted'",
    )
    .bind(vec![other_player, admin, moderator, other_admin])
    .fetch_one(&h.global)
    .await
    .unwrap();
    assert_eq!(refused, 0, "refused actions change nothing");
}

/// Kick rejects the target's tokens issued before the kick; logging in again works.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn kick_rejects_old_tokens() {
    let h = start().await;
    let (_, _, mod_token) = h.account(Role::Moderator).await;
    let (_, email, target) = h.signup().await;
    let login = || {
        h.call(
            Method::POST,
            "/login",
            None,
            Some(json!({"email": email, "password": "correct horse"})),
        )
    };
    let (_, body) = login().await;
    let old = body["token"].as_str().unwrap().to_string();
    let (s, _) = h.call(Method::GET, "/me", Some(&old), None).await;
    assert_eq!(s, StatusCode::OK);

    let (s, body) = act(&h, &mod_token, target, "kick").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body["data"]["kicked_at"].is_string());
    let (s, _) = h.call(Method::GET, "/me", Some(&old), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "old token is rejected");

    tokio::time::sleep(Duration::from_millis(5)).await;
    let (_, body) = login().await;
    let new = body["token"].as_str().unwrap();
    let (s, _) = h.call(Method::GET, "/me", Some(new), None).await;
    assert_eq!(s, StatusCode::OK, "a fresh login works");
}
