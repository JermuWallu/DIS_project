#!/bin/bash
# Runs one of the scripts in scripts/, or a `docker compose` command, on a demo VM.
#
# Input:  site (global, eu, na), then a script name or `compose`, then its arguments, e.g.
#           scripts/remote.sh eu fail_realm.sh silverpine
#           scripts/remote.sh na compose stop game-server-na
# Output: the output and exit code of the command.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/deploy_lib.sh

site="${1:?usage: scripts/remote.sh <global|eu|na> <script.sh|compose> [args]}"
cmd="${2:?usage: scripts/remote.sh <global|eu|na> <script.sh|compose> [args]}"
shift 2
args=""
[ $# -gt 0 ] && args="$(printf ' %q' "$@")"
if [ "$cmd" = compose ]; then
	vm "$site" "cd /opt/woah && docker compose${args}"
else
	vm "$site" "/opt/woah/scripts/$(basename "$cmd")${args}"
fi
