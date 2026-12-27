//! `backup`: works with the backups of the site it runs on, for the scripts and for emergencies. The
//! services make the daily ones by themselves, and admins use the console.
//!
//! Usage, on the machine where the backups are:
//! - `backup take <database>` – makes one; prints its id
//! - `backup list <database>` – newest first
//! - `backup show <database> <id>` – decrypts one to standard output, as SQL for `psql`
//!
//! `<database>` is a realm id or `global`. The files and the key are those of the service, see
//! `common::backup::Vault::from_env`.

use std::io::Write;

use anyhow::Context;
use clap::{Parser, Subcommand};
use common::api::BackupKind;
use common::backup::{NewBackup, Vault, back_up};
use common::topology::{Node, Topology};
use tools::orphans::writable;

/// Command-line options.
#[derive(Parser)]
#[command(about = "Backups of a realm or of the global database")]
struct Args {
    #[command(subcommand)]
    action: Action,
}

/// What to do.
#[derive(Subcommand)]
enum Action {
    /// Make a backup now and print its id.
    Take { database: String },
    /// List the backups, newest first.
    List { database: String },
    /// Print a backup as SQL.
    Show { database: String, id: String },
}

/// The nodes a database can be written on: its primary and its standby.
///
/// **Inputs:** `topo`; `database` – realm id or `global`. **Output:** both, with the table to count.
/// **Errors:** unknown database.
fn nodes<'a>(
    topo: &'a Topology,
    database: &str,
) -> anyhow::Result<(&'a Node, &'a Node, &'static str)> {
    if database == topo.global.primary.db {
        return Ok((
            &topo.global.primary,
            &topo.global.standby,
            "account_profile",
        ));
    }
    let (_, realm) = topo
        .realm(database)
        .with_context(|| format!("unknown database {database}"))?;
    Ok((&realm.primary, &realm.standby, "character"))
}

/// Entry point. **Inputs:** [`Args`] and the environment. **Output:** exit code 0 if it worked.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Standard output is for the id or the SQL, which scripts read.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let vault = Vault::from_env();
    match Args::parse().action {
        Action::Take { database } => {
            let topo = Topology::load_default()?;
            let (primary, standby, counted) = nodes(&topo, &database)?;
            let (node, _) = writable(primary, standby).await?;
            let new = NewBackup {
                database,
                kind: BackupKind::Manual,
                by: None,
                source: node.service.clone(),
                counted,
            };
            println!("{}", back_up(&vault, node, new).await?.id);
        }
        Action::List { database } => {
            for b in vault.list(&database) {
                let (kind, by) = (b.kind, b.by.unwrap_or_default());
                println!(
                    "{}  {} rows  {} bytes  {kind:?} {by}",
                    b.id, b.count, b.size
                );
            }
        }
        Action::Show { database, id } => {
            let (_, dump) = vault.open(&database, &id)?;
            std::io::stdout().write_all(dump.as_bytes())?;
        }
    }
    Ok(())
}
