#!/bin/bash
# Prints the replication state of each primary given as an argument (default: every primary).
#
# Input:  compose service names of primaries, e.g. `scripts/check_replication.sh silverpine-primary`;
#         default: every *-primary in this machine's compose file (all of them in the dev stack,
#         the site's own on a demo VM).
# Output: one table per primary from pg_stat_replication (application_name, state, sync_state, lag).
#         Exit code 1 if a primary has no connected followers.
set -euo pipefail
cd "$(dirname "$0")/.."

primaries=("$@")
[ ${#primaries[@]} -eq 0 ] && mapfile -t primaries < <(docker compose config --services | grep -- '-primary$' | sort)

status=0
for p in "${primaries[@]}"; do
	echo "== ${p}"
	out=$(docker compose exec -T "$p" psql -U postgres -d postgres -X -A -F ' | ' -c \
		"SELECT application_name, state, sync_state, coalesce(replay_lag::text, '0') AS replay_lag
		   FROM pg_stat_replication ORDER BY application_name;")
	echo "$out"
	if ! grep -q streaming <<<"$out"; then
		echo "!! ${p}: no streaming followers" >&2
		status=1
	fi
done
exit $status
