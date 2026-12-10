#!/bin/bash
# Entrypoint for every physical *follower* (synchronous standby or asynchronous replica).
#
# Inputs (environment):
#   PRIMARY_HOST          host name of the primary to clone and follow
#   REPLICATION_PASSWORD  password of the `replicator` role
#   SLOT_NAME             physical replication slot on the primary reserved for this node
#   APP_NAME              application_name reported to the primary; the primary's
#                         synchronous_standby_names decides from this whether the node is sync or async
# Arguments: the postgres command line to exec (shared with the primaries, so settings
#            such as max_connections match, which a hot standby requires).
# Output: a read-only hot standby streaming from PRIMARY_HOST.
set -euo pipefail

if [ ! -s "$PGDATA/PG_VERSION" ]; then
	echo "follower: waiting for primary ${PRIMARY_HOST}"
	until pg_isready -h "$PRIMARY_HOST" -U replicator -q; do sleep 1; done

	echo "follower: cloning ${PRIMARY_HOST} with pg_basebackup (slot ${SLOT_NAME})"
	export PGPASSWORD="$REPLICATION_PASSWORD"
	pg_basebackup -h "$PRIMARY_HOST" -U replicator -D "$PGDATA" \
		-S "$SLOT_NAME" -X stream -c fast -R

	# -R writes primary_conninfo; append our own so the application_name is set.
	# The later line wins in postgresql.auto.conf.
	echo "primary_conninfo = 'host=${PRIMARY_HOST} user=replicator password=${REPLICATION_PASSWORD} application_name=${APP_NAME}'" \
		>> "$PGDATA/postgresql.auto.conf"
	chmod 700 "$PGDATA"
fi

exec "$@"
