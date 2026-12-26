#!/bin/bash
# Fills a realm's 2D town with players that walk, train and trade by themselves. Write
# "give me money" in the game's chat and all of them trade with you at once.
#
# Input:  a realm and options for the `crowd` tool (default: silverpine --count 30), or `stop`:
#           scripts/crowd.sh silverpine --count 30
#           scripts/remote.sh global crowd.sh silverpine --count 30     # on a demo VM
#           scripts/crowd.sh stop
# Output: the crowd runs in the background as the container `woah-crowd` until it is stopped.
#         Its first log lines are printed.
set -euo pipefail

docker rm -f woah-crowd >/dev/null 2>&1 || true
[ "${1:-}" = stop ] && { echo "the crowd has left"; exit 0; }

# On the host's network, like a client on that machine: it asks the account service where the
# game server is, and connects to it over the LAN.
docker run -d --name woah-crowd --network host woah-rust:latest \
	crowd "${@:-silverpine}" --account-url http://localhost:8080 >/dev/null
sleep 3
docker logs woah-crowd
[ "$(docker inspect -f '{{.State.Running}}' woah-crowd)" = true ]
