//! `seed`: fills every database with deterministic mock data (Moodle: "a good amount of data").
//!
//! The global primary gets the accounts (both vertical fragments), friendships and the initial
//! leaderboard; each realm primary gets only its own horizontal fragment (characters, skills,
//! guilds, world entities, activity and chat). Replication carries the rows on to the standbys,
//! replicas and regional profile replicas.
//!
//! Usage: `cargo run -p tools --bin seed -- [--reset] [--accounts N] [--seed S]`
//! Run `patch_static` first. All accounts share the demo password (README), hashed once.

use std::time::Duration;

use anyhow::{Context, bail};
use clap::Parser;
use common::db::{connect, wait_for_sync_standby};
use common::password::hash_password;
use common::topology::Topology;
use sqlx::PgPool;
use tools::mockgen::{RealmData, Sizes, World, generate};
use tracing::info;

/// Command-line options.
#[derive(Parser, Debug)]
#[command(about = "Fill the WOAH databases with deterministic mock data")]
struct Args {
    /// Delete all non-static rows first, so the seed can be re-run.
    #[arg(long)]
    reset: bool,
    /// Number of accounts to create (≥ 12, the fixed demo accounts).
    #[arg(long, default_value_t = Sizes::default().accounts)]
    accounts: usize,
    /// RNG seed; the same seed always gives the same data.
    #[arg(long, default_value_t = tools::DEFAULT_SEED)]
    seed: u64,
}

/// Empties the global tables (TRUNCATE also replicates to the regional replicas).
///
/// **Inputs:** `pool` – global primary. **Output:** `Ok(())`. **Errors:** database errors.
async fn reset_global(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        "TRUNCATE account_profile, account_login, friendship, friend_request, leaderboard_entry, presence, audit_log RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Empties the realm tables of one realm DB, keeping the static data.
///
/// **Inputs:** `pool` – realm primary. **Output:** `Ok(())`. **Errors:** database errors.
async fn reset_realm(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query(
        "TRUNCATE character, character_skill, guild, guild_member, guild_invite, world_entity, activity_log,
                  chat_message, audit_log RESTART IDENTITY CASCADE",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Writes accounts, friendships and leaderboard to the global primary in one transaction.
///
/// **Inputs:** `pool` – global primary; `world` – generated data; `hash` – demo password hash.
/// **Output:** `Ok(())` once committed. **Errors:** database errors (rolled back).
async fn seed_global(pool: &PgPool, world: &World, hash: &str) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let a = &world.accounts;
    sqlx::query(
        "INSERT INTO account_profile (account_id, nickname, role, status, created_at)
         OVERRIDING SYSTEM VALUE
         SELECT id, nick, role, status, now() - make_interval(days => (id % 700)::int)
           FROM UNNEST($1::bigint[], $2::text[], $3::text[], $4::text[]) AS t(id, nick, role, status)",
    )
    .bind(a.iter().map(|x| x.id).collect::<Vec<_>>())
    .bind(a.iter().map(|x| x.nickname.clone()).collect::<Vec<_>>())
    .bind(a.iter().map(|x| x.role).collect::<Vec<_>>())
    .bind(a.iter().map(|x| x.status).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO account_login (account_id, email, password_hash)
         SELECT id, email, $3 FROM UNNEST($1::bigint[], $2::text[]) AS t(id, email)",
    )
    .bind(a.iter().map(|x| x.id).collect::<Vec<_>>())
    .bind(a.iter().map(|x| x.email.clone()).collect::<Vec<_>>())
    .bind(hash)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "SELECT setval(pg_get_serial_sequence('account_profile', 'account_id'), (SELECT max(account_id) FROM account_profile))",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO friendship (account_id, friend_id) SELECT * FROM UNNEST($1::bigint[], $2::bigint[])")
        .bind(world.friendships.iter().map(|f| f.0).collect::<Vec<_>>())
        .bind(world.friendships.iter().map(|f| f.1).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO leaderboard_entry (account_id, region_id, total_xp)
         SELECT * FROM UNNEST($1::bigint[], $2::text[], $3::bigint[])",
    )
    .bind(world.leaderboard.iter().map(|l| l.0).collect::<Vec<_>>())
    .bind(
        world
            .leaderboard
            .iter()
            .map(|l| l.1.clone())
            .collect::<Vec<_>>(),
    )
    .bind(world.leaderboard.iter().map(|l| l.2).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Writes one realm's fragment to its primary in one transaction.
///
/// **Inputs:** `pool` – realm primary; `data` – that realm's generated rows.
/// **Output:** `Ok(())` once committed. **Errors:** database errors (rolled back).
async fn seed_realm(pool: &PgPool, data: &RealmData) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let c = &data.characters;
    sqlx::query(
        "INSERT INTO character (character_id, account_id, name, gold, total_xp, created_at)
         SELECT id, acc, name, gold, xp, now() - make_interval(days => (id % 365)::int)
           FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::bigint[], $5::bigint[]) AS t(id, acc, name, gold, xp)",
    )
    .bind(c.iter().map(|x| x.id).collect::<Vec<_>>())
    .bind(c.iter().map(|x| x.account_id).collect::<Vec<_>>())
    .bind(c.iter().map(|x| x.name.clone()).collect::<Vec<_>>())
    .bind(c.iter().map(|x| x.gold).collect::<Vec<_>>())
    .bind(c.iter().map(|x| x.total_xp()).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;

    let skills: Vec<(i64, i16, i16, i64)> = c
        .iter()
        .flat_map(|ch| ch.skills.iter().map(move |s| (ch.id, s.0, s.1, s.2)))
        .collect();
    sqlx::query(
        "INSERT INTO character_skill (character_id, skill_id, level, xp)
         SELECT * FROM UNNEST($1::bigint[], $2::smallint[], $3::smallint[], $4::bigint[])",
    )
    .bind(skills.iter().map(|s| s.0).collect::<Vec<_>>())
    .bind(skills.iter().map(|s| s.1).collect::<Vec<_>>())
    .bind(skills.iter().map(|s| s.2).collect::<Vec<_>>())
    .bind(skills.iter().map(|s| s.3).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO guild (guild_id, name) SELECT * FROM UNNEST($1::bigint[], $2::text[])",
    )
    .bind(data.guilds.iter().map(|g| g.id).collect::<Vec<_>>())
    .bind(
        data.guilds
            .iter()
            .map(|g| g.name.clone())
            .collect::<Vec<_>>(),
    )
    .execute(&mut *tx)
    .await?;
    let members: Vec<(i64, i64, &str)> = data
        .guilds
        .iter()
        .flat_map(|g| g.members.iter().map(move |m| (g.id, m.0, m.1)))
        .collect();
    sqlx::query(
        "INSERT INTO guild_member (guild_id, character_id, rank)
         SELECT * FROM UNNEST($1::bigint[], $2::bigint[], $3::text[])",
    )
    .bind(members.iter().map(|m| m.0).collect::<Vec<_>>())
    .bind(members.iter().map(|m| m.1).collect::<Vec<_>>())
    .bind(members.iter().map(|m| m.2).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;

    let e = &data.entities;
    sqlx::query(
        "INSERT INTO world_entity (template_id, name, pos_x, pos_y, level, npc_role, spawned_by)
         SELECT * FROM UNNEST($1::int[], $2::text[], $3::int[], $4::int[], $5::int[], $6::text[],
                              $7::bigint[])",
    )
    .bind(e.iter().map(|x| x.template_id).collect::<Vec<_>>())
    .bind(e.iter().map(|x| x.name).collect::<Vec<Option<&str>>>())
    .bind(e.iter().map(|x| x.x).collect::<Vec<_>>())
    .bind(e.iter().map(|x| x.y).collect::<Vec<_>>())
    .bind(e.iter().map(|x| x.level).collect::<Vec<_>>())
    .bind(e.iter().map(|x| x.npc_role).collect::<Vec<Option<&str>>>())
    .bind(e.iter().map(|x| x.spawned_by).collect::<Vec<Option<i64>>>())
    .execute(&mut *tx)
    .await?;

    let act = &data.activity;
    sqlx::query(
        "INSERT INTO activity_log (character_id, account_id, kind, detail, created_at)
         SELECT ch, acc, kind, detail, now() - make_interval(secs => ago)
           FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::text[], $5::int[]) AS t(ch, acc, kind, detail, ago)
          ORDER BY ago DESC",
    )
    .bind(act.iter().map(|x| x.0).collect::<Vec<_>>())
    .bind(act.iter().map(|x| x.1).collect::<Vec<_>>())
    .bind(act.iter().map(|x| x.2).collect::<Vec<_>>())
    .bind(act.iter().map(|x| x.3.clone()).collect::<Vec<_>>())
    .bind(act.iter().map(|x| x.4).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;

    let chat = &data.chat;
    sqlx::query(
        "INSERT INTO chat_message (character_id, account_id, body, sent_at)
         SELECT ch, acc, body, now() - make_interval(secs => ago)
           FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::int[]) WITH ORDINALITY AS t(ch, acc, body, ago, n)
          ORDER BY n",
    )
    .bind(chat.iter().map(|x| x.0).collect::<Vec<_>>())
    .bind(chat.iter().map(|x| x.1).collect::<Vec<_>>())
    .bind(chat.iter().map(|x| x.2.clone()).collect::<Vec<_>>())
    .bind(chat.iter().map(|x| x.3).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;

    // Explicit ids were inserted, so move the identity sequences past them.
    for sql in [
        "SELECT setval(pg_get_serial_sequence('character', 'character_id'), (SELECT max(character_id) FROM character))",
        "SELECT setval(pg_get_serial_sequence('guild', 'guild_id'), (SELECT max(guild_id) FROM guild))",
    ] {
        sqlx::query(sql).execute(&mut *tx).await?;
    }
    tx.commit().await
}

/// Entry point: generates the world, then writes it to the global primary and every realm.
///
/// **Inputs:** [`Args`], `topology.toml` and the DB environment.
/// **Output:** exit code 0 when every database was seeded.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tools::init_logging();
    let args = Args::parse();
    let topo = Topology::load_default()?;

    // Connect to every primary and wait for its sync standby, so commits can't hang.
    let global = connect(&topo.global.primary, 2)
        .await
        .context("connect global primary")?;
    wait_for_sync_standby(&global, Duration::from_secs(60))
        .await
        .context("global primary has no sync standby")?;
    let mut realm_pools = Vec::new();
    for (_, realm) in topo.realms() {
        let pool = connect(&realm.primary, 2)
            .await
            .with_context(|| format!("connect {}", realm.id))?;
        wait_for_sync_standby(&pool, Duration::from_secs(60))
            .await
            .with_context(|| format!("{} has no sync standby", realm.id))?;
        let skills: i64 = sqlx::query_scalar("SELECT count(*) FROM skill")
            .fetch_one(&pool)
            .await?;
        if skills == 0 {
            bail!("{} has no static data: run patch_static first", realm.id);
        }
        realm_pools.push((realm.id.clone(), pool));
    }

    let existing: i64 = sqlx::query_scalar("SELECT count(*) FROM account_profile")
        .fetch_one(&global)
        .await?;
    if existing > 0 && !args.reset {
        bail!("the databases already hold {existing} accounts; use --reset to re-seed");
    }
    if args.reset {
        reset_global(&global).await?;
        for (_, pool) in &realm_pools {
            reset_realm(pool).await?;
        }
        info!("reset done");
    }

    let sizes = Sizes {
        accounts: args.accounts.max(12),
        ..Sizes::default()
    };
    let world = generate(&topo, sizes, args.seed);
    let hash = hash_password(tools::DEMO_PASSWORD).map_err(anyhow::Error::msg)?;

    seed_global(&global, &world, &hash)
        .await
        .context("seed global")?;
    info!(
        accounts = world.accounts.len(),
        friendships = world.friendships.len(),
        "global seeded"
    );
    for (id, pool) in &realm_pools {
        let data = &world.realms[id];
        seed_realm(pool, data)
            .await
            .with_context(|| format!("seed {id}"))?;
        info!(
            realm = %id,
            characters = data.characters.len(),
            guilds = data.guilds.len(),
            entities = data.entities.len(),
            activity = data.activity.len(),
            chat = data.chat.len(),
            "realm seeded"
        );
    }
    Ok(())
}
