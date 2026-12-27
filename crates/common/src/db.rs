//! Database helpers shared by services and tools: pools, replication checks, static-data checksums.

use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

use crate::topology::Node;

/// Opens a connection pool to a node.
///
/// **Inputs:** `node` – the node to connect to (URL from [`Node::url_from_env`]);
/// `max_connections` – pool size.
/// **Output:** a connected [`PgPool`].
/// **Errors:** the sqlx error if no connection can be made within 5 seconds.
pub async fn connect(node: &Node, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&node.url_from_env())
        .await
}

/// Opens a pool that connects on first use, so a service can start while a node is down.
///
/// **Inputs:** `node`, `max_connections` – as in [`connect`].
/// **Output:** a lazy [`PgPool`]. **Errors:** only for a malformed URL.
pub fn connect_lazy(node: &Node, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(3))
        .connect_lazy(&node.url_from_env())
}

/// Waits until a primary reports a synchronous standby that is streaming.
///
/// Writes on a primary with `synchronous_standby_names` set hang while no sync standby is
/// connected, so the seed and services check this first (plan Risks).
///
/// **Inputs:** `pool` – pool on a primary; `timeout` – how long to wait.
/// **Output:** the `application_name` of the sync standby.
/// **Errors:** [`sqlx::Error::PoolTimedOut`] if none appeared in time, or a query error.
pub async fn wait_for_sync_standby(
    pool: &PgPool,
    timeout: Duration,
) -> Result<String, sqlx::Error> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let name: Option<String> = sqlx::query_scalar(
            "SELECT application_name FROM pg_stat_replication
              WHERE sync_state = 'sync' AND state = 'streaming' LIMIT 1",
        )
        .fetch_optional(pool)
        .await?;
        if let Some(name) = name {
            return Ok(name);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(sqlx::Error::PoolTimedOut);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Escapes `%`, `_` and `\` so user input matches literally in `LIKE`.
///
/// **Inputs:** `s`. **Output:** the escaped text.
pub fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Computes an md5 checksum over the static tables of a realm DB (region, realm, skill,
/// entity_template), used to prove that every realm holds an identical copy.
///
/// **Inputs:** `pool` – pool on a realm node.
/// **Output:** a hex md5 string; equal strings mean equal static data.
/// **Errors:** query errors.
pub async fn static_checksum(pool: &PgPool) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT md5(
            coalesce((SELECT string_agg(concat_ws('|', region_id, name), ';' ORDER BY region_id) FROM region), '') || '#' ||
            coalesce((SELECT string_agg(concat_ws('|', realm_id, region_id, name, kind), ';' ORDER BY realm_id) FROM realm), '') || '#' ||
            coalesce((SELECT string_agg(concat_ws('|', skill_id, name), ';' ORDER BY skill_id) FROM skill), '') || '#' ||
            coalesce((SELECT string_agg(concat_ws('|', template_id, name, kind, base_level), ';' ORDER BY template_id) FROM entity_template), ''))",
    )
    .fetch_one(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LIKE wildcards in a name are matched literally.
    #[test]
    fn like_escaping() {
        assert_eq!(escape_like("Mod_Eira%"), "Mod\\_Eira\\%");
    }
}
