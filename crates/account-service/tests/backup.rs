//! Integration test for Task 49: the global database is backed up once a day.
//! Run: `cargo test -p account-service --test backup -- --ignored` (needs the stack + seed).

mod support;

use std::time::Duration;

use account_service::backup::make_if_due;
use common::api::BackupKind;
use common::backup::Vault;
use support::start;

/// The backup holds every account with both of its parts, and the next one is made a day later.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the running stack"]
async fn the_global_database_is_backed_up_once_a_day() {
    let h = start().await;
    let (nick, email, _) = h.signup().await;
    let dir = std::env::temp_dir().join(support::unique_nick("vault"));
    let vault = Vault::new(dir, "test", 3);
    let node = &h.topo.global.primary;
    let day = Duration::from_secs(86_400);
    let made = make_if_due(&vault, node, day).await.unwrap().unwrap();
    assert_eq!(
        (made.database.as_str(), made.kind),
        ("global", BackupKind::Daily)
    );
    assert!(made.count >= 2_000, "{}", made.count);
    let dump = vault.open("global", &made.id).unwrap().1;
    for part in [&nick, &email, "$argon2id$", "COPY public.friendship "] {
        assert!(dump.contains(part), "{part}");
    }
    assert_eq!(make_if_due(&vault, node, day).await.unwrap(), None);
    assert!(
        make_if_due(&vault, node, Duration::ZERO)
            .await
            .unwrap()
            .is_some()
    );
}
