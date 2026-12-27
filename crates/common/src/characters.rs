//! Deleting an account's characters on one realm, for an account deletion and for a restored backup
//! that still holds characters of accounts that are gone.

use sqlx::PgConnection;

/// Deletes the characters of some accounts. A guild that loses its leader gets a new one: the
/// longest-serving Warden, or else the longest-serving member. A guild that loses everybody goes too.
///
/// **Inputs:** `conn` – realm, inside a transaction; `accounts`. **Output:** how many characters.
/// **Errors:** database errors.
pub async fn delete_characters(
    conn: &mut PgConnection,
    accounts: &[i64],
) -> Result<i64, sqlx::Error> {
    // Locked first, like every change of a guild (game server, `guild.rs`), also those that only have
    // an invitation from or to these characters: somebody may be answering it right now.
    let guilds: Vec<i64> = sqlx::query_scalar(
        "SELECT guild_id FROM guild WHERE guild_id IN (
             SELECT m.guild_id FROM guild_member m JOIN character c USING (character_id)
              WHERE c.account_id = ANY($1)
             UNION
             SELECT i.guild_id FROM guild_invite i
               JOIN character c ON c.character_id IN (i.character_id, i.invited_by)
              WHERE c.account_id = ANY($1))
          ORDER BY guild_id FOR UPDATE",
    )
    .bind(accounts)
    .fetch_all(&mut *conn)
    .await?;
    // Cascades to every row derived from a character.
    let deleted = sqlx::query("DELETE FROM character WHERE account_id = ANY($1)")
        .bind(accounts)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE guild_member m SET rank = 'leader'
           FROM (SELECT DISTINCT ON (guild_id) guild_id, character_id FROM guild_member
                  WHERE guild_id = ANY($1)
                  ORDER BY guild_id, rank = 'warden' DESC, joined_at, character_id) heir
          WHERE m.guild_id = heir.guild_id AND m.character_id = heir.character_id
            AND NOT EXISTS (SELECT FROM guild_member l
                             WHERE l.guild_id = m.guild_id AND l.rank = 'leader')",
    )
    .bind(&guilds)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM guild g
          WHERE NOT EXISTS (SELECT FROM guild_member m WHERE m.guild_id = g.guild_id)",
    )
    .execute(conn)
    .await?;
    Ok(deleted.rows_affected() as i64)
}
