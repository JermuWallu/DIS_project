//! Integration test for Task 4: static data and seed (SPEC Success Criteria 1–2).
//!
//! Needs the running stack, then `patch_static` and `seed -- --reset`:
//! `cargo test -p tools --test seed -- --ignored`

use common::db::{connect, static_checksum};
use common::topology::Topology;
use sqlx::PgPool;

/// Runs one `SELECT … ::bigint` query that returns a single number.
///
/// **Inputs:** `pool` – where to run it; `sql` – a query returning one bigint.
/// **Output:** the number.
async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// Sums a count query over every realm primary.
///
/// **Inputs:** `topo` – the topology; `sql` – a query returning one bigint.
/// **Output:** the sum over all realms.
async fn realm_total(topo: &Topology, sql: &'static str) -> i64 {
    let mut total = 0;
    for (_, realm) in topo.realms() {
        total += count(&connect(&realm.primary, 1).await.unwrap(), sql).await;
    }
    total
}

/// Every realm primary, standby and replica holds the same static data (full replication).
#[tokio::test]
#[ignore = "needs the running stack, patch_static and seed"]
async fn static_data_is_identical_on_every_realm_node() {
    let topo = Topology::load_default().unwrap();
    let mut sums = Vec::new();
    for (_, realm) in topo.realms() {
        for node in [&realm.primary, &realm.standby, &realm.replica] {
            let pool = connect(node, 1).await.unwrap();
            assert_eq!(
                count(&pool, "SELECT count(*) FROM skill").await,
                10,
                "{}",
                node.service
            );
            sums.push((node.service.clone(), static_checksum(&pool).await.unwrap()));
        }
    }
    assert!(
        sums.windows(2).all(|w| w[0].1 == w[1].1),
        "static data differs: {sums:?}"
    );
}

/// The seeded databases meet the SPEC Success Criterion 1 row counts and staff numbers.
#[tokio::test]
#[ignore = "needs the running stack, patch_static and seed"]
async fn seed_meets_the_volume_targets() {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 1).await.unwrap();

    assert!(count(&global, "SELECT count(*) FROM account_profile").await >= 2_000);
    assert_eq!(
        count(&global, "SELECT count(*) FROM account_profile").await,
        count(&global, "SELECT count(*) FROM account_login").await,
        "every account has both vertical fragments"
    );
    assert_eq!(
        count(
            &global,
            "SELECT count(*) FROM account_profile WHERE role = 'moderator'"
        )
        .await,
        3
    );
    assert_eq!(
        count(
            &global,
            "SELECT count(*) FROM account_profile WHERE role = 'admin'"
        )
        .await,
        2
    );

    assert!(realm_total(&topo, "SELECT count(*) FROM character").await >= 5_000);
    assert!(realm_total(&topo, "SELECT count(*) FROM character_skill").await >= 50_000);
    assert!(realm_total(&topo, "SELECT count(*) FROM guild").await >= 40);
    assert!(realm_total(&topo, "SELECT count(*) FROM world_entity").await >= 400);
    assert!(realm_total(&topo, "SELECT count(*) FROM activity_log").await >= 20_000);
    assert!(realm_total(&topo, "SELECT count(*) FROM chat_message").await >= 2_000);
    for (_, realm) in topo.realms() {
        let pool = connect(&realm.primary, 1).await.unwrap();
        assert!(
            count(&pool, "SELECT count(*) FROM character").await > 500,
            "{} is populated",
            realm.id
        );
    }
}

/// The Part 1 accounts exist, and AriaStormvale owns Aria and Bramblewick on Silverpine.
#[tokio::test]
#[ignore = "needs the running stack, patch_static and seed"]
async fn part1_names_are_present() {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 1).await.unwrap();
    for nick in [
        "AriaStormvale",
        "Kelvorn",
        "Lunafae",
        "Grimtusk",
        "Nightquill",
        "Ser Brannoc",
    ] {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM account_profile WHERE nickname = $1")
            .bind(nick)
            .fetch_one(&global)
            .await
            .unwrap();
        assert_eq!(n, 1, "{nick}");
    }
    let aria: i64 = sqlx::query_scalar(
        "SELECT account_id FROM account_profile WHERE nickname = 'AriaStormvale'",
    )
    .fetch_one(&global)
    .await
    .unwrap();
    let sp = connect(&topo.realm("silverpine").unwrap().1.primary, 1)
        .await
        .unwrap();
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM character WHERE account_id = $1 ORDER BY name")
            .bind(aria)
            .fetch_all(&sp)
            .await
            .unwrap();
    assert_eq!(names, ["Aria", "Bramblewick"]);
}

/// Fragments are disjoint, have no orphan accounts, keep total_xp = sum of skill XP, and match the leaderboard.
#[tokio::test]
#[ignore = "needs the running stack, patch_static and seed"]
async fn fragments_are_consistent() {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 1).await.unwrap();
    let accounts: Vec<i64> = sqlx::query_scalar("SELECT account_id FROM account_profile")
        .fetch_all(&global)
        .await
        .unwrap();

    for (region, realm) in topo.realms() {
        let pool = connect(&realm.primary, 1).await.unwrap();
        // Horizontal fragment: every row belongs to this realm.
        let foreign: i64 =
            sqlx::query_scalar("SELECT count(*) FROM character WHERE realm_id <> $1")
                .bind(&realm.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(foreign, 0, "{}", realm.id);
        // Cross-DB reference: every character's account exists in the global DB (no orphans).
        let orphans: i64 =
            sqlx::query_scalar("SELECT count(*) FROM character WHERE account_id <> ALL($1)")
                .bind(&accounts)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(orphans, 0, "{}", realm.id);
        // Redundant total_xp matches the sum of skill XP (Part 1 §3.2).
        let bad_total = count(
            &pool,
            "SELECT count(*) FROM character c
              WHERE c.total_xp <> (SELECT coalesce(sum(xp), 0) FROM character_skill s WHERE s.character_id = c.character_id)",
        )
        .await;
        assert_eq!(bad_total, 0, "{}", realm.id);
        assert_eq!(count(&pool, "SELECT count(*) FROM character c WHERE (SELECT count(*) FROM character_skill s WHERE s.character_id = c.character_id) <> 10").await, 0);
        let _ = region;
    }

    // The seeded leaderboard matches the realms: per region, sum of entries = sum of total_xp.
    for region in &topo.regions {
        let mut realm_xp = 0i64;
        for realm in &region.realms {
            let pool = connect(&realm.primary, 1).await.unwrap();
            realm_xp += count(
                &pool,
                "SELECT coalesce(sum(total_xp), 0)::bigint FROM character",
            )
            .await;
        }
        let board: i64 = sqlx::query_scalar(
            "SELECT coalesce(sum(total_xp), 0)::bigint FROM leaderboard_entry WHERE region_id = $1",
        )
        .bind(&region.id)
        .fetch_one(&global)
        .await
        .unwrap();
        assert_eq!(board, realm_xp, "leaderboard for {}", region.id);
    }
}

/// Both regional replicas receive every account profile through logical replication.
#[tokio::test]
#[ignore = "needs the running stack, patch_static and seed"]
async fn regional_replicas_received_the_profiles() {
    let topo = Topology::load_default().unwrap();
    let global = connect(&topo.global.primary, 1).await.unwrap();
    let expected = count(&global, "SELECT count(*) FROM account_profile").await;
    for region in &topo.regions {
        let rep = connect(&region.replica, 1).await.unwrap();
        let mut got = 0;
        for _ in 0..30 {
            got = count(&rep, "SELECT count(*) FROM account_profile").await;
            if got == expected {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        assert_eq!(got, expected, "{}", region.replica.service);
    }
}
