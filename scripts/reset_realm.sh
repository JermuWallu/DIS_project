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
kept="${2:-}"
p="${realm}-primary" s="${realm}-standby" r="${realm}-replica"

# Prints "t" if the node is up and accepts writes.
writable() {
	docker compose exec -T "$1" psql -U postgres -d postgres -tAX \
		-c "SELECT NOT pg_is_in_recovery()" 2>/dev/null | grep -qx t
}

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

# Takes that back; only used if the script stops while the old databases are still there.
unfreeze() {
	on_src "ALTER SYSTEM RESET default_transaction_read_only"
	on_src "SELECT pg_reload_conf()" >/dev/null
}

# What is left to do when the script ends, on purpose or not. Input: $state. Output: messages.
#   reading   the old databases are untouched: let the realm save again
#   removing  only the dump has the data now: keep it
#   done      the data is in the new primary
state=reading
finish() {
	case "$state" in
	reading)
		if [ -z "$kept" ]; then unfreeze; fi
		if [ -z "$kept" ] || [ -n "$backup" ]; then rm -f -- "$dump"; fi
		;;
	removing)
		echo "!! not finished: the data of ${realm} is only in ${dump}" >&2
		echo "!! when the cause is fixed, go on with: scripts/reset_realm.sh ${realm} ${dump}" >&2
		;;
	done) rm -f -- "$dump" ;;
	esac
}

# pg_dump writes this line last, so a dump without it is not complete. Input: none. Output: exit code.
complete() { grep -q '^-- PostgreSQL database dump complete' "$dump"; }

# Writes a backup as a dump to $dump. The game server of the realm's region has the file and the key.
# Input: its id. Output: exit code 1 if no game server here has it.
decrypt() {
	local g
	for g in $(docker compose config --services | grep '^game-server-'); do
		if docker compose run --rm --no-deps -T "$g" backup show "$realm" "$1" >"$dump" 2>/dev/null; then
			return 0
		fi
	done
	return 1
}

# In the repository and not in /tmp, which a restart empties.
mkdir -p .deploy
backup=""
if [ -n "$kept" ] && [ ! -f "$kept" ]; then
	backup="$kept"
	dump="$(mktemp ".deploy/${realm}.XXXXXX.sql")"
	trap finish EXIT
	decrypt "$backup" || { echo "there is no backup ${backup} of ${realm} that can be read" >&2; exit 1; }
	complete || { echo "the backup ${backup} is not complete" >&2; exit 1; }
	echo "== using the backup ${backup}"
elif [ -n "$kept" ]; then
	dump="$kept"
	complete || { echo "${dump} is not a complete dump" >&2; exit 1; }
	trap finish EXIT
	echo "== using the dump ${dump}"
else
	# The standby first: if it accepts writes it was promoted and holds the newest data, even when
	# the old primary has been started again on its old timeline.
	src=""
	for n in "$s" "$p"; do
		if writable "$n"; then src="$n"; break; fi
	done
	[ -n "$src" ] || { echo "no writable node for ${realm}" >&2; exit 1; }

	dump="$(mktemp ".deploy/${realm}.XXXXXX.sql")"
	trap finish EXIT
	echo "== no more saves on ${src}; dumping ${realm} from it"
	freeze
	# A dump leaves out transactions that are prepared but not decided (account deletions).
	if [ "$(on_src "SELECT count(*) FROM pg_prepared_xacts")" != 0 ]; then
		echo "an account deletion is not finished on ${src}; try again in a minute" >&2
		exit 1
	fi
	docker compose exec -T "$src" pg_dump -U postgres --data-only --disable-triggers -d "$realm" >"$dump"
	complete || { echo "the dump is not complete; nothing was changed" >&2; exit 1; }
	echo "   $(wc -l <"$dump") lines"
fi

echo "== removing ${p} ${s} ${r} and their volumes"
vols=()
for n in "$p" "$s" "$r"; do
	id="$(docker compose ps -a -q "$n")"
	if [ -n "$id" ]; then
		read -ra v <<<"$(docker inspect -f '{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}} {{end}}{{end}}' "$id")"
		vols+=("${v[@]}")
	fi
done
state=removing
docker compose rm --stop --force "$p" "$s" "$r"
if [ ${#vols[@]} -gt 0 ]; then docker volume rm "${vols[@]}" >/dev/null; fi

echo "== starting a fresh ${p}"
docker compose up -d --wait --no-deps "$p"
echo "== restoring data into ${p}"
docker compose exec -T -e PGOPTIONS='-c synchronous_commit=local' "$p" \
	psql -U postgres -d "$realm" -X -q -v ON_ERROR_STOP=1 <"$dump" >/dev/null
state=done

echo "== starting ${s} and ${r}"
docker compose up -d --wait --no-deps "$s" "$r"
scripts/check_replication.sh "$p"
echo "${realm} rebuilt"
