#!/bin/bash
# Rebuilds a realm's cluster (primary, synchronous standby, asynchronous replica) after a
# failover, keeping its data:
#   1. dump the realm's data from the promoted standby (or the primary if there was no failover);
#   2. remove the three containers and their volumes;
#   3. start a fresh primary (schema + replication setup from the init scripts) and restore the
#      data into it, committing locally because no standby exists yet;
#   4. start the standby and replica, which clone the restored primary.
# The game server switches back to the primary by itself once the standby follows it again.
#
# Input:  realm id, e.g. `scripts/reset_realm.sh silverpine`
# Output: a healthy realm cluster; the replication table of the new primary is printed.
set -euo pipefail
cd "$(dirname "$0")/.."

realm="${1:?usage: scripts/reset_realm.sh <realm>}"
p="${realm}-primary" s="${realm}-standby" r="${realm}-replica"

# Prints "t" if the node is up and accepts writes.
writable() {
	docker compose exec -T "$1" psql -U postgres -d postgres -tAX \
		-c "SELECT NOT pg_is_in_recovery()" 2>/dev/null | grep -qx t
}

# The standby first: if it accepts writes it was promoted and holds the newest data, even when
# the old primary has been started again on its old timeline.
src=""
for n in "$s" "$p"; do
	if writable "$n"; then src="$n"; break; fi
done
[ -n "$src" ] || { echo "no writable node for ${realm}" >&2; exit 1; }

dump="$(mktemp --suffix=".${realm}.sql")"
trap 'rm -f -- "$dump"' EXIT
echo "== dumping ${realm} from ${src}"
docker compose exec -T "$src" pg_dump -U postgres --data-only --disable-triggers -d "$realm" >"$dump"
echo "   $(wc -l <"$dump") lines"

echo "== removing ${p} ${s} ${r} and their volumes"
vols=()
for n in "$p" "$s" "$r"; do
	id="$(docker compose ps -a -q "$n")"
	if [ -n "$id" ]; then
		read -ra v <<<"$(docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}} {{end}}{{end}}' "$id")"
		vols+=("${v[@]}")
	fi
done
docker compose rm --stop --force "$p" "$s" "$r"
if [ ${#vols[@]} -gt 0 ]; then docker volume rm "${vols[@]}" >/dev/null; fi

echo "== starting a fresh ${p}"
docker compose up -d --wait --no-deps "$p"
echo "== restoring data into ${p}"
docker compose exec -T -e PGOPTIONS='-c synchronous_commit=local' "$p" \
	psql -U postgres -d "$realm" -X -q -v ON_ERROR_STOP=1 <"$dump" >/dev/null

echo "== starting ${s} and ${r}"
docker compose up -d --wait --no-deps "$s" "$r"
scripts/check_replication.sh "$p"
echo "${realm} rebuilt"
