#!/bin/bash
# Deploys the prototype to the three demo VMs, one site per VM. Run it again to redeploy.
#   1. builds the Rust image on this machine and prepares the VMs (Docker, firewall);
#   2. copies the image, compose files, scripts and SQL, and writes each VM's /opt/woah/.env;
#   3. starts the global site first, then EU and NA, and copies the static data to every realm;
#   4. deletes what the build and earlier deployments left on the disks, here and on the VMs.
#
# Input:  deploy.env; the VMs from create_vms.sh. `--seed` also (re)creates the mock data, which
#         DELETES everything in the databases on the VMs. Needed on the first deployment.
# Output: the running stack; the replication state of each site is printed.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/deploy_lib.sh

seed=0
case "${1:-}" in
"") ;;
--seed) seed=1 ;;
*) echo "usage: scripts/deploy.sh [--seed]" >&2; exit 2 ;;
esac

echo "== building woah-rust"
docker compose build -q account-service
docker save woah-rust:latest | gzip -1 >.deploy/image.tar.gz

# Input: a site. Output: Docker, the image and the files of the stack are on its VM.
prepare() {
	vm "$1" "sudo bash -s -- $GLOBAL_IP $EU_IP $NA_IP" <scripts/vm_setup.sh
	vm "$1" "docker load -q" <.deploy/image.tar.gz
	tar -cz compose.*.yml docker sql scripts topology.toml | vm "$1" "tar -xz -C /opt/woah"
	vm "$1" "cat >/opt/woah/.env" <<-ENV
		COMPOSE_PROJECT_NAME=woah
		COMPOSE_FILE=compose.$1.yml
		WOAH_SITE=$1
		WOAH_SITES=global=$GLOBAL_IP,eu=$EU_IP,na=$NA_IP
		GLOBAL_HOST=$GLOBAL_IP
		GLOBAL_PORT=5401
	ENV
	echo "== woah-$1 prepared"
}

# Input: a site. Output: its containers are up and healthy.
start() {
	vm "$1" "cd /opt/woah && docker compose up -d --no-build --wait --quiet-pull" >".deploy/$1.log" 2>&1 ||
		{ echo "woah-$1 did not start:" >&2; tail -20 ".deploy/$1.log" >&2; return 1; }
	echo "== woah-$1 is up"
}

pids=()
for s in "${SITES[@]}"; do prepare "$s" & pids+=($!); done
for p in "${pids[@]}"; do wait "$p"; done

start global
pids=()
for s in eu na; do start "$s" & pids+=($!); done
for p in "${pids[@]}"; do wait "$p"; done

run="cd /opt/woah && docker compose run --rm --no-deps -T account-service"
vm global "$run patch_static"
if [ $seed -eq 1 ]; then vm global "$run seed --reset"; fi

for s in "${SITES[@]}"; do vm "$s" /opt/woah/scripts/check_replication.sh; done

# Only this project's images that no longer have a name (see the label in docker/rust.Dockerfile).
clean="docker image prune -f --filter label=project=woah"
for s in "${SITES[@]}"; do vm "$s" "$clean" >/dev/null; done
$clean >/dev/null
rm -f .deploy/image.tar.gz
echo "deployed; client: cargo run -p client -- --account-url http://${GLOBAL_IP}:8080"
