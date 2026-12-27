#!/bin/bash
# Simulates a crash of the global primary database (`docker compose kill`). The account service
# notices within a few seconds and promotes the synchronous standby; the game servers and the regional
# copies follow it.
#
# Input:  none.
# Output: the primary container is stopped. Undo with `scripts/reset_global.sh`.
set -euo pipefail
cd "$(dirname "$0")/.."

docker compose kill global-primary
echo "global-primary killed at $(date +%T); the account service will promote global-standby"
