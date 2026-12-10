#!/bin/bash
# Acceptance test for Task 1: one realm cluster (primary + sync standby + async replica).
#
# Input:  optional realm name (default: silverpine). Expects the compose services
#         <realm>-primary, <realm>-standby and <realm>-replica to be running.
# Output: PASS/FAIL lines on stdout; exit code 0 only if every check passes.
#
# Checks:
#   1. the standby streams as `sync`, the replica as `async`
#   2. both followers are in recovery and reject writes
#   3. a commit on the primary blocks while the standby is down and completes when it returns
set -uo pipefail
cd "$(dirname "$0")/.."

realm=${1:-silverpine}
primary="${realm}-primary"
standby="${realm}-standby"
replica="${realm}-replica"
failures=0

# psql_on SERVICE SQL... -> runs SQL on SERVICE, prints unaligned tuples only.
psql_on() {
	local svc=$1; shift
	docker compose exec -T "$svc" psql -U postgres -d "$realm" -X -A -t -v ON_ERROR_STOP=1 -c "$*"
}

# check NAME CONDITION-EXIT-CODE -> records PASS/FAIL.
check() {
	if [ "$2" -eq 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; failures=$((failures + 1)); fi
}

# --- 1. streaming state ---------------------------------------------------------
state=""
for _ in $(seq 60); do
	state=$(psql_on "$primary" "SELECT application_name || '|' || sync_state FROM pg_stat_replication
	                             WHERE state = 'streaming' ORDER BY application_name;" 2>/dev/null)
	[ "$(wc -l <<<"$state")" -ge 2 ] && break
	sleep 1
done
grep -qx "${realm}_standby|sync" <<<"$state"; check "standby streams as sync" $?
grep -qx "${realm}_replica|async" <<<"$state"; check "replica streams as async" $?

# --- 2. followers are read-only ------------------------------------------------
for f in "$standby" "$replica"; do
	[ "$(psql_on "$f" "SELECT pg_is_in_recovery();" 2>/dev/null)" = "t" ]; check "$f is in recovery" $?
	err=$(psql_on "$f" "CREATE TABLE _probe();" 2>&1)
	grep -q "read-only transaction" <<<"$err"; check "$f rejects writes" $?
done

# --- 3. synchronous commit blocks without the standby ----------------------------
if [ "$failures" -eq 0 ]; then
	trap 'docker compose start "$standby" >/dev/null 2>&1' EXIT
	psql_on "$primary" "SET client_min_messages = warning; DROP TABLE IF EXISTS _sync_probe; CREATE TABLE _sync_probe(v int);" >/dev/null

	docker compose stop "$standby" >/dev/null 2>&1
	psql_on "$primary" "INSERT INTO _sync_probe VALUES (42);" >/dev/null 2>&1 &
	insert_pid=$!
	sleep 3
	kill -0 "$insert_pid" 2>/dev/null; check "commit waits while the standby is down" $?
	[ "$(psql_on "$primary" "SELECT count(*) FROM _sync_probe;")" = "0" ]
	check "uncommitted row is invisible to other sessions" $?

	docker compose start "$standby" >/dev/null 2>&1
	done_ok=1
	for _ in $(seq 30); do
		if ! kill -0 "$insert_pid" 2>/dev/null; then wait "$insert_pid"; done_ok=$?; break; fi
		sleep 1
	done
	check "commit completes once the standby is back" "$done_ok"

	visible=1
	for _ in $(seq 10); do
		[ "$(psql_on "$replica" "SELECT count(*) FROM _sync_probe;" 2>/dev/null)" = "1" ] && { visible=0; break; }
		sleep 1
	done
	check "committed row reaches the async replica" "$visible"

	psql_on "$primary" "DROP TABLE _sync_probe;" >/dev/null
else
	echo "SKIP  commit-blocking test (earlier checks failed)"
fi

echo
[ "$failures" -eq 0 ] && echo "ALL CHECKS PASSED" || echo "${failures} CHECK(S) FAILED"
exit $((failures > 0))
