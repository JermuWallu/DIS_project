//! `patch_static`: copies the static game data to every realm database (a "game patch").
//!
//! Static data (regions, realms, skills, entity templates) is fully replicated: every realm DB
//! holds an identical copy (Part 1 Table 3–4). This tool upserts it on each realm primary, in one
//! transaction per realm, and then compares checksums over all realm primaries.
//!
//! Like a game patch, it also brings the tables of older databases up to date: the global one
//! ([`GLOBAL_PATCHES`]), its regional copies ([`PROFILE_PATCHES`]) and the realms'
//! ([`SCHEMA_PATCHES`]). Nothing is changed when they already are.
//!
//! Usage: `cargo run -p tools --bin patch_static`
//! Output: one log line per realm and a final checksum; exit code 1 if the copies differ.

use std::time::Duration;

use anyhow::{Context, bail};
use common::db::{connect, static_checksum, wait_for_sync_standby};
use common::static_data::{ENTITY_TEMPLATES, SKILLS};
use common::topology::{Region, Topology};
use sqlx::{AssertSqlSafe, PgPool};
use tracing::info;

/// Changes of the global database since the first deployment. Each is harmless to repeat, and is
/// also part of `sql/global.sql` for new databases.
const GLOBAL_PATCHES: [&str; 4] = [
    // Phase 8: friend requests between players in the town.
    "CREATE TABLE IF NOT EXISTS friend_request (
         from_id   bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
         to_id     bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
         asked_at  timestamptz NOT NULL DEFAULT now(),
         denied_at timestamptz,
         PRIMARY KEY (from_id, to_id),
         CHECK (from_id <> to_id))",
    // Phase 8: who is online, replicated to the regions.
    "CREATE TABLE IF NOT EXISTS presence (
         account_id     bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
         region_id      text        NOT NULL,
         realm_id       text,
         character_name text,
         seen_at        timestamptz NOT NULL DEFAULT now(),
         PRIMARY KEY (account_id, region_id),
         CHECK ((realm_id IS NULL) = (character_name IS NULL)))",
    "GRANT SELECT ON presence TO replicator",
    "DO $$ BEGIN
         IF NOT EXISTS (SELECT FROM pg_publication_tables
                         WHERE pubname = 'profile_pub' AND tablename = 'presence') THEN
             ALTER PUBLICATION profile_pub ADD TABLE presence;
         END IF;
     END $$",
];

/// Changes of the regional copies of the global database: logical replication carries rows, but not
/// new tables. Also part of `sql/global_profile.sql`.
const PROFILE_PATCHES: [&str; 1] = ["CREATE TABLE IF NOT EXISTS presence (
         account_id     bigint      NOT NULL,
         region_id      text        NOT NULL,
         realm_id       text,
         character_name text,
         seen_at        timestamptz NOT NULL,
         PRIMARY KEY (account_id, region_id))"];

/// Schema changes of the realm databases since the first deployment. Each is harmless to repeat, and is also part of
/// `sql/realm.sql` for new databases.
const SCHEMA_PATCHES: [&str; 13] = [
    // Phase 5: position in the 2D town.
    "ALTER TABLE character ADD COLUMN IF NOT EXISTS pos_x integer,
                           ADD COLUMN IF NOT EXISTS pos_y integer",
    // Phase 6: entities stand on the town map. Older ones were only in a zone, so they have no
    // place there and are removed; `seed` creates new ones.
    "ALTER TABLE world_entity ADD COLUMN IF NOT EXISTS name text,
                              ADD COLUMN IF NOT EXISTS pos_x integer,
                              ADD COLUMN IF NOT EXISTS pos_y integer,
                              ADD COLUMN IF NOT EXISTS npc_role text",
    "DELETE FROM world_entity WHERE pos_x IS NULL OR pos_y IS NULL",
    "ALTER TABLE world_entity ALTER COLUMN pos_x SET NOT NULL,
                              ALTER COLUMN pos_y SET NOT NULL,
                              DROP COLUMN IF EXISTS zone",
    "ALTER TABLE world_entity DROP CONSTRAINT IF EXISTS world_entity_name_check,
         ADD CONSTRAINT world_entity_name_check CHECK (char_length(name) BETWEEN 2 AND 20)",
    "ALTER TABLE world_entity DROP CONSTRAINT IF EXISTS world_entity_npc_role_check,
         ADD CONSTRAINT world_entity_npc_role_check
             CHECK (npc_role IN ('greeter', 'towner', 'soldier'))",
    "CREATE UNIQUE INDEX IF NOT EXISTS world_entity_place ON world_entity (pos_x, pos_y)",
    // Phase 8: players run their guilds. The rank between leader and member is the warden.
    "ALTER TABLE guild_member DROP CONSTRAINT IF EXISTS guild_member_rank_check",
    "UPDATE guild_member SET rank = 'warden' WHERE rank = 'officer'",
    "ALTER TABLE guild_member
         ADD CONSTRAINT guild_member_rank_check CHECK (rank IN ('leader', 'warden', 'member'))",
    "ALTER TABLE guild DROP CONSTRAINT IF EXISTS guild_name_check,
         ADD CONSTRAINT guild_name_check CHECK (char_length(name) BETWEEN 3 AND 32)",
    "CREATE UNIQUE INDEX IF NOT EXISTS guild_one_leader ON guild_member (guild_id)
         WHERE rank = 'leader'",
    "CREATE TABLE IF NOT EXISTS guild_invite (
         guild_id     bigint      NOT NULL REFERENCES guild (guild_id) ON DELETE CASCADE,
         character_id bigint      NOT NULL REFERENCES character (character_id) ON DELETE CASCADE,
         invited_by   bigint      NOT NULL REFERENCES character (character_id) ON DELETE CASCADE,
         asked_at     timestamptz NOT NULL DEFAULT now(),
         denied_at    timestamptz,
         PRIMARY KEY (guild_id, character_id))",
];

/// Applies the schema changes to the global primary, in one transaction.
///
/// **Inputs:** `topo` – where it is. **Output:** `Ok(())` once committed (the standby has it too).
/// **Errors:** the database can't be reached or has no synchronous standby; any database error.
async fn patch_global(topo: &Topology) -> anyhow::Result<()> {
    let pool = connect(&topo.global.primary, 1).await?;
    wait_for_sync_standby(&pool, Duration::from_secs(60)).await?;
    let mut tx = pool.begin().await?;
    for sql in GLOBAL_PATCHES {
        sqlx::query(sql).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    // Not possible inside a transaction. The regional copies wait for the standby, so that they can
    // go on from it after a failover.
    for sql in [
        "ALTER SYSTEM SET synchronized_standby_slots = 'global_standby'",
        "SELECT pg_reload_conf()",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    Ok(())
}

/// Has the global standby keep the place of a region's subscription in the stream of changes.
///
/// **Inputs:** `pool` – the regional copy; `name` – of the subscription, quoted.
/// **Output:** `Ok(())`; nothing is done if it is so already. **Errors:** database errors.
async fn allow_failover(pool: &PgPool, name: &str) -> anyhow::Result<()> {
    let done: bool = sqlx::query_scalar(
        "SELECT subfailover FROM pg_subscription WHERE quote_ident(subname) = $1",
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    if done {
        return Ok(());
    }
    let alter = async |what: &str| {
        let sql = format!("ALTER SUBSCRIPTION {name} {what}");
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(pool).await
    };
    alter("DISABLE").await?;
    // The slot is free as soon as the worker has stopped.
    let mut changed = alter("SET (failover = true)").await;
    for _ in 0..20 {
        if changed.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        changed = alter("SET (failover = true)").await;
    }
    alter("ENABLE").await?;
    changed?;
    Ok(())
}

/// Applies the schema changes to a region's copy of the global database, and has its subscription
/// look for tables that are new in the publication. Runs after [`patch_global`].
///
/// **Inputs:** `region`. **Output:** `Ok(())` once the new tables are subscribed; their first copy
/// goes on in the background.
/// **Errors:** the replica, or the global primary from there, can't be reached; any database error.
async fn patch_profiles(region: &Region) -> anyhow::Result<()> {
    let pool = connect(&region.replica, 1).await?;
    for sql in PROFILE_PATCHES {
        sqlx::query(sql).execute(&pool).await?;
    }
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT quote_ident(subname) FROM pg_subscription
          WHERE subdbid = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .fetch_all(&pool)
    .await?;
    for name in names {
        // Not possible inside a transaction, and does nothing if there is no new table.
        let refresh = format!("ALTER SUBSCRIPTION {name} REFRESH PUBLICATION");
        sqlx::raw_sql(AssertSqlSafe(refresh)).execute(&pool).await?;
        allow_failover(&pool, &name).await?;
    }
    Ok(())
}

/// Applies the schema changes and upserts all static rows on one realm primary inside a single
/// transaction.
///
/// **Inputs:** `pool` – realm primary; `topo` – source of the region and realm rows.
/// **Output:** `Ok(())` once committed (the sync standby has it too).
/// **Errors:** any database error; the transaction is rolled back.
async fn patch_realm(pool: &PgPool, topo: &Topology) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    for sql in SCHEMA_PATCHES {
        sqlx::query(sql).execute(&mut *tx).await?;
    }

    let (ids, names): (Vec<String>, Vec<String>) = topo
        .regions
        .iter()
        .map(|r| (r.id.clone(), r.name.clone()))
        .unzip();
    sqlx::query(
        "INSERT INTO region (region_id, name) SELECT * FROM UNNEST($1::text[], $2::text[])
         ON CONFLICT (region_id) DO UPDATE SET name = EXCLUDED.name",
    )
    .bind(&ids)
    .bind(&names)
    .execute(&mut *tx)
    .await?;

    let realms: Vec<_> = topo.realms().collect();
    sqlx::query(
        "INSERT INTO realm (realm_id, region_id, name, kind)
         SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[])
         ON CONFLICT (realm_id) DO UPDATE
            SET region_id = EXCLUDED.region_id, name = EXCLUDED.name, kind = EXCLUDED.kind",
    )
    .bind(realms.iter().map(|(_, r)| r.id.clone()).collect::<Vec<_>>())
    .bind(
        realms
            .iter()
            .map(|(reg, _)| reg.id.clone())
            .collect::<Vec<_>>(),
    )
    .bind(
        realms
            .iter()
            .map(|(_, r)| r.name.clone())
            .collect::<Vec<_>>(),
    )
    .bind(
        realms
            .iter()
            .map(|(_, r)| r.kind.clone())
            .collect::<Vec<_>>(),
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO skill (skill_id, name) SELECT * FROM UNNEST($1::smallint[], $2::text[])
         ON CONFLICT (skill_id) DO UPDATE SET name = EXCLUDED.name",
    )
    .bind(SKILLS.iter().map(|s| s.id).collect::<Vec<_>>())
    .bind(SKILLS.iter().map(|s| s.name).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO entity_template (template_id, name, kind, base_level)
         SELECT * FROM UNNEST($1::int[], $2::text[], $3::text[], $4::int[])
         ON CONFLICT (template_id) DO UPDATE
            SET name = EXCLUDED.name, kind = EXCLUDED.kind, base_level = EXCLUDED.base_level",
    )
    .bind(ENTITY_TEMPLATES.iter().map(|t| t.id).collect::<Vec<_>>())
    .bind(ENTITY_TEMPLATES.iter().map(|t| t.name).collect::<Vec<_>>())
    .bind(ENTITY_TEMPLATES.iter().map(|t| t.kind).collect::<Vec<_>>())
    .bind(
        ENTITY_TEMPLATES
            .iter()
            .map(|t| t.base_level)
            .collect::<Vec<_>>(),
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Entry point: patches the global database and every realm, then verifies that all copies are identical.
///
/// **Inputs:** `topology.toml` and the DB environment (see `common::topology`).
/// **Output:** exit code 0 when every realm has the same static data.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tools::init_logging();
    let topo = Topology::load_default()?;
    patch_global(&topo).await.context("patch global")?;
    for region in &topo.regions {
        patch_profiles(region)
            .await
            .with_context(|| format!("patch {}", region.replica.service))?;
    }
    info!("global database and its regional copies up to date");

    let mut sums = Vec::new();
    for (_, realm) in topo.realms() {
        let pool = connect(&realm.primary, 2)
            .await
            .with_context(|| format!("connect {}", realm.primary.service))?;
        wait_for_sync_standby(&pool, Duration::from_secs(60))
            .await
            .with_context(|| format!("{} has no synchronous standby", realm.id))?;
        patch_realm(&pool, &topo)
            .await
            .with_context(|| format!("patch {}", realm.id))?;
        let sum = static_checksum(&pool).await?;
        info!(realm = %realm.id, checksum = %sum, "static data patched");
        sums.push(sum);
    }
    if sums.windows(2).any(|w| w[0] != w[1]) {
        bail!("static data differs between realms: {sums:?}");
    }
    info!(checksum = %sums[0], realms = sums.len(), "all realms hold identical static data");
    Ok(())
}
