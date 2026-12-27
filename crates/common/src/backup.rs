//! Backups of a database (Part 1 §4.1: "every database is backed up daily", "backups are encrypted
//! at rest").
//!
//! `pg_dump` reads the whole database in one consistent snapshot while everybody goes on working.
//! The dump is encrypted before it touches the disk and kept by a [`Vault`]: one file per backup.
//!
//! **The file:** a first line that says what it is, a second one in JSON that describes the backup and
//! can be read without the key, and then the dump, encrypted with AES-256-GCM. The key is derived
//! from the server's `BACKUP_KEY` with Argon2 and a salt of its own for each file. The cipher also
//! covers the description, so neither the data nor what the file claims to be can be changed.
//!
//! **Restoring:** [`replace_data`] puts the rows of a dump into a running database in one
//! transaction; with a new, empty database `psql` can read the dump as it is.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use argon2::Argon2;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, PgConnection};

use crate::api::{BackupInfo, BackupKind};
use crate::error::AppError;
use crate::topology::{Network, Node, password_from_env};

/// First line of every backup file.
const MAGIC: &str = "WOAH backup 1";

/// pg_dump writes this line last, so a dump without it is not complete.
const COMPLETE: &str = "\n-- PostgreSQL database dump complete";

/// Longest time a dump may take.
const DUMP_TIMEOUT: Duration = Duration::from_secs(120);

/// Tables that keep their rows when a realm is restored: the game data that every realm has in the
/// same version, and the audit log, which nobody may change.
pub const KEPT_IN_REALMS: [&str; 5] = ["region", "realm", "skill", "entity_template", "audit_log"];

/// The second line of a backup file.
#[derive(Serialize, Deserialize)]
struct Label {
    #[serde(flatten)]
    info: BackupInfo,
    /// For the key of this file, in hex.
    salt: String,
}

/// What a new backup is about; the vault adds the rest.
#[derive(Debug, Clone)]
pub struct NewBackup {
    /// Name of the database, e.g. `silverpine`.
    pub database: String,
    pub kind: BackupKind,
    /// Nickname of the admin who asked for it.
    pub by: Option<String>,
    /// Node the data was read from.
    pub source: String,
    /// The table whose rows are counted for the list, e.g. `character`.
    pub counted: &'static str,
}

/// Where the backups of a site are kept.
#[derive(Debug, Clone)]
pub struct Vault {
    dir: PathBuf,
    passphrase: String,
    /// Daily backups to keep for each database.
    keep: usize,
}

/// A failure of the file system or the cipher, as the caller should see it.
///
/// **Inputs:** `what` – was tried; `e` – why it failed. **Output:** a 503 error.
fn trouble(what: &str, e: impl std::fmt::Display) -> AppError {
    AppError::Unavailable(format!("could not {what}: {e}"))
}

/// Bytes as hexadecimal digits. **Inputs:** `bytes`. **Output:** the text.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Seconds since 1970. **Inputs:** none. **Output:** the time.
fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

impl Vault {
    /// Creates a vault. **Inputs:** `dir` – where the files go, created when needed; `passphrase`;
    /// `keep` – daily backups per database. **Output:** the vault.
    pub fn new(dir: impl Into<PathBuf>, passphrase: &str, keep: usize) -> Vault {
        Vault {
            dir: dir.into(),
            passphrase: passphrase.to_string(),
            keep,
        }
    }

    /// The vault of this server, from `BACKUP_DIR` (default `backups`), `BACKUP_KEY` (a documented
    /// default for development) and `BACKUP_KEEP` (default 3).
    ///
    /// **Inputs:** the environment. **Output:** the vault.
    pub fn from_env() -> Vault {
        let var = |name: &str, default: &str| {
            let set = std::env::var(name).ok().filter(|v| !v.trim().is_empty());
            set.unwrap_or_else(|| default.to_string())
        };
        let keep = var("BACKUP_KEEP", "3").parse().unwrap_or(3);
        Vault::new(
            var("BACKUP_DIR", "backups"),
            &var("BACKUP_KEY", "woah_dev_backup"),
            keep,
        )
    }

    /// Where the backups of a database are. **Inputs:** `database`. **Output:** the folder.
    pub fn folder(&self, database: &str) -> PathBuf {
        self.dir.join(database)
    }

    /// The file of a backup. **Inputs:** `database`, `id`. **Output:** its path.
    /// **Errors:** 404 if the id can't be one, so a request can't name any other file.
    fn path(&self, database: &str, id: &str) -> Result<PathBuf, AppError> {
        let plain = |s: &str| {
            let ok = |c: char| c.is_ascii_alphanumeric() || c == '-';
            !s.is_empty() && s.chars().all(ok)
        };
        if plain(database) && plain(id) {
            Ok(self.folder(database).join(format!("{id}.bak")))
        } else {
            Err(AppError::NotFound(format!("there is no backup {id}")))
        }
    }

    /// The key for one file. **Inputs:** `salt`. **Output:** the key.
    /// **Errors:** only if there is no memory for deriving it.
    fn key(&self, salt: &[u8]) -> Result<LessSafeKey, AppError> {
        let mut key = [0; 32];
        Argon2::default()
            .hash_password_into(self.passphrase.as_bytes(), salt, &mut key)
            .map_err(|e| trouble("derive the key", e))?;
        let key = UnboundKey::new(&AES_256_GCM, &key).map_err(|e| trouble("use the key", e))?;
        Ok(LessSafeKey::new(key))
    }

    /// The backups of a database, newest first. A file that isn't one is left out.
    ///
    /// **Inputs:** `database`. **Output:** their descriptions.
    pub fn list(&self, database: &str) -> Vec<BackupInfo> {
        let Ok(dir) = std::fs::read_dir(self.folder(database)) else {
            return Vec::new();
        };
        let files = dir.flatten().map(|e| e.path());
        let mut all: Vec<BackupInfo> = files
            .filter(|p| p.extension().is_some_and(|e| e == "bak"))
            .filter_map(|p| {
                let label = read_label(&p);
                if label.is_none() {
                    tracing::warn!(file = %p.display(), "not a backup of this version");
                }
                label.map(|(l, ..)| l.info)
            })
            .collect();
        all.sort_by(|a, b| (b.taken, &b.id).cmp(&(a.taken, &a.id)));
        all
    }

    /// Encrypts a dump and keeps it. Daily backups beyond the number to keep are deleted, but only
    /// after the new one is safely on the disk.
    ///
    /// **Inputs:** `new`; `dump`. **Output:** the description.
    /// **Errors:** 503 if the dump isn't complete or the file can't be written; nothing is deleted
    /// then, and no half file stays.
    pub fn store(&self, new: NewBackup, dump: &str) -> Result<BackupInfo, AppError> {
        if !dump.contains(COMPLETE) {
            return Err(trouble("make the backup", "the dump is not complete"));
        }
        let mut random = [0; 32];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|e| trouble("make a key", e))?;
        let (salt, rest) = random.split_at(16);
        let nonce: [u8; 12] = rest[..12].try_into().expect("12 bytes");
        let mut info = BackupInfo {
            // Unique also for two in the same second.
            id: format!("{}-{}", now(), hex(&rest[12..])),
            database: new.database,
            taken: now(),
            kind: new.kind,
            by: new.by,
            source: new.source,
            count: blocks(dump)
                .find(|b| b.table == new.counted)
                .map_or(0, |b| b.rows.lines().count() as i64),
            size: 0,
        };
        let label = Label {
            info: info.clone(),
            salt: hex(salt),
        };
        let label = serde_json::to_string(&label).map_err(|e| trouble("describe it", e))?;
        let head = format!("{MAGIC}\n{label}\n");
        let mut body = dump.as_bytes().to_vec();
        self.key(salt)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(head.as_bytes()),
                &mut body,
            )
            .map_err(|e| trouble("encrypt the backup", e))?;

        let path = self.path(&info.database, &info.id)?;
        let part = path.with_extension("part");
        let write = || -> std::io::Result<u64> {
            std::fs::create_dir_all(path.parent().expect("inside the vault"))?;
            let mut file = std::fs::File::create(&part)?;
            for bytes in [head.as_bytes(), &nonce, &body] {
                file.write_all(bytes)?;
            }
            file.sync_all()?;
            std::fs::rename(&part, &path)?;
            Ok(path.metadata()?.len())
        };
        info.size = write().map_err(|e| {
            let _ = std::fs::remove_file(&part);
            trouble("write the backup", e)
        })?;
        self.prune(&info.database);
        Ok(info)
    }

    /// Deletes the oldest daily backups until as many are left as should be. Those made by hand
    /// don't count and stay.
    ///
    /// **Inputs:** `database`. **Output:** none; a file that can't be deleted is reported.
    fn prune(&self, database: &str) {
        let all = self.list(database).into_iter();
        for old in all.filter(|b| b.kind == BackupKind::Daily).skip(self.keep) {
            if let Err(e) = self.remove(database, &old.id) {
                tracing::warn!(id = %old.id, error = %e, "old backup not deleted");
            }
        }
    }

    /// Reads a backup back.
    ///
    /// **Inputs:** `database` – must be the one it was made of; `id`.
    /// **Output:** the description and the dump.
    /// **Errors:** 404 no such backup; 422 damaged, made with another key, or of another database.
    pub fn open(&self, database: &str, id: &str) -> Result<(BackupInfo, String), AppError> {
        let path = self.path(database, id)?;
        if !path.is_file() {
            return Err(AppError::NotFound(format!("there is no backup {id}")));
        }
        self.open_file(&path, database)
    }

    /// Reads a backup from any file, e.g. one that was copied from another machine.
    ///
    /// **Inputs:** `path`; `database` – as in [`Vault::open`]. **Output/Errors:** as there.
    pub fn open_file(&self, path: &Path, database: &str) -> Result<(BackupInfo, String), AppError> {
        let refuse = |why: &str| AppError::Rejected(format!("this backup can't be used: {why}"));
        let (label, head, sealed) =
            read_label(path).ok_or_else(|| refuse("it isn't a backup of this version"))?;
        if label.info.database != database {
            let of = &label.info.database;
            return Err(refuse(&format!("it is one of {of}, not of {database}")));
        }
        let damaged = || refuse("it is damaged, or was made with another key");
        let salt: Option<Vec<u8>> = (0..label.salt.len() / 2)
            .map(|i| u8::from_str_radix(label.salt.get(2 * i..2 * i + 2)?, 16).ok())
            .collect();
        let (nonce, body) = sealed.split_at_checked(12).ok_or_else(damaged)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| damaged())?;
        let mut body = body.to_vec();
        let dump = self
            .key(&salt.ok_or_else(damaged)?)
            .map_err(|_| damaged())?
            .open_in_place(nonce, Aad::from(head.as_bytes()), &mut body)
            .map_err(|_| damaged())?;
        let dump = String::from_utf8(dump.to_vec()).map_err(|_| damaged())?;
        Ok((label.info, dump))
    }

    /// Deletes a backup. **Inputs:** `database`, `id`. **Output:** none.
    /// **Errors:** 404 no such backup; 503 it can't be deleted.
    pub fn remove(&self, database: &str, id: &str) -> Result<(), AppError> {
        std::fs::remove_file(self.path(database, id)?).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AppError::NotFound(format!("there is no backup {id}")),
            _ => trouble("delete the backup", e),
        })
    }

    /// Whether it is time for the next daily backup.
    ///
    /// **Inputs:** `database`; `every` – the interval. **Output:** `true` if the newest daily one is
    /// at least that old, or there is none.
    pub fn is_due(&self, database: &str, every: Duration) -> bool {
        let all = self.list(database).into_iter();
        let newest = all.filter(|b| b.kind == BackupKind::Daily).map(|b| b.taken);
        newest
            .max()
            .is_none_or(|t| now() - t >= every.as_secs() as i64)
    }
}

/// Reads the first two lines of a backup file.
///
/// **Inputs:** `path`. **Output:** the label with the size of the file, both lines as they are, and
/// what follows; `None` if this isn't a backup.
fn read_label(path: &Path) -> Option<(Label, String, Vec<u8>)> {
    let mut bytes = std::fs::read(path).ok()?;
    let first = MAGIC.len() + 1;
    if bytes.get(..first)? != format!("{MAGIC}\n").as_bytes() {
        return None;
    }
    let end = first + bytes[first..].iter().position(|b| *b == b'\n')? + 1;
    let size = bytes.len() as u64;
    let sealed = bytes.split_off(end);
    let head = String::from_utf8(bytes).ok()?;
    let mut label: Label = serde_json::from_str(&head[first..]).ok()?;
    label.info.size = size;
    Some((label, head, sealed))
}

/// How to run a PostgreSQL client program: the one that is installed, or else the one in the image of
/// the databases (`scripts/pg_client.sh`, on a developer's computer).
///
/// **Inputs:** `name` – e.g. `pg_dump`. **Output:** the command without arguments.
fn client_program(name: &str) -> tokio::process::Command {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let installed = std::env::split_paths(&path).any(|dir| dir.join(name).is_file());
    let here = std::env::current_dir().unwrap_or_default();
    let script = here.ancestors().map(|d| d.join("scripts/pg_client.sh"));
    match script.into_iter().find(|s| !installed && s.is_file()) {
        Some(script) => {
            let mut command = tokio::process::Command::new(script);
            command.arg(name);
            command
        }
        None => tokio::process::Command::new(name),
    }
}

/// Reads all rows of a database with `pg_dump`: one consistent snapshot, however long it takes.
///
/// **Inputs:** `node` – where to read; a standby or replica will do. **Output:** the dump as SQL.
/// **Errors:** 503 if `pg_dump` fails or takes too long.
pub async fn dump(node: &Node) -> Result<String, AppError> {
    let net = Network::from_env();
    let (host, port) = node.address(&net);
    let mut command = client_program("pg_dump");
    command
        .args(["--data-only", "--disable-triggers", "--username=postgres"])
        .arg(format!("--host={host}"))
        .arg(format!("--port={port}"))
        .arg(&node.db)
        .env("PGPASSWORD", password_from_env())
        .env("PGCONNECT_TIMEOUT", "3")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let run = tokio::time::timeout(DUMP_TIMEOUT, command.output()).await;
    let out = run
        .map_err(|_| trouble("read the database", "pg_dump took too long"))?
        .map_err(|e| trouble("run pg_dump", e))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let why = why.lines().last().unwrap_or("no message");
        return Err(trouble("read the database", why));
    }
    String::from_utf8(out.stdout).map_err(|e| trouble("read the dump", e))
}

/// Reads a database and keeps the backup.
///
/// **Inputs:** `vault`; `node` – where to read; `new` – what it is about.
/// **Output:** its description. **Errors:** 503 if it can't be read, or the file not be written.
pub async fn back_up(vault: &Vault, node: &Node, new: NewBackup) -> Result<BackupInfo, AppError> {
    let text = dump(node).await?;
    let vault = vault.clone();
    // Deriving the key and writing the file would hold up everybody else on this thread.
    let info = tokio::task::spawn_blocking(move || vault.store(new, &text))
        .await
        .map_err(|e| trouble("keep the backup", e))??;
    tracing::info!(database = %info.database, id = %info.id, source = %info.source, bytes = info.size, kind = ?info.kind, "backup made");
    Ok(info)
}

/// The rows of one table in a dump.
#[derive(Debug, PartialEq, Eq)]
struct Block<'a> {
    table: &'a str,
    /// `COPY … FROM stdin`
    statement: &'a str,
    /// One line per row.
    rows: &'a str,
}

/// Finds the rows in a dump. **Inputs:** `dump` – from [`dump`]. **Output:** a block per table.
fn blocks(dump: &str) -> impl Iterator<Item = Block<'_>> {
    let mut rest = dump;
    std::iter::from_fn(move || {
        loop {
            // A row can't begin like this: rows are only read as part of their block.
            let start = if rest.starts_with("COPY ") {
                0
            } else {
                rest.find("\nCOPY ")? + 1
            };
            let (line, after) = rest[start..].split_once('\n')?;
            rest = after;
            let Some(statement) = line.strip_suffix(';') else {
                continue;
            };
            let name = statement.strip_prefix("COPY public.")?.split(' ').next()?;
            // The end is a line of its own; in a value a backslash is always written twice.
            let end = if rest.starts_with("\\.") {
                0
            } else {
                rest.find("\n\\.")? + 1
            };
            let rows = &rest[..end];
            rest = &rest[end..];
            return Some(Block {
                table: name.trim_matches('"'),
                statement,
                rows,
            });
        }
    })
}

/// The tables of a database whose rows a restore replaces.
///
/// **Inputs:** `db`; `kept` – the others. **Output:** their names. **Errors:** database errors.
async fn replaced_tables(db: &mut PgConnection, kept: &[&str]) -> Result<Vec<String>, AppError> {
    let mut tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY 1",
    )
    .fetch_all(db)
    .await?;
    tables.retain(|t| !kept.contains(&t.as_str()));
    Ok(tables)
}

/// Table names for a statement. **Inputs:** `tables`. **Output:** quoted, with commas.
fn listed(tables: &[String]) -> String {
    let quoted: Vec<String> = tables.iter().map(|t| format!("public.\"{t}\"")).collect();
    quoted.join(", ")
}

/// Keeps everybody else away from the rows a restore replaces, until the transaction ends. Waits for
/// those who are using them.
///
/// **Inputs:** `db` – inside a transaction; `kept` – as in [`replace_data`]. **Output:** none.
/// **Errors:** database errors, e.g. after waiting for longer than `lock_timeout`.
pub async fn lock_data(db: &mut PgConnection, kept: &[&str]) -> Result<(), AppError> {
    let tables = listed(&replaced_tables(db, kept).await?);
    let lock = format!("LOCK TABLE {tables} IN ACCESS EXCLUSIVE MODE");
    sqlx::query(AssertSqlSafe(lock)).execute(db).await?;
    Ok(())
}

/// Replaces the rows of a database by those of a dump, inside the caller's transaction, so nobody
/// sees anything in between. The numbers for new rows go on from where they are and don't go back.
///
/// **Inputs:** `db` – inside a transaction, as a superuser; `dump`; `kept` – tables that are left as
/// they are. **Output:** none.
/// **Errors:** 422 the dump doesn't fit the tables, e.g. because it is from another version; database
/// errors. The transaction can only be rolled back then.
pub async fn replace_data(
    db: &mut PgConnection,
    dump: &str,
    kept: &[&str],
) -> Result<(), AppError> {
    let old = replaced_tables(db, kept).await?;
    let new: Vec<Block> = blocks(dump).filter(|b| !kept.contains(&b.table)).collect();
    if new.len() != old.len() || !new.iter().all(|b| old.iter().any(|t| *t == b.table)) {
        return Err(AppError::Rejected(
            "this backup is from a version with other tables".into(),
        ));
    }
    // The dump is consistent, so foreign keys need no check row by row, whatever the order.
    let empty = format!("TRUNCATE {}", listed(&old));
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *db)
        .await?;
    sqlx::query(AssertSqlSafe(empty)).execute(&mut *db).await?;
    for block in new {
        let mut copy = db.copy_in_raw(block.statement).await?;
        copy.send(block.rows.as_bytes()).await?;
        copy.finish().await.map_err(|e| match &e {
            sqlx::Error::Database(d) => AppError::Rejected(format!("the backup doesn't fit: {d}")),
            _ => AppError::Db(e),
        })?;
    }
    sqlx::query("SET LOCAL session_replication_role = origin")
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dump as `pg_dump` writes it, with two characters. **Inputs:** none. **Output:** the text.
    fn small_dump() -> String {
        [
            "--",
            "-- PostgreSQL database dump",
            "--",
            "COPY public.\"character\" (character_id, name) FROM stdin;",
            "1\tAria",
            "2\tCOPY \\\\. (that) FROM stdin;",
            "\\.",
            "",
            "COPY public.guild (guild_id, name) FROM stdin;",
            "\\.",
            "",
            "-- PostgreSQL database dump complete",
            "--",
            "",
        ]
        .join("\n")
    }

    /// An empty vault in a folder of its own. **Inputs:** `name` – of the test. **Output:** the vault.
    fn vault(name: &str) -> Vault {
        let dir = std::env::temp_dir().join(format!("woah-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Vault::new(dir, "secret", 3)
    }

    /// A backup of Silverpine. **Inputs:** `kind`. **Output:** its description.
    fn new(kind: BackupKind) -> NewBackup {
        NewBackup {
            database: "silverpine".into(),
            kind,
            by: Some("Rowan".into()),
            source: "silverpine-replica".into(),
            counted: "character",
        }
    }

    /// What is stored comes back, with a description that can be read without the key. The rows can't
    /// be read from the file.
    #[test]
    fn stored_and_opened() {
        let v = vault("open");
        assert!(v.list("silverpine").is_empty());
        let info = v.store(new(BackupKind::Manual), &small_dump()).unwrap();
        assert_eq!((info.count, info.by.as_deref()), (2, Some("Rowan")));
        assert_eq!(v.list("silverpine"), std::slice::from_ref(&info));
        assert_eq!(v.open("silverpine", &info.id).unwrap().1, small_dump());
        let file = std::fs::read(v.path("silverpine", &info.id).unwrap()).unwrap();
        assert_eq!(file.len() as u64, info.size);
        let find = |text: &str| file.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(find("silverpine-replica") && !find("Aria"));
        v.remove("silverpine", &info.id).unwrap();
        assert!(v.list("silverpine").is_empty());
        let gone = v.open("silverpine", &info.id).unwrap_err();
        assert!(matches!(gone, AppError::NotFound(_)), "{gone}");
    }

    /// A backup of another realm, one made with another key, and one in which a single bit has
    /// changed are refused, also when only the description was changed.
    #[test]
    fn wrong_or_damaged_ones_are_refused() {
        let v = vault("damaged");
        let info = v.store(new(BackupKind::Manual), &small_dump()).unwrap();
        let path = v.path("silverpine", &info.id).unwrap();
        let refused = |v: &Vault, database: &str, why: &str| {
            let e = v.open_file(&path, database).unwrap_err();
            assert!(matches!(e, AppError::Rejected(_)), "{e}");
            assert!(e.to_string().contains(why), "{e}");
        };
        refused(&v, "ironhollow", "one of silverpine");
        refused(&Vault::new(&v.dir, "guess", 3), "silverpine", "another key");
        let good = std::fs::read(&path).unwrap();
        let text = |t: &str| {
            good.windows(t.len())
                .position(|w| w == t.as_bytes())
                .unwrap()
        };
        for at in [good.len() - 1, good.len() / 2, text("Rowan")] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            std::fs::write(&path, bad).unwrap();
            refused(&v, "silverpine", "damaged");
        }
        std::fs::write(&path, &good[..20]).unwrap();
        refused(&v, "silverpine", "isn't a backup");
        assert!(v.list("silverpine").is_empty(), "left out of the list");
    }

    /// The three newest daily backups stay. Those made by hand are never deleted, and a dump that
    /// isn't complete changes nothing.
    #[test]
    fn three_daily_ones_are_kept() {
        let v = vault("keep");
        let by_hand = v.store(new(BackupKind::Manual), &small_dump()).unwrap();
        let kept = |v: &Vault, kind| -> Vec<String> {
            let all = v.list("silverpine").into_iter();
            all.filter(|b| b.kind == kind).map(|b| b.id).collect()
        };
        let mut daily = Vec::new();
        for i in 0..5 {
            let id = v.store(new(BackupKind::Daily), &small_dump()).unwrap().id;
            daily.push(id.clone());
            // As if it had been made on another day.
            age(&v, &id, 86_400 * (5 - i));
        }
        v.prune("silverpine");
        daily.reverse();
        assert_eq!(kept(&v, BackupKind::Daily), daily[..3]);
        assert_eq!(kept(&v, BackupKind::Manual), [by_hand.id]);
        let half = small_dump().replace("dump complete", "dump");
        assert!(v.store(new(BackupKind::Daily), &half).is_err());
        assert_eq!(kept(&v, BackupKind::Daily), daily[..3]);
        let files = std::fs::read_dir(v.dir.join("silverpine")).unwrap().count();
        assert_eq!(files, 4, "no half files");
    }

    /// Makes a backup older. Its data can't be opened any more. **Inputs:** `v`, `id`, `seconds`.
    /// **Output:** none.
    fn age(v: &Vault, id: &str, seconds: i64) {
        let path = v.path("silverpine", id).unwrap();
        let (mut label, _, sealed) = read_label(&path).unwrap();
        label.info.taken -= seconds;
        let head = format!("{MAGIC}\n{}\n", serde_json::to_string(&label).unwrap());
        std::fs::write(&path, [head.as_bytes(), &sealed].concat()).unwrap();
    }

    /// The next daily backup is due a day after the last daily one, whatever is made by hand.
    #[test]
    fn once_a_day() {
        let v = vault("due");
        let day = Duration::from_secs(86_400);
        assert!(v.is_due("silverpine", day), "none yet");
        v.store(new(BackupKind::Manual), &small_dump()).unwrap();
        assert!(v.is_due("silverpine", day));
        let id = v.store(new(BackupKind::Daily), &small_dump()).unwrap().id;
        assert!(!v.is_due("silverpine", day));
        age(&v, &id, 86_390);
        assert!(!v.is_due("silverpine", day));
        age(&v, &id, 20);
        assert!(v.is_due("silverpine", day));
    }

    /// Requests can only name backups, not other files.
    #[test]
    fn ids_are_no_paths() {
        let v = vault("path");
        for id in ["", "..", "../silverpine/1", "a/b", "a.bak", "x\0"] {
            let e = v.open("silverpine", id).unwrap_err();
            assert!(matches!(e, AppError::NotFound(_)), "{id:?}: {e}");
        }
    }

    /// The rows of every table are found, also when a value looks like the beginning or the end of a
    /// block.
    #[test]
    fn rows_are_found_in_a_dump() {
        let dump = small_dump();
        let all: Vec<Block> = blocks(&dump).collect();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].table, all[0].rows.lines().count()),
            ("character", 2)
        );
        assert!(
            all[0]
                .statement
                .ends_with("(character_id, name) FROM stdin")
        );
        assert_eq!((all[1].table, all[1].rows), ("guild", ""));
    }
}
