//! `patch_static`: copies the static game data to every realm database (a "game patch").
//!
//! Static data (regions, realms, skills, entity templates) is fully replicated: every realm DB
//! holds an identical copy (Part 1 Table 3–4). This tool upserts it on each realm primary, in one
//! transaction per realm, and then compares checksums over all realm primaries.
//!
//! Like a game patch, it also brings the tables of older databases up to date: the global one
//! ([`GLOBAL_PATCHES`]) and the realms' ([`SCHEMA_PATCHES`]). Nothing is changed when they already
//! are.
//!
//! Usage: `cargo run -p tools --bin patch_static`
//! Output: one log line per realm and a final checksum; exit code 1 if the copies differ.

use std::time::Duration;

use anyhow::{Context, bail};
use common::db::{connect, static_checksum, wait_for_sync_standby};
use common::static_data::{ENTITY_TEMPLATES, SKILLS};
use common::topology::Topology;
use sqlx::PgPool;
use tracing::info;

/// Changes of the global database since the first deployment. Each is harmless to repeat, and is
/// also part of `sql/global.sql` for new databases.
const GLOBAL_PATCHES: [&str; 1] = [
    // Phase 8: friend requests between players in the town.
    "CREATE TABLE IF NOT EXISTS friend_request (
         from_id   bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
         to_id     bigint      NOT NULL REFERENCES account_profile (account_id) ON DELETE CASCADE,
         asked_at  timestamptz NOT NULL DEFAULT now(),
         denied_at timestamptz,
         PRIMARY KEY (from_id, to_id),
         CHECK (from_id <> to_id))",
];

/// Schema changes of the realm databases since the first deployment. Each is harmless to repeat, and is also part of
/// `sql/realm.sql` for new databases.
const SCHEMA_PATCHES: [&str; 7] = [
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
    info!("global database up to date");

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
