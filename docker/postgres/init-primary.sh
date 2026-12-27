#!/bin/bash
# Runs once, on the first start of every *primary* container (docker-entrypoint-initdb.d).
#
# Inputs (environment):
#   REPLICATION_PASSWORD  password for the `replicator` role used by followers
#   SYNC_STANDBY          application_name of the synchronous standby (e.g. silverpine_standby)
#   REPLICATION_SLOTS     space-separated physical slot names to create (one per follower)
#   FAILOVER_STANDBY_SLOT  slot of the standby that takes over for logical subscribers (optional)
# Output: a primary ready to stream WAL to its standby and replica.
#
# synchronous_standby_names is set with ALTER SYSTEM so it only takes effect after the
# init phase. If it were active during init, every commit here would wait for a standby
# that cannot connect yet, and the container would hang.
set -euo pipefail

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<-SQL
	CREATE ROLE replicator WITH REPLICATION LOGIN PASSWORD '${REPLICATION_PASSWORD}';
SQL

# `true` keeps the WAL from now on instead of from the slot's first use. Without it, a follower
# that starts to clone during a checkpoint can find its WAL removed and its slot invalidated.
for slot in ${REPLICATION_SLOTS:-}; do
	psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
		-c "SELECT pg_create_physical_replication_slot('${slot}', true);"
done

# Allow followers to connect for streaming replication.
echo "host replication replicator all scram-sha-256" >> "$PGDATA/pg_hba.conf"

if [ -n "${SYNC_STANDBY:-}" ]; then
	psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
		-c "ALTER SYSTEM SET synchronous_standby_names = 'FIRST 1 (${SYNC_STANDBY})';"
fi

# The slots of logical subscribers are copied to this standby, which must therefore never be behind them.
if [ -n "${FAILOVER_STANDBY_SLOT:-}" ]; then
	psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" \
		-c "ALTER SYSTEM SET synchronized_standby_slots = '${FAILOVER_STANDBY_SLOT}';"
fi
