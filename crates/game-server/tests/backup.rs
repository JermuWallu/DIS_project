//! Integration tests for Tasks 46–48: backups of a realm are complete, and restore it (SPEC
//! Decision 14).
//! Run: `cargo test -p game-server --test backup -- --ignored` (needs the stack + seed, and `pg_dump`
//! or Docker).

mod support;

use std::time::{Duration, Instant};

use common::api::BackupKind;
use common::auth::Role;
use common::backup::Vault;
use game_server::backup::take;
use game_server::play::{Trade, TradeMode, trade_with_retry};
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::{Harness, start, start_with, test_options};

/// The rows of a table in a dump, split into columns. **Inputs:** `dump`, `table`.
/// **Output:** the rows.
fn rows(dump: &str, table: &str) -> Vec<Vec<String>> {
    let start = dump.find(&format!("COPY public.{table} ")).unwrap();
    let block = dump[start..].split_once('\n').unwrap().1;
    let block = &block[..block.find("\\.\n").unwrap()];
    let row = |line: &str| line.split('\t').map(str::to_string).collect();
    block.lines().map(row).collect()
}

/// The gold of characters in a dump. **Inputs:** `dump`, `ids`. **Output:** the gold, by id.
fn gold_in(dump: &str, ids: &[i64]) -> Vec<i64> {
    let all = rows(dump, "\"character\"");
    ids.iter()
        .map(|id| {
            let row = all.iter().find(|r| r[0] == id.to_string()).unwrap();
            row[4].parse().unwrap()
        })
        .collect()
}

/// Creates characters with some gold. **Inputs:** `h`, `realm`, `n`, `gold`. **Output:** their ids.
async fn rich(h: &Harness, realm: &str, n: usize, gold: i64) -> Vec<i64> {
    let (_, token) = h.account(Role::Player).await;
    let mut ids = Vec::new();
    for _ in 0..n {
        ids.push(h.character(realm, &token).await);
    }
    sqlx::query("UPDATE character SET gold = $2 WHERE character_id = ANY($1)")
        .bind(&ids)
        .bind(gold)
        .execute(&h.state.realm(realm).unwrap().primary().pool)
        .await
        .unwrap();
    ids
}

/// A backup is read from the replica, and still holds what was committed a moment before.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_backup_holds_what_was_saved_before_it() {
    let h = start("eu").await;
    let realm = h.state.realm("silverpine").unwrap();
    let ids = rich(&h, "silverpine", 1, 0).await;
    for gold in [17, 4_242, 99] {
        sqlx::query("UPDATE character SET gold = $2 WHERE character_id = $1")
            .bind(ids[0])
            .bind(gold)
            .execute(&realm.primary().pool)
            .await
            .unwrap();
        let by = Some("Rowan".to_string());
        let info = take(&h.state, &realm, BackupKind::Manual, by)
            .await
            .unwrap();
        assert_eq!(info.source, "silverpine-replica");
        assert_eq!(info.database, "silverpine");
        let (same, dump) = h.state.opts.vault.open("silverpine", &info.id).unwrap();
        assert_eq!(same.count, info.count);
        assert!(info.count >= 2_000, "all characters: {}", info.count);
        assert_eq!(gold_in(&dump, &ids), [gold]);
        for table in ["guild", "guild_member", "world_entity", "audit_log"] {
            assert!(
                !rows(&dump, table).is_empty() || table == "audit_log",
                "{table}"
            );
        }
    }
    let list = h.state.opts.vault.list("silverpine");
    assert_eq!(list.len(), 3, "those made by hand all stay");
}

/// While characters trade as fast as they can, every backup shows one moment: the gold of all of
/// them together is always the same.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_backup_is_one_moment() {
    let h = start("eu").await;
    let realm = h.state.realm("ironhollow").unwrap();
    let ids = rich(&h, "ironhollow", 6, 1_000).await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut traders = Vec::new();
    for i in 0..ids.len() {
        let (pool, ids, stop) = (realm.primary().pool, ids.clone(), stop.clone());
        traders.push(tokio::spawn(async move {
            let mut done = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let trade = Trade {
                    owner: None,
                    from: ids[i],
                    to: ids[(i + 1 + done % 5) % ids.len()],
                    amount: 7,
                };
                let _ = trade_with_retry(&pool, trade, TradeMode::game()).await;
                done += 1;
            }
            done
        }));
    }
    let mut seen = Vec::new();
    for _ in 0..3 {
        let info = take(&h.state, &realm, BackupKind::Manual, None)
            .await
            .unwrap();
        let dump = h.state.opts.vault.open("ironhollow", &info.id).unwrap().1;
        let gold = gold_in(&dump, &ids);
        assert_eq!(gold.iter().sum::<i64>(), 6_000, "{gold:?}");
        seen.push(gold);
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for t in traders {
        assert!(t.await.unwrap() > 10, "they were trading");
    }
    assert!(seen[0] != seen[2], "{seen:?}");
}

/// A replica that has fallen behind isn't used: the backup comes from the primary, and is complete.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_replica_that_lags_is_not_used() {
    let h = start("na").await;
    let realm = h.state.realm("stonebrook").unwrap();
    let ids = rich(&h, "stonebrook", 1, 5).await;
    let replay = async |what: &'static str| {
        sqlx::query(what).execute(&realm.replica).await.unwrap();
    };
    replay("SELECT pg_wal_replay_pause()").await;
    sqlx::query("UPDATE character SET gold = 77 WHERE character_id = $1")
        .bind(ids[0])
        .execute(&realm.primary().pool)
        .await
        .unwrap();
    let taken = take(&h.state, &realm, BackupKind::Manual, None).await;
    replay("SELECT pg_wal_replay_resume()").await;
    let info = taken.unwrap();
    assert_eq!(info.source, "stonebrook-primary");
    let dump = h.state.opts.vault.open("stonebrook", &info.id).unwrap().1;
    assert_eq!(gold_in(&dump, &ids), [77]);
}

/// Without a replica to rely on, the current primary is read: after a failover the replica no
/// longer hears of anything.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn after_a_failover_the_primary_is_read() {
    let h = start("na").await;
    let realm = h.state.realm("stonebrook").unwrap();
    // The standby can be read as well, so nothing has to be promoted for this.
    realm.switch_to_standby();
    let info = take(&h.state, &realm, BackupKind::Manual, None)
        .await
        .unwrap();
    assert_eq!(info.source, "stonebrook-standby");
}

/// The server makes the first daily backup of each realm by itself, soon after it starts. One that is
/// started again on the same day makes no second one.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn every_realm_is_backed_up_once_a_day() {
    let opts = game_server::Options {
        background_jobs: true,
        ..test_options()
    };
    let _first = start_with("eu", opts.clone()).await;
    let all = |v: &Vault| ["silverpine", "ironhollow"].map(|r| v.list(r));
    let end = Instant::now() + Duration::from_secs(30);
    while all(&opts.vault).iter().any(Vec::is_empty) {
        assert!(Instant::now() < end, "{:?}", all(&opts.vault));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let made = all(&opts.vault);
    assert!(
        made.iter()
            .all(|l| l[0].kind == BackupKind::Daily && l[0].by.is_none())
    );
    let _second = start_with("eu", opts.clone()).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(all(&opts.vault), made);
}

/// Admins list, make and delete backups, and each of it is in the realm's audit log. Nobody else can
/// do anything with them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn admins_manage_the_backups() {
    let h = start("eu").await;
    let path = "/admin/realms/ironhollow/backups";
    for role in [Role::Player, Role::Moderator] {
        let (_, token) = h.account(role).await;
        assert_eq!(h.get(path, &token).await.0, StatusCode::FORBIDDEN);
        let (status, _) = h.post(path, &token, json!(null)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let one = format!("{path}/1-ab");
        let (status, _) = h.call(Method::DELETE, &one, Some(&token), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    let (admin, token) = h.account(Role::Admin).await;
    assert_eq!(h.get(path, &token).await.1["backups"], json!([]));
    let (status, made) = h.post(path, &token, json!(null)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["kind"], "manual");
    assert!(made["by"].as_str().unwrap().starts_with('t'), "{made}");
    let list = h.get(path, &token).await.1;
    assert_eq!(list["backups"], json!([made]));
    assert_eq!(
        (&list["doing"], &list["error"]),
        (&json!(null), &json!(null))
    );
    let (status, _) = h.get("/admin/realms/stonebrook/backups", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another region");

    let one = format!("{path}/{}", made["id"].as_str().unwrap());
    let delete = async || h.call(Method::DELETE, &one, Some(&token), None).await.0;
    assert_eq!(delete().await, StatusCode::NO_CONTENT);
    assert_eq!(delete().await, StatusCode::NOT_FOUND);
    let audited: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_log WHERE actor_id = $1 ORDER BY audit_id")
            .bind(admin)
            .fetch_all(&h.realm_db("ironhollow").await)
            .await
            .unwrap();
    assert_eq!(audited, ["backup_create", "backup_delete"]);
}
