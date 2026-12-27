#!/bin/bash
# Acceptance test for Task 2: the full database topology (SPEC "Data Design").
#
# Input:  none. Expects the compose stack to be up (`docker compose up -d --wait`).
# Output: PASS/FAIL lines on stdout; exit code 0 only if every check passes.
#
# Checks:
#   1. all 13 DB containers are running and healthy
#   2. every primary (global + 3 realms) streams to its standby as `sync`,
#      and every realm primary streams to its replica as `async`
#   3. the global primary has 2 active logical slots (one per regional replica)
#   4. the vertical split: `account_login` exists on the global primary and standby only;
#      the regional replicas hold the published profile tables
#   5. a profile row written on the global primary reaches both regional replicas
set -uo pipefail
cd "$(dirname "$0")/.."

REALMS=(silverpine ironhollow stonebrook)
REPLICAS=(global-replica-eu global-replica-na)
failures=0

# psql_on SERVICE DB SQL -> runs SQL on SERVICE/DB and prints unaligned tuples only.
psql_on() {
	docker compose exec -T "$1" psql -U postgres -d "$2" -X -A -t -v ON_ERROR_STOP=1 -c "$3"
}

# check NAME EXIT-CODE -> prints PASS/FAIL and counts failures.
check() {
	if [ "$2" -eq 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; failures=$((failures + 1)); fi
}

# wait_for SERVICE DB SQL EXPECTED [TRIES] -> polls SQL once a second until it prints EXPECTED.
# Output: exit code 0 if EXPECTED was seen within TRIES seconds (default 30).
wait_for() {
	local out
	for _ in $(seq "${5:-30}"); do
		out=$(psql_on "$1" "$2" "$3" 2>/dev/null)
		[ "$out" = "$4" ] && return 0
		sleep 1
	done
	echo "      (last value on $1: '${out}', expected '$4')"
	return 1
}

# --- 1. containers ---------------------------------------------------------------
db_services=(global-primary global-standby "${REPLICAS[@]}")
for r in "${REALMS[@]}"; do db_services+=("$r-primary" "$r-standby" "$r-replica"); done
healthy=$(docker compose ps --format '{{.Service}} {{.Health}}' 2>/dev/null | grep -c ' healthy$')
for s in "${db_services[@]}"; do
	docker compose ps --format '{{.Service}} {{.Health}}' 2>/dev/null | grep -qx "$s healthy"
	check "$s is healthy" $?
done
[ "$healthy" -ge 13 ]; check "13 DB containers healthy (found ${healthy})" $?

# --- 2. physical replication -------------------------------------------------------
sync_sql="SELECT string_agg(application_name || '|' || sync_state, ',' ORDER BY application_name)
            FROM pg_stat_replication WHERE state = 'streaming' AND application_name NOT LIKE 'profile_sub_%';"
wait_for global-primary global "$sync_sql" "global_standby|sync"
check "global standby streams as sync" $?
for r in "${REALMS[@]}"; do
	wait_for "$r-primary" "$r" "$sync_sql" "${r}_replica|async,${r}_standby|sync"
	check "$r: standby sync, replica async" $?
done

# --- 3. logical replication slots --------------------------------------------------
wait_for global-primary global \
	"SELECT count(*) FROM pg_replication_slots WHERE slot_type = 'logical' AND active;" "2"
check "global primary has 2 active logical slots" $?

# --- 4. vertical fragmentation of Account ----------------------------------------------
has_table="SELECT to_regclass('public.account_login') IS NOT NULL;"
[ "$(psql_on global-primary global "$has_table" 2>/dev/null)" = "t" ]; check "account_login on global primary" $?
[ "$(psql_on global-standby global "$has_table" 2>/dev/null)" = "t" ]; check "account_login on global standby" $?
for rep in "${REPLICAS[@]}"; do
	[ "$(psql_on "$rep" global "$has_table" 2>/dev/null)" = "f" ]; check "no account_login on $rep" $?
	[ "$(psql_on "$rep" global "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'
	      AND tablename IN ('account_profile', 'friendship', 'leaderboard_entry', 'presence');" 2>/dev/null)" = "4" ]
	check "$rep has the 4 profile tables" $?
done

# --- 5. logical replication carries data ---------------------------------------------
probe="topology_probe_$$"
psql_on global-primary global "INSERT INTO account_profile (nickname) VALUES ('${probe:0:16}');" >/dev/null 2>&1
for rep in "${REPLICAS[@]}"; do
	wait_for "$rep" global "SELECT count(*) FROM account_profile WHERE nickname = '${probe:0:16}';" "1" 15
	check "profile insert reaches $rep" $?
done
psql_on global-primary global "DELETE FROM account_profile WHERE nickname = '${probe:0:16}';" >/dev/null 2>&1
for rep in "${REPLICAS[@]}"; do
	wait_for "$rep" global "SELECT count(*) FROM account_profile WHERE nickname = '${probe:0:16}';" "0" 15
	check "profile delete reaches $rep" $?
done

echo
[ "$failures" -eq 0 ] && echo "ALL CHECKS PASSED" || echo "${failures} CHECK(S) FAILED"
exit $((failures > 0))
