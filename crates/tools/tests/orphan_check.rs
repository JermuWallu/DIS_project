//! Integration test for Task 12: `orphan_check` (Part 1 §4.1, SPEC Success Criterion 1).
//!
//! Needs the running stack and the seed: `cargo test -p tools --test orphan_check -- --ignored`

use std::process::Command;

use common::db::connect;
use common::topology::Topology;
use tools::orphans::{delete_orphans, find_orphans};

/// An account id that no sequence reaches in this prototype.
const MISSING_ACCOUNT: i64 = 900_000_000_001;

/// Runs the `orphan_check` binary.
///
/// **Inputs:** none. **Output:** `(exit code, stdout)`.
fn run_binary() -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_orphan_check"))
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// Seeded data has no orphans; a character whose account is missing in the global DB is reported
/// with its realm, the tool exits with 1 until the character is gone, and it can be deleted.
#[tokio::test]
#[ignore = "needs the running stack and seed"]
async fn reports_only_characters_without_an_account() {
    let topo = Topology::load_default().unwrap();
    let before = find_orphans(&topo).await.unwrap();
    let clean_run = run_binary();

    let realm = connect(&topo.realm("ironhollow").unwrap().1.primary, 1)
        .await
        .unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO character (account_id, name) VALUES ($1, 'Orphan Test') RETURNING character_id",
    )
    .bind(MISSING_ACCOUNT)
    .fetch_one(&realm)
    .await
    .unwrap();
    let found = find_orphans(&topo).await;
    let orphan_run = run_binary();
    // Before asserting, so a failure doesn't leave the orphan behind.
    let deleted = delete_orphans(&topo, found.as_deref().unwrap_or_default()).await;
    let left = sqlx::query("DELETE FROM character WHERE character_id = $1")
        .bind(id)
        .execute(&realm)
        .await
        .unwrap();

    assert_eq!((deleted.unwrap(), left.rows_affected()), (1, 0));
    assert!(before.is_empty(), "orphans in the seeded data: {before:?}");
    assert_eq!(clean_run.0, Some(0), "{}", clean_run.1);
    let found = found.unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (found[0].realm.as_str(), found[0].character_id),
        ("ironhollow", id)
    );
    assert_eq!(found[0].account_id, MISSING_ACCOUNT);
    assert_eq!(orphan_run.0, Some(1), "{}", orphan_run.1);
    assert!(orphan_run.1.contains("Orphan Test"), "{}", orphan_run.1);
}
