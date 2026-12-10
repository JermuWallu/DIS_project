#!/bin/bash
# Runs once on the first start of a regional replica of the global DB (global-replica-eu / -na).
#
# Inputs (environment):
#   POSTGRES_USER, POSTGRES_DB  local superuser and database (= global)
#   PUBLISHER_HOST              host of the global primary
#   REPLICATION_PASSWORD        password of the `replicator` role on the publisher
#   SUBSCRIPTION_NAME           e.g. profile_sub_eu; also the name of the logical slot on the publisher
# Files: /sql/global_profile.sql (subscriber schema).
# Output: a database that receives account_profile, friendship and leaderboard_entry from
#         publication profile_pub through asynchronous logical replication.
set -euo pipefail

# Logical replication copies rows, not DDL, so the tables must exist before subscribing.
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" -f /sql/global_profile.sql

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" -c \
	"CREATE SUBSCRIPTION ${SUBSCRIPTION_NAME}
	   CONNECTION 'host=${PUBLISHER_HOST} dbname=global user=replicator password=${REPLICATION_PASSWORD} application_name=${SUBSCRIPTION_NAME}'
	   PUBLICATION profile_pub;"
