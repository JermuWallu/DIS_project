#!/bin/bash
# Rebuilds a realm's cluster (primary, synchronous standby, asynchronous replica) after a
# failover, keeping its data:
#   1. make the promoted standby (or the primary if there was no failover) read-only, so that
#      nothing can be saved and then lost, and dump the realm's data from it;
#   2. remove the three containers and their volumes;
#   3. start a fresh primary (schema + replication setup from the init scripts) and restore the
#      data into it, committing locally because no standby exists yet;
#   4. start the standby and replica, which clone the restored primary.
# The game server switches back to the primary by itself once the standby follows it again.
# People can walk meanwhile; training, trades and chat fail with a message until then.
#
# The dump is deleted only when it has been restored. If a step fails after the old databases are
# gone, the script prints where the dump is and how to go on with it.
#
# Input:  realm id, e.g. `scripts/reset_realm.sh silverpine`; optionally the data to use instead of
#         what is in the databases now, which are not even read: a dump that an earlier run has kept,
#         or the id of a backup. So a realm can be rebuilt when all three of its databases are gone.
#         The ids are in the admins' console, or: docker compose exec game-server-eu backup list <realm>
# Output: a healthy realm cluster; the replication table of the new primary is printed.
set -euo pipefail
cd "$(dirname "$0")/.."

realm="${1:?usage: scripts/reset_realm.sh <realm> [kept dump | backup id]}"
db="$realm" p="${realm}-primary" s="${realm}-standby"
followers=("$s" "${realm}-replica") keeper='^game-server-'
again="scripts/reset_realm.sh ${realm}" kept="${2:-}"
source scripts/rebuild_lib.sh
