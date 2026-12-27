//! Integration tests for Tasks 46–48: backups of a realm are complete, and restore it (SPEC
//! Decision 14).
//! Run: `cargo test -p game-server --test backup -- --ignored` (needs the stack + seed, and `pg_dump`
//! or Docker).

mod support;

use std::time::{Duration, Instant};

use common::api::BackupKind;
use common::auth::Role;
use common::backup::{KEPT_IN_REALMS, Vault};
use common::world_msg::{ClientMsg, ServerMsg};
use game_server::backup::take;
use game_server::play::{Trade, TradeMode, trade_with_retry};
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::{Harness, Someone, start, start_with, test_options};
use tokio::sync::RwLock;

/// Held for reading by tests that use a realm's data, and for writing by those that restore one.
static REALMS: RwLock<()> = RwLock::const_new(());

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
    let _shared = REALMS.read().await;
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
    let _shared = REALMS.read().await;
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
    let _shared = REALMS.read().await;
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
    let _shared = REALMS.read().await;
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
    let _shared = REALMS.read().await;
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
    let _shared = REALMS.read().await;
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

/// Starts a server that warns players for two seconds before a restore. **Inputs:** `region`.
/// **Output:** the server.
async fn quick(region: &str) -> Harness {
    let opts = game_server::Options {
        restore_warning: Duration::from_secs(2),
        ..test_options()
    };
    start_with(region, opts).await
}

/// Every row that a restore replaces, as text: `table: columns`, sorted.
///
/// **Inputs:** `h`, `realm`. **Output:** the rows, from a fresh backup.
async fn contents(h: &Harness, realm: &str) -> Vec<String> {
    let handle = h.state.realm(realm).unwrap();
    let info = take(&h.state, &handle, BackupKind::Manual, None)
        .await
        .unwrap();
    let vault = &h.state.opts.vault;
    let dump = vault.open(realm, &info.id).unwrap().1;
    vault.remove(realm, &info.id).unwrap();
    let mut all = Vec::new();
    for table in [
        "\"character\"",
        "character_skill",
        "guild",
        "guild_member",
        "guild_invite",
        "world_entity",
        "activity_log",
        "chat_message",
    ] {
        assert!(!KEPT_IN_REALMS.contains(&table));
        all.extend(
            rows(&dump, table)
                .iter()
                .map(|r| format!("{table}: {}", r.join("|"))),
        );
    }
    all.sort();
    all
}

/// Asks for a restore. **Inputs:** `h`, `token`, `realm`, `id`. **Output:** the status.
async fn restore(h: &Harness, token: &str, realm: &str, id: &str) -> StatusCode {
    let path = format!("/admin/realms/{realm}/backups/{id}/restore");
    h.post(&path, token, json!(null)).await.0
}

/// Waits until nothing is under way any more. **Inputs:** `h`, `token`, `realm`.
/// **Output:** why the last attempt failed, if it did.
async fn wait_done(h: &Harness, token: &str, realm: &str) -> Option<String> {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let list = h
            .get(&format!("/admin/realms/{realm}/backups"), token)
            .await
            .1;
        if list["doing"].is_null() {
            return list["error"].as_str().map(str::to_string);
        }
        assert!(Instant::now() < end, "{list}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The state of a realm in the list for players. **Inputs:** `h`, `token`, `realm`.
/// **Output:** e.g. `online`.
async fn state_of(h: &Harness, token: &str, realm: &str) -> String {
    let all = h.get("/realms", token).await.1;
    let all = all.as_array().unwrap();
    let one = all.iter().find(|r| r["id"] == realm).unwrap();
    one["status"].as_str().unwrap().to_string()
}

/// Thirty players trade as fast as they can while their realm is restored. They are warned, then all
/// of them are sent out, and nobody gets in meanwhile. Afterwards the realm is exactly as it was in
/// the backup: not one coin of the later trades is there. The other realm plays on.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs the running stack"]
async fn a_realm_goes_back_to_a_backup() {
    let _alone = REALMS.write().await;
    let h = quick("eu").await;
    let (admin, admin_token) = h.account(Role::Admin).await;
    let mut players: Vec<Someone> = Vec::new();
    for _ in 0..30 {
        players.push(h.someone("silverpine").await);
    }
    let ids: Vec<i64> = players.iter().map(|p| p.id).collect();
    let pool = h.state.realm("silverpine").unwrap().primary().pool;
    sqlx::query("UPDATE character SET gold = 1000 WHERE character_id = ANY($1)")
        .bind(&ids)
        .execute(&pool)
        .await
        .unwrap();
    let elsewhere = h.someone("ironhollow").await;
    let before = contents(&h, "silverpine").await;
    let path = "/admin/realms/silverpine/backups";
    let made = h.post(path, &admin_token, json!(null)).await.1;
    let id = made["id"].as_str().unwrap().to_string();

    // Later: trades, a new character, a new entity, a line in the chat.
    let later = h.character("silverpine", &players[0].token).await;
    players[0].conn.say("this will never have been said");
    let traders: Vec<_> = players
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let ids = ids.clone();
            std::thread::spawn(move || {
                let mut heard = Vec::new();
                for n in 0.. {
                    let to = ids[(i + 1 + n % 29) % ids.len()];
                    p.conn.send(ClientMsg::Trade { to, amount: 3 });
                    // Like a person: the next one only after the answer.
                    loop {
                        match p.conn.recv(Duration::from_secs(20)) {
                            Some(ServerMsg::Traded { from, .. }) if from == p.id => {
                                heard.push("traded".to_string());
                                break;
                            }
                            Some(ServerMsg::Notice { .. }) => break,
                            Some(ServerMsg::Closing { seconds, .. }) => {
                                heard.push(format!("closing in {seconds}"));
                            }
                            Some(ServerMsg::Closed {
                                realm_closed,
                                reason,
                            }) => {
                                assert!(realm_closed, "{reason}");
                                heard.push("closed".to_string());
                                return heard;
                            }
                            Some(_) => {}
                            None => panic!("no answer: {:?}", heard.last()),
                        }
                    }
                }
                heard
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_ne!(contents(&h, "silverpine").await, before);

    assert_eq!(
        restore(&h, &admin_token, "silverpine", &id).await,
        StatusCode::ACCEPTED
    );
    let busy = h.post(path, &admin_token, json!(null)).await.0;
    assert_eq!(busy, StatusCode::CONFLICT, "one thing at a time");
    assert_eq!(state_of(&h, &admin_token, "silverpine").await, "restoring");
    let (_, late) = h.account(Role::Player).await;
    let late_id = h.character("ironhollow", &late).await;
    let refused = h.enter("silverpine", &late, late_id).wait_closed();
    assert!(refused.contains("is being restored"), "{refused}");
    assert!(elsewhere.conn.say("still here").body == "still here");
    for trader in traders {
        let heard = tokio::task::spawn_blocking(|| trader.join())
            .await
            .unwrap()
            .unwrap();
        let warned = heard
            .iter()
            .position(|h| h == "closing in 2")
            .expect("a warning");
        assert_eq!(heard.last().unwrap(), "closed");
        let traded = |part: &[String]| part.iter().any(|h| h == "traded");
        assert!(
            traded(&heard[..warned]) && traded(&heard[warned..]),
            "to the last moment"
        );
    }
    assert_eq!(wait_done(&h, &admin_token, "silverpine").await, None);

    let after = contents(&h, "silverpine").await;
    let differs = before.iter().zip(&after).find(|(b, a)| b != a);
    assert!(differs.is_none(), "{differs:?}");
    assert_eq!(before.len(), after.len());
    assert_eq!(state_of(&h, &admin_token, "silverpine").await, "online");
    // Numbers aren't used twice, so the audit log stays clear.
    let (_, token) = h.account(Role::Player).await;
    assert!(h.character("silverpine", &token).await > later);
    let audited: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit_log WHERE actor_id = $1 ORDER BY audit_id")
            .bind(admin)
            .fetch_all(&h.realm_db("silverpine").await)
            .await
            .unwrap();
    assert_eq!(audited, ["backup_create", "backup_restore"]);
}

/// Characters of accounts that were deleted after the backup don't come back, and the guild they led
/// has a leader. Players who are back stand where they stood at the time of the backup.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn deleted_accounts_stay_away() {
    let _alone = REALMS.write().await;
    let h = quick("na").await;
    let (_, admin) = h.account(Role::Admin).await;
    let (gone, _) = h.account(Role::Player).await;
    let (_, token) = h.account(Role::Player).await;
    let stays = h.character("stonebrook", &token).await;
    let at = common::map::town().training_tile(5).unwrap();
    h.place("stonebrook", stays, at).await;
    let pool = h.state.realm("stonebrook").unwrap().primary().pool;
    let leader: i64 = sqlx::query_scalar(
        "INSERT INTO character (account_id, name) VALUES ($1, $2) RETURNING character_id",
    )
    .bind(gone)
    .bind(support::unique("L", 20))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH g AS (INSERT INTO guild (name) VALUES ($1) RETURNING guild_id)
         INSERT INTO guild_member (guild_id, character_id, rank)
         SELECT guild_id, $2, 'leader' FROM g UNION ALL SELECT guild_id, $3, 'member' FROM g",
    )
    .bind(support::unique("Guild ", 30))
    .bind(leader)
    .bind(stays)
    .execute(&pool)
    .await
    .unwrap();
    let made = h
        .post("/admin/realms/stonebrook/backups", &admin, json!(null))
        .await
        .1;
    // As the account service does it, on both databases.
    for (db, table) in [(&pool, "character"), (&h.global, "account_profile")] {
        let sql = format!("DELETE FROM {table} WHERE account_id = $1");
        let sql = sqlx::AssertSqlSafe(sql);
        sqlx::query(sql).bind(gone).execute(db).await.unwrap();
    }
    h.place("stonebrook", stays, common::map::town().spawn)
        .await;

    let id = made["id"].as_str().unwrap();
    assert_eq!(
        restore(&h, &admin, "stonebrook", id).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(wait_done(&h, &admin, "stonebrook").await, None);
    let left: Vec<(i64, String)> = sqlx::query_as(
        "SELECT character_id, coalesce(rank, 'none') FROM character
           LEFT JOIN guild_member USING (character_id) WHERE character_id = ANY($1)",
    )
    .bind(vec![leader, stays])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(left, [(stays, "leader".to_string())]);
    let back = h.enter("stonebrook", &token, stays);
    let p = back.wait_player(stays, |_| true);
    assert_eq!((p.x, p.y), at);
}

/// If a restore can't be done, the realm opens again with the data it had, and the console says why.
/// A file that can't be used is refused before anybody is disturbed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn a_failed_restore_changes_nothing() {
    let _alone = REALMS.write().await;
    let h = quick("na").await;
    let (_, admin) = h.account(Role::Admin).await;
    let (_, player) = h.account(Role::Moderator).await;
    let path = "/admin/realms/stonebrook/backups";
    let made = h.post(path, &admin, json!(null)).await.1;
    let id = made["id"].as_str().unwrap();
    assert_eq!(
        restore(&h, &player, "stonebrook", id).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        restore(&h, &admin, "stonebrook", "7-ab").await,
        StatusCode::NOT_FOUND
    );
    let vault = &h.state.opts.vault;
    let file = vault.folder("stonebrook").join(format!("{id}.bak"));
    let good = std::fs::read(&file).unwrap();
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    std::fs::write(&file, bad).unwrap();
    let refused = restore(&h, &admin, "stonebrook", id).await;
    assert_eq!(refused, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(state_of(&h, &admin, "stonebrook").await, "online");
    std::fs::write(&file, good).unwrap();

    // The standby is read-only, so nothing can be written.
    let before = contents(&h, "stonebrook").await;
    h.state.realm("stonebrook").unwrap().switch_to_standby();
    assert_eq!(
        restore(&h, &admin, "stonebrook", id).await,
        StatusCode::ACCEPTED
    );
    let why = wait_done(&h, &admin, "stonebrook").await;
    assert!(why.is_some());
    h.state.realm("stonebrook").unwrap().switch_to_original();
    assert_eq!(state_of(&h, &admin, "stonebrook").await, "online");
    assert_eq!(contents(&h, "stonebrook").await, before);
}
