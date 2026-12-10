#!/bin/bash
# Runs every infrastructure acceptance script in order (regression suite for the data layer).
#
# Input:  none. Expects the compose stack to be up.
# Output: the output of each script; exit code 0 only if all of them pass.
set -uo pipefail
cd "$(dirname "$0")"

status=0
for t in "test_topology.sh" "test_schema.sh" "test_replication.sh silverpine" \
	"test_replication.sh ironhollow" "test_replication.sh stonebrook"; do
	echo "=== ${t}"
	# shellcheck disable=SC2086
	out=$(./$t 2>&1)
	rc=$?
	if [ $rc -eq 0 ]; then tail -1 <<<"$out"; else echo "$out"; status=1; fi
done
exit $status
