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

# Runs SQL on the node the data comes from. Input: SQL. Output: psql's result.
on_src() { docker compose exec -T "$src" psql -U postgres -d postgres -X -q -tA -v ON_ERROR_STOP=1 -c "$1"; }

# Makes new transactions on that node read-only, waits until new sessions see it, and ends the
# sessions that may still be writing. What they had committed is in the dump.
freeze() {
	on_src "ALTER SYSTEM SET default_transaction_read_only = on"
	on_src "SELECT pg_reload_conf()" >/dev/null
	until [ "$(on_src "SHOW default_transaction_read_only")" = on ]; do sleep 0.1; done
	on_src "SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity
		WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()" >/dev/null
}

# Takes that back; only used if the script stops before the old containers are gone.
unfreeze() {
	on_src "ALTER SYSTEM RESET default_transaction_read_only"
	on_src "SELECT pg_reload_conf()" >/dev/null
}

dump="$(mktemp --suffix=".${realm}.sql")"
frozen=1
trap 'rm -f -- "$dump"; if [ $frozen -eq 1 ]; then unfreeze; fi' EXIT
echo "== no more saves on ${src}; dumping ${realm} from it"
freeze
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
frozen=0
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
