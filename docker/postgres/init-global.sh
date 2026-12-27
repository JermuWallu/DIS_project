#!/bin/bash
# Runs once on the first start of the global primary, after init-primary.sh.
#
# Inputs (environment): POSTGRES_USER, POSTGRES_DB (= global); file /sql/global.sql.
# Output: the global schema with publication profile_pub, readable by the `replicator` role
#         so the regional subscribers can do their initial table copy.
set -euo pipefail

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" -f /sql/global.sql
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
	-c "GRANT SELECT ON account_profile, friendship, leaderboard_entry, presence TO replicator;"
