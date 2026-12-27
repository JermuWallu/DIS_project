#!/bin/bash
# Runs once on the first start of a regional replica of the global DB (global-replica-eu / -na).
#
# Inputs (environment):
#   POSTGRES_USER, POSTGRES_DB  local superuser and database (= global)
#   PUBLISHER_HOST              host of the global primary (another VM in the demo)
#   PUBLISHER_PORT              its port (default 5432; the published 5401 across VMs)
#   REPLICATION_PASSWORD        password of the `replicator` role on the publisher
#   SUBSCRIPTION_NAME           e.g. profile_sub_eu; also the name of the logical slot on the publisher
# Files: /sql/global_profile.sql (subscriber schema).
# Output: a database that receives account_profile, friendship, leaderboard_entry and presence from
#         publication profile_pub (failover = true: the global standby keeps its slot too) through asynchronous logical replication.
set -euo pipefail

port="${PUBLISHER_PORT:-5432}"

# The publisher is on another site in the demo (or just starting in the dev stack): wait for it
# to accept TCP connections, which it only does after its own init scripts have finished.
echo "subscriber: waiting for ${PUBLISHER_HOST}:${port}"
for _ in $(seq 1 110); do
	pg_isready -h "$PUBLISHER_HOST" -p "$port" -q && break
	sleep 1
done

# Logical replication copies rows, not DDL, so the tables must exist before subscribing.
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" -f /sql/global_profile.sql

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" -c \
	"CREATE SUBSCRIPTION ${SUBSCRIPTION_NAME}
	   CONNECTION 'host=${PUBLISHER_HOST} port=${port} dbname=global user=replicator password=${REPLICATION_PASSWORD} application_name=${SUBSCRIPTION_NAME}'
	   PUBLICATION profile_pub WITH (failover = true);"
