//! Finds characters whose account no longer exists (Part 1 §4.1).
//!
//! `character.account_id` points at the global DB, so PostgreSQL can't enforce it as a foreign
//! key across databases. The game server checks it when a character is created; this check finds
//! rows that slipped through later, for example after a partial restore.

use std::collections::HashSet;

use anyhow::{Context, bail};
use common::characters::delete_characters;
use common::db::connect;
use common::topology::{Node, Topology};
use sqlx::PgPool;

/// A character that refers to an account missing from the global DB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Orphan {
    pub realm: String,
    pub character_id: i64,
    pub name: String,
    pub account_id: i64,
}

/// Connects to the node that accepts writes: the standby if it was promoted (it then has the newest
/// data), otherwise the primary.
///
/// **Inputs:** `primary`, `standby` – of a realm or of the global database.
/// **Output:** that node and a pool on it. **Errors:** when neither is reachable and writable.
pub async fn writable<'a>(
    primary: &'a Node,
    standby: &'a Node,
) -> anyhow::Result<(&'a Node, PgPool)> {
    for node in [standby, primary] {
        let Ok(pool) = connect(node, 1).await else {
            continue;
        };
        let in_recovery: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
            .fetch_one(&pool)
            .await?;
        if !in_recovery {
            return Ok((node, pool));
        }
    }
    bail!("no writable database for {}", primary.db)
}

/// Compares the characters of every realm with the accounts in the global DB.
///
/// Each realm is read before the global DB, so a character created during the check always finds
/// its account. An account deleted in between can be reported once; the next run clears it.
///
/// **Inputs:** `topo` – the topology.
/// **Output:** every orphaned character, by realm and character id (empty when all is well).
/// **Errors:** when a realm or the global primary can't be read; the check is then incomplete.
pub async fn find_orphans(topo: &Topology) -> anyhow::Result<Vec<Orphan>> {
    let (_, global) = writable(&topo.global.primary, &topo.global.standby)
        .await
        .context("connect to the global primary")?;
    let mut orphans = Vec::new();
    for (_, realm) in topo.realms() {
        let characters: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT character_id, name, account_id FROM character ORDER BY character_id",
        )
        .fetch_all(&writable(&realm.primary, &realm.standby).await?.1)
        .await?;
        let accounts: Vec<i64> = characters.iter().map(|c| c.2).collect();
        let missing: HashSet<i64> = sqlx::query_scalar(
            "SELECT DISTINCT id FROM UNNEST($1::bigint[]) AS id
              WHERE NOT EXISTS (SELECT 1 FROM account_profile p WHERE p.account_id = id)",
        )
        .bind(&accounts)
        .fetch_all(&global)
        .await?
        .into_iter()
        .collect();
        orphans.extend(
            characters
                .into_iter()
                .filter(|(_, _, account)| missing.contains(account))
                .map(|(character_id, name, account_id)| Orphan {
                    realm: realm.id.clone(),
                    character_id,
                    name,
                    account_id,
                }),
        );
    }
    Ok(orphans)
}

/// Deletes orphaned characters; a guild that loses its leader gets a new one.
///
/// **Inputs:** `topo`; `orphans` – from [`find_orphans`]. **Output:** how many were deleted.
/// **Errors:** when a realm can't be written; realms before it are done then.
pub async fn delete_orphans(topo: &Topology, orphans: &[Orphan]) -> anyhow::Result<i64> {
    let mut deleted = 0;
    for (_, realm) in topo.realms() {
        let here = orphans.iter().filter(|o| o.realm == realm.id);
        let mut accounts: Vec<i64> = here.map(|o| o.account_id).collect();
        accounts.sort_unstable();
        accounts.dedup();
        if accounts.is_empty() {
            continue;
        }
        let (_, pool) = writable(&realm.primary, &realm.standby).await?;
        let mut tx = pool.begin().await?;
        deleted += delete_characters(&mut tx, &accounts).await?;
        tx.commit().await?;
    }
    Ok(deleted)
}
