#!/bin/bash
# Simulates a crash of a realm's primary database (`docker compose kill`). The game server of the
# realm's region notices within a few seconds, promotes the synchronous standby and carries on.
#
# Input:  realm id, e.g. `scripts/fail_realm.sh silverpine`
# Output: the primary container is stopped. Undo with `scripts/reset_realm.sh <realm>`.
set -euo pipefail
cd "$(dirname "$0")/.."

realm="${1:?usage: scripts/fail_realm.sh <realm>}"
docker compose kill "${realm}-primary"
echo "${realm}-primary killed at $(date +%T); the game server will promote ${realm}-standby"
