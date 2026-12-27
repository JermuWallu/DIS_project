#!/bin/bash
# Full regression run, in the order that keeps the tests from disturbing each other.
#
# Input:  none. Expects the compose stack up (and, from Task 5 on, the services, see README).
# Output: the output of each step; exit code 0 only if every step passes.
#
# Order matters: the DB integration tests run on freshly seeded data, and the infra scripts run
# late because they stop standbys, which would make concurrent DB tests hang on commit. The
# standby and failover tests are last: they stop databases themselves.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -q -- -D warnings
scripts/check_docs.sh
scripts/test_reset_realm.sh
cargo test --workspace -q
cargo run -q -p tools --bin patch_static
cargo run -q -p tools --bin seed -- --reset
cargo test --workspace -q -- --ignored --skip failover --skip the_global_standby
scripts/test_infra.sh
# These stop databases, so they run alone, after everything else: first two standbys for a moment,
# then the whole Silverpine cluster, killed and rebuilt twice, Ironhollow's once, and the global one twice.
cargo test -q -p account-service --test standby -- --ignored
cargo test -q -p game-server --test failover -- --ignored
cargo test -q -p tools --test global_failover -- --ignored
# Deletes the databases of Ironhollow and gets them back from a backup.
scripts/test_total_loss.sh ironhollow
echo "ALL TESTS PASSED"
