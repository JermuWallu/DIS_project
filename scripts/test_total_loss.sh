#!/bin/bash
# Acceptance test for Task 49: a realm whose three databases are gone, with their volumes, is rebuilt
# from a backup.
#
# Input:  realm id (default ironhollow). Expects the compose stack up and seeded. DESTROYS the realm's
#         databases and rebuilds them.
# Output: PASS/FAIL lines on stdout; exit code 0 only if every check passes.
set -uo pipefail
cd "$(dirname "$0")/.."

realm="${1:-ironhollow}"
failures=0

# check NAME EXIT-CODE -> prints PASS/FAIL and counts failures.
check() {
	if [ "$2" -eq 0 ]; then echo "PASS  $1"; else echo "FAIL  $1"; failures=$((failures + 1)); fi
}

# contents -> prints a checksum over the rows of the realm that players would miss. As JSON, because
# tables that an update has extended have their columns in another order than new ones.
contents() {
	docker compose exec -T "${realm}-primary" psql -U postgres -d "$realm" -X -tA -c "
		SELECT md5(string_agg(t::text, ';' ORDER BY t::text)) FROM (
			SELECT to_jsonb(c)::text FROM character c UNION ALL SELECT to_jsonb(s)::text FROM character_skill s
			UNION ALL SELECT to_jsonb(g)::text FROM guild g UNION ALL SELECT to_jsonb(m)::text FROM guild_member m
			UNION ALL SELECT to_jsonb(e)::text FROM world_entity e UNION ALL SELECT to_jsonb(a)::text FROM audit_log a
			UNION ALL SELECT to_jsonb(k)::text FROM skill k UNION ALL SELECT to_jsonb(r)::text FROM realm r) x(t)" 2>/dev/null
}

# game_server COMMAND... -> runs a command on the game server that has this realm's backups.
game_server() { docker compose exec -T "game-server-$region" "$@"; }

region="$(awk -v r="$realm" '/^\[\[region\]\]/{in_region=1} /^\[\[region.realm\]\]/{in_region=0}
	/^id =/{gsub(/"/,"",$3); if (in_region) region=$3; else if ($3==r) print region}' topology.toml)"
before="$(contents)"
[ -n "$before" ]; check "$realm can be read" $?
id="$(game_server backup take "$realm" 2>/dev/null)"
[ -n "$id" ]; check "a backup is made: $id" $?

vols=()
for n in primary standby replica; do
	c="$(docker compose ps -a -q "$realm-$n")"
	vols+=("$(docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}}{{end}}{{end}}' "$c")")
done
docker compose rm --stop --force "$realm-primary" "$realm-standby" "$realm-replica" >/dev/null 2>&1
docker volume rm "${vols[@]}" >/dev/null; check "all three databases of $realm are gone" $?
[ -z "$(contents)" ]; check "nothing can be read any more" $?

scripts/reset_realm.sh "$realm" "$id" >/dev/null 2>&1; check "the realm is rebuilt from the backup" $?
[ "$(contents)" = "$before" ]; check "it holds exactly what it held before" $?
out="$(scripts/check_replication.sh "$realm-primary" 2>&1)"
grep -q "standby | streaming | sync" <<<"$out" && grep -q "replica | streaming | async" <<<"$out"
check "standby and replica follow again" $?
game_server backup list "$realm" 2>/dev/null | grep -q "^$id "; check "the backup is still there" $?

echo
[ "$failures" -eq 0 ] && echo "ALL CHECKS PASSED" || echo "${failures} CHECK(S) FAILED"
exit $((failures > 0))
