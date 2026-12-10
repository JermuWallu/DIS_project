#!/bin/bash
# Full regression run, in the order that keeps the tests from disturbing each other.
#
# Input:  none. Expects the compose stack up (and, from Task 5 on, the services, see README).
# Output: the output of each step; exit code 0 only if every step passes.
#
# Order matters: the DB integration tests run on freshly seeded data, and the infra scripts run
# last because they stop standbys, which would make concurrent DB tests hang on commit.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -q -- -D warnings
scripts/check_docs.sh
cargo test --workspace -q
cargo run -q -p tools --bin patch_static
cargo run -q -p tools --bin seed -- --reset
cargo test --workspace -q -- --ignored
scripts/test_infra.sh
echo "ALL TESTS PASSED"
