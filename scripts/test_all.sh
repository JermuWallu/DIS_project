#!/bin/bash
# Full regression run, in the order that keeps the tests from disturbing each other.
#
# Input:  none. Expects the compose stack up (and, from Task 5 on, the services, see README).
# Output: the output of each step; exit code 0 only if every step passes.
#
# Order matters: the DB integration tests run on freshly seeded data, and the infra scripts run
# late because they stop standbys, which would make concurrent DB tests hang on commit. The
# failover test is last: it kills and rebuilds a realm cluster.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -q -- -D warnings
scripts/check_docs.sh
cargo test --workspace -q
cargo run -q -p tools --bin patch_static
cargo run -q -p tools --bin seed -- --reset
cargo test --workspace -q -- --ignored --skip failover
scripts/test_infra.sh
# Kills and rebuilds the Silverpine cluster twice, so it runs alone, after everything else.
cargo test -q -p game-server --test failover -- --ignored
echo "ALL TESTS PASSED"
