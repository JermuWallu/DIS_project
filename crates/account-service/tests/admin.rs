//! Integration tests for Task 9 on the account service: ban, role change and account deletion
//! with two-phase commit (SPEC S4, Assumption 4, Success Criteria 6 and 8; Part 1 §4.3).
//! Run: `cargo test -p account-service --test admin -- --ignored`.

mod support;

use common::auth::Role;
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::{Harness, start, start_with, unique_nick};

/// Counts prepared transactions of one account's deletions on the global primary and on every
/// realm primary (scoped to this account, so parallel tests don't interfere).
///
/// **Inputs:** `h`, `account`. **Output:** the total count.
async fn prepared(h: &Harness, account: i64) -> i64 {
    let pattern = format!("woah\\_del\\_{account}\\_%");
    let mut n: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_prepared_xacts WHERE gid LIKE $1")
        .bind(&pattern)
        .fetch_one(&h.global)
        .await
        .unwrap();
    for (_, realm) in h.topo.realms() {
        let db = h.realm_db(&realm.id).await;
        let c: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_prepared_xacts WHERE gid LIKE $1")
            .bind(&pattern)
            .fetch_one(&db)
            .await
            .unwrap();
        n += c;
    }
    n
}

/// What is left of an account: `(profile rows, login rows, characters, skill rows)` over the
/// global DB and the given realm characters.
///
/// **Inputs:** `h`, `account`, `chars` – `(realm, character_id)`. **Output:** the counts.
async fn remains(h: &Harness, account: i64, chars: &[(&str, i64)]) -> (i64, i64, i64, i64) {
    let one = |sql: &'static str| async move {
        let n: i64 = sqlx::query_scalar(sql)
            .bind(account)
            .fetch_one(&h.global)
            .await
            .unwrap();
        n
    };
    let profile = one("SELECT count(*) FROM account_profile WHERE account_id = $1").await;
    let login = one("SELECT count(*) FROM account_login WHERE account_id = $1").await;
    let (mut characters, mut skills) = (0, 0);
    for (realm, id) in chars {
        let db = h.realm_db(realm).await;
        let c: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM character WHERE character_id = $1 AND account_id = $2",
        )
        .bind(id)
        .bind(account)
        .fetch_one(&db)
        .await
        .unwrap();
        let s: i64 =
            sqlx::query_scalar("SELECT count(*) FROM character_skill WHERE character_id = $1")
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap();
        characters += c;
        skills += s;
    }
    (profile, login, characters, skills)
}

/// Ban blocks login and old tokens; unban restores access. Only admins may ban, and not admins.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn ban_and_unban() {
    let h = start().await;
    let (_, _, admin) = h.account(Role::Admin).await;
    let (_, _, moderator) = h.account(Role::Moderator).await;
    let (other_admin, _, _) = h.account(Role::Admin).await;
    let (_, email, target) = h.signup().await;
    let login = || {
        h.call(
            Method::POST,
            "/login",
            None,
            Some(json!({"email": email, "password": "correct horse"})),
        )
    };
    let old = login().await.1["token"].as_str().unwrap().to_string();

    let (s, _) = h
        .call(
            Method::POST,
            &format!("/admin/accounts/{target}/ban"),
            Some(&moderator),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "moderators can't ban");
    let (s, _) = h
        .call(
            Method::POST,
            &format!("/admin/accounts/{other_admin}/ban"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "nobody acts on an admin");

    let (s, body) = h
        .call(
            Method::POST,
            &format!("/admin/accounts/{target}/ban"),
            Some(&admin),
            Some(json!({"reason": "botting"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["status"], "banned");
    assert_eq!(login().await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        h.call(Method::GET, "/me", Some(&old), None).await.0,
        StatusCode::FORBIDDEN
    );

    let (s, body) = h
        .call(
            Method::POST,
            &format!("/admin/accounts/{target}/unban"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["status"], "active");
    assert_eq!(login().await.0, StatusCode::OK);
}

/// Admins promote players to moderator and back; nobody grants admin or changes their own or
/// another admin's role.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn role_changes() {
    let h = start().await;
    let (admin_id, _, admin) = h.account(Role::Admin).await;
    let (other_admin, _, _) = h.account(Role::Admin).await;
    let (_, _, moderator) = h.account(Role::Moderator).await;
    let (target, _, _) = h.account(Role::Player).await;
    let h = &h;
    let set = |token: String, id: i64, role: &'static str| async move {
        h.call(
            Method::PUT,
            &format!("/admin/accounts/{id}/role"),
            Some(&token),
            Some(json!({"role": role})),
        )
        .await
    };

    let (s, body) = set(admin.clone(), target, "moderator").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["role"], "moderator");
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE target_id = $1 AND action = 'role_change' AND actor_id = $2")
        .bind(target)
        .bind(admin_id)
        .fetch_one(&h.global)
        .await
        .unwrap();
    assert_eq!(audited, 1);
    let (s, body) = set(admin.clone(), target, "player").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["role"], "player");

    assert_eq!(
        set(admin.clone(), target, "admin").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        set(admin.clone(), target, "emperor").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        set(moderator, target, "moderator").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        set(admin.clone(), admin_id, "player").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        set(admin, other_admin, "player").await.0,
        StatusCode::FORBIDDEN
    );
}

/// A deletion removes the account from the global DB and its characters (with derived rows)
/// from realms in both regions, in one distributed transaction; it is audited.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn delete_spans_every_database() {
    let h = start().await;
    let (admin_id, _, admin) = h.account(Role::Admin).await;
    let (_, _, target) = h.signup().await;
    let chars = [
        ("silverpine", h.realm_character("silverpine", target).await),
        ("stonebrook", h.realm_character("stonebrook", target).await),
    ];
    assert_eq!(remains(&h, target, &chars).await, (1, 1, 2, 20));

    let (s, body) = h
        .call(
            Method::DELETE,
            &format!("/admin/accounts/{target}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["characters_deleted"], 2);
    assert_eq!(
        body["data"]["participants"].as_array().unwrap().len(),
        4,
        "global + 3 realms"
    );
    assert!(body["data"]["pending"].as_array().unwrap().is_empty());

    assert_eq!(remains(&h, target, &chars).await, (0, 0, 0, 0));
    assert_eq!(prepared(&h, target).await, 0);
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE target_id = $1 AND action = 'account_delete' AND actor_id = $2")
        .bind(target)
        .bind(admin_id)
        .fetch_one(&h.global)
        .await
        .unwrap();
    assert_eq!(audited, 1);
    let (s, _) = h
        .call(
            Method::DELETE,
            &format!("/admin/accounts/{target}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// A failure while preparing the last participant rolls back the ones already prepared:
/// every database is unchanged and no prepared transaction is left behind.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn injected_prepare_failure_changes_nothing() {
    let h = start_with(true).await;
    let (_, _, admin) = h.account(Role::Admin).await;
    let (_, _, target) = h.signup().await;
    let chars = [
        ("silverpine", h.realm_character("silverpine", target).await),
        ("stonebrook", h.realm_character("stonebrook", target).await),
    ];
    let last = h.topo.realms().last().unwrap().1.primary.service.clone();

    let (s, body) = h
        .call(
            Method::DELETE,
            &format!("/admin/accounts/{target}?fail_prepare={last}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body["error"].as_str().unwrap().contains(&last), "{body}");
    assert_eq!(
        remains(&h, target, &chars).await,
        (1, 1, 2, 20),
        "nothing changed"
    );
    assert_eq!(
        prepared(&h, target).await,
        0,
        "no prepared transaction left"
    );

    // Without failure injection the same deletion goes through.
    let (s, body) = h
        .call(
            Method::DELETE,
            &format!("/admin/accounts/{target}"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(remains(&h, target, &chars).await, (0, 0, 0, 0));
}

/// Creates a guild on Silverpine with characters of the given accounts, the first as its leader; each
/// joined an hour after the one before.
///
/// **Inputs:** `h`; `members` – account and rank. **Output:** the guild and the characters.
async fn guild_of(h: &Harness, members: &[(i64, &str)]) -> (i64, Vec<i64>) {
    let mut characters = Vec::new();
    for (account, _) in members {
        characters.push(h.realm_character("silverpine", *account).await);
    }
    // At once, as the game does it: a guild without members is removed by the next deletion.
    let mut tx = h.realm_db("silverpine").await.begin().await.unwrap();
    let guild: i64 = sqlx::query_scalar("INSERT INTO guild (name) VALUES ($1) RETURNING guild_id")
        .bind(unique_nick("G"))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    for (i, (id, (_, rank))) in characters.iter().zip(members).enumerate() {
        sqlx::query(
            "INSERT INTO guild_member (guild_id, character_id, rank, joined_at)
             VALUES ($1, $2, $3, now() - make_interval(hours => $4))",
        )
        .bind(guild)
        .bind(id)
        .bind(rank)
        .bind(24 - i as i32)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    (guild, characters)
}

/// The ranks in a guild on Silverpine, by character. **Inputs:** `h`, `guild`.
/// **Output:** `(character, rank)`, ordered by character; empty if the guild is gone.
async fn ranks(h: &Harness, guild: i64) -> Vec<(i64, String)> {
    sqlx::query_as(
        "SELECT character_id, rank FROM guild_member WHERE guild_id = $1 ORDER BY character_id",
    )
    .bind(guild)
    .fetch_all(&h.realm_db("silverpine").await)
    .await
    .unwrap()
}

/// When a leader's account is deleted, the longest-serving Warden takes over, or else the
/// longest-serving member; without anybody left the guild goes too. If the deletion is aborted, the
/// guild is as it was.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn a_guild_outlives_its_leader() {
    let h = start_with(true).await;
    let (_, _, admin) = h.account(Role::Admin).await;
    let mut accounts = Vec::new();
    for _ in 0..4 {
        accounts.push(h.signup().await.2);
    }
    let [a, b, c, d] = accounts[..] else {
        unreachable!()
    };
    let start = [(a, "leader"), (b, "member"), (c, "warden"), (d, "warden")];
    let (guild, ids) = guild_of(&h, &start).await;
    let with = |ranks: &[&str]| -> Vec<(i64, String)> {
        let left = &ids[ids.len() - ranks.len()..];
        let both = left.iter().zip(ranks);
        both.map(|(id, rank)| (*id, rank.to_string())).collect()
    };
    let delete = async |account: i64, query: &str| {
        let path = format!("/admin/accounts/{account}{query}");
        h.call(Method::DELETE, &path, Some(&admin), None).await.0
    };

    let aborted = delete(a, "?fail_prepare=stonebrook-primary").await;
    assert_eq!(aborted, StatusCode::SERVICE_UNAVAILABLE);
    let before = with(&["leader", "member", "warden", "warden"]);
    assert_eq!(ranks(&h, guild).await, before, "aborted");

    assert_eq!(delete(a, "").await, StatusCode::OK);
    let after = with(&["member", "leader", "warden"]);
    assert_eq!(ranks(&h, guild).await, after, "the Warden who joined first");
    // Somebody who isn't the leader goes without a succession.
    assert_eq!(delete(b, "").await, StatusCode::OK);
    assert_eq!(ranks(&h, guild).await, with(&["leader", "warden"]));
    assert_eq!(delete(c, "").await, StatusCode::OK);
    assert_eq!(ranks(&h, guild).await, with(&["leader"]));
    assert_eq!(delete(d, "").await, StatusCode::OK);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM guild WHERE guild_id = $1")
        .bind(guild)
        .fetch_one(&h.realm_db("silverpine").await)
        .await
        .unwrap();
    assert_eq!(left, 0, "nobody is left");
}

/// Without a Warden the member who joined first leads the guild, also when the deleted account had
/// several characters in it.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn a_member_takes_over_without_a_warden() {
    let h = start().await;
    let (_, _, admin) = h.account(Role::Admin).await;
    let (a, b, c) = (h.signup().await.2, h.signup().await.2, h.signup().await.2);
    let start = [(a, "leader"), (a, "warden"), (b, "member"), (c, "member")];
    let (guild, ids) = guild_of(&h, &start).await;
    let path = format!("/admin/accounts/{a}");
    let (status, body) = h.call(Method::DELETE, &path, Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expected = [(ids[2], "leader".into()), (ids[3], "member".into())];
    assert_eq!(ranks(&h, guild).await, expected);
}

/// Deletion follows the role rules and prepares nothing when refused; failure injection is off
/// unless the server enables test hooks.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn delete_rules() {
    let h = start().await;
    let (admin_id, _, admin) = h.account(Role::Admin).await;
    let (other_admin, _, _) = h.account(Role::Admin).await;
    let (_, _, moderator) = h.account(Role::Moderator).await;
    let (target, _, _) = h.account(Role::Player).await;
    let h = &h;
    let del = |token: String, path: String| async move {
        h.call(Method::DELETE, &path, Some(&token), None).await.0
    };

    assert_eq!(
        del(moderator, format!("/admin/accounts/{target}")).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        del(admin.clone(), format!("/admin/accounts/{other_admin}")).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        del(admin.clone(), format!("/admin/accounts/{admin_id}")).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        del(admin.clone(), "/admin/accounts/9000000000".into()).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        del(
            admin,
            format!("/admin/accounts/{target}?fail_prepare=global-primary")
        )
        .await,
        StatusCode::BAD_REQUEST,
        "test hooks are off by default"
    );
    for id in [target, other_admin, admin_id] {
        assert_eq!(prepared(h, id).await, 0);
        assert_eq!(remains(h, id, &[]).await.0, 1, "account {id} still exists");
    }
}

/// Opens a prepared deletion of `account`'s characters on a realm by hand, as if the coordinator
/// had crashed after phase 1.
///
/// **Inputs:** `h`, `realm`, `account`. **Output:** none; the prepared transaction is left behind.
async fn orphan_prepare(h: &Harness, realm: &str, account: i64) {
    use sqlx::Connection;
    let url = h.topo.realm(realm).unwrap().1.primary.url_from_env();
    let mut conn = sqlx::PgConnection::connect(&url).await.unwrap();
    sqlx::query("BEGIN").execute(&mut conn).await.unwrap();
    sqlx::query("DELETE FROM character WHERE account_id = $1")
        .bind(account)
        .execute(&mut conn)
        .await
        .unwrap();
    let gid = format!("woah_del_{account}_1");
    sqlx::query(sqlx::AssertSqlSafe(format!("PREPARE TRANSACTION '{gid}'")))
        .execute(&mut conn)
        .await
        .unwrap();
}

/// Recovery resolves abandoned prepared deletions from the global DB's state: account still
/// there → roll back; account gone → commit.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn recovery_finishes_or_undoes_abandoned_deletions() {
    let h = start().await;
    let zero = std::time::Duration::ZERO;

    // Account still exists: nothing was decided, so the realm's prepare is rolled back.
    let (_, _, kept) = h.signup().await;
    let kept_char = h.realm_character("silverpine", kept).await;
    orphan_prepare(&h, "silverpine", kept).await;
    assert_eq!(prepared(&h, kept).await, 1);
    let n = account_service::delete::recover(&h.topo, zero, Some(kept))
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(prepared(&h, kept).await, 0);
    assert_eq!(
        remains(&h, kept, &[("silverpine", kept_char)]).await,
        (1, 1, 1, 10),
        "rolled back"
    );

    // Account already deleted globally: the decision was commit, so the realm commits too.
    let (_, _, gone) = h.signup().await;
    let gone_char = h.realm_character("stonebrook", gone).await;
    orphan_prepare(&h, "stonebrook", gone).await;
    sqlx::query("DELETE FROM account_profile WHERE account_id = $1")
        .bind(gone)
        .execute(&h.global)
        .await
        .unwrap();
    let n = account_service::delete::recover(&h.topo, zero, Some(gone))
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(prepared(&h, gone).await, 0);
    assert_eq!(
        remains(&h, gone, &[("stonebrook", gone_char)]).await,
        (0, 0, 0, 0),
        "committed"
    );
}

/// Recovery leaves a deletion alone while the global part is prepared but not decided, even if a
/// realm's part looks abandoned: deciding for the realm could leave a character without an account.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn recovery_waits_for_an_undecided_deletion() {
    use sqlx::Connection;
    let h = start().await;
    let (_, _, account) = h.signup().await;
    let character = h.realm_character("ironhollow", account).await;
    // The realm's part is 3 s old when recovery looks, the global part only 1.5 s.
    orphan_prepare(&h, "ironhollow", account).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let url = h.topo.global.primary.url_from_env();
    let mut global = sqlx::PgConnection::connect(&url).await.unwrap();
    for sql in [
        "BEGIN".to_string(),
        format!("DELETE FROM account_profile WHERE account_id = {account}"),
        format!("PREPARE TRANSACTION 'woah_del_{account}_1'"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut global)
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let limit = std::time::Duration::from_secs(2);
    let n = account_service::delete::recover(&h.topo, limit, Some(account))
        .await
        .unwrap();
    assert_eq!((n, prepared(&h, account).await), (0, 2), "left alone");

    // The coordinator commits after all; now the realm's part follows.
    let commit = format!("COMMIT PREPARED 'woah_del_{account}_1'");
    sqlx::query(sqlx::AssertSqlSafe(commit))
        .execute(&mut global)
        .await
        .unwrap();
    let n = account_service::delete::recover(&h.topo, limit, Some(account))
        .await
        .unwrap();
    assert_eq!((n, prepared(&h, account).await), (1, 0));
    assert_eq!(
        remains(&h, account, &[("ironhollow", character)]).await,
        (0, 0, 0, 0)
    );
}

/// While somebody else holds the account's row, a deletion gives up after a few seconds and says
/// that nothing was changed.
#[tokio::test]
#[ignore = "needs the running stack"]
async fn deletion_gives_up_on_a_locked_account() {
    let h = start().await;
    let (_, _, admin) = h.account(Role::Admin).await;
    let (_, _, target) = h.signup().await;
    let mut other = h.global.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM account_profile WHERE account_id = $1 FOR UPDATE")
        .bind(target)
        .execute(&mut *other)
        .await
        .unwrap();
    let path = format!("/admin/accounts/{target}");
    let (s, body) = h.call(Method::DELETE, &path, Some(&admin), None).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("nothing was changed"), "{error}");
    other.rollback().await.unwrap();
    let (s, body) = h.call(Method::DELETE, &path, Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK, "{body}");
}
