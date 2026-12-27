#!/bin/bash
# Rebuilds the global database (primary and synchronous standby) after a failover, keeping its data,
# in the same steps as reset_realm.sh. Meanwhile nobody can sign up, and staff can't change accounts;
# people who are playing play on.
#
# Afterwards the services switch back to the primary by themselves, and the game servers copy the
# profiles to their regions again: friends and leaderboard are empty for a second or two.
#
# Input:  optionally the data to use instead of what is in the databases now, which are not even read:
#         a dump that an earlier run has kept, or the id of a backup
#         (docker compose exec account-service backup list global). Accounts that are newer than the
#         backup are gone then; their characters are found and removed with `orphan_check --delete`.
# Output: a healthy global cluster; the replication table of the new primary is printed.
set -euo pipefail
cd "$(dirname "$0")/.."

db=global p=global-primary s=global-standby
followers=("$s") keeper='^account-service$'
again="scripts/reset_global.sh" kept="${1:-}"
source scripts/rebuild_lib.sh
