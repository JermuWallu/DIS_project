#!/bin/bash
# Runs once on the first start of every realm primary, after init-primary.sh.
#
# Inputs (environment): POSTGRES_USER, POSTGRES_DB, REALM_ID (e.g. silverpine); file /sql/realm.sql.
# Output: the realm schema, with realm_id pinned to REALM_ID in every realm-fragmented table.
set -euo pipefail

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
	-v realm_id="$REALM_ID" -f /sql/realm.sql
