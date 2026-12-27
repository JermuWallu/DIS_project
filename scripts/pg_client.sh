#!/bin/bash
# Runs a PostgreSQL client program (pg_dump, psql, …) from the image the databases use, for
# computers without the programs. The services in the containers have their own.
#
# Input:  the program and its arguments, e.g. `scripts/pg_client.sh pg_dump -h localhost -p 5511 …`;
#         PGPASSWORD; standard input is passed on.
# Output: the program's output and exit code.
set -euo pipefail
exec docker run --rm -i --network host -e PGPASSWORD postgres:17 "$@"
