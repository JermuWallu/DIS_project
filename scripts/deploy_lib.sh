#!/bin/bash
# Shared helpers for create_vms.sh, deploy.sh and remote.sh; sourced, not run.
#
# Input:  deploy.env in the repo root (see deploy.env.example).
# Output: the settings as shell variables, SITES, and the functions site_ip, vm, pve.
# Host keys go to .deploy/known_hosts, so the user's own ssh files are left alone.

[ -f deploy.env ] || { echo "deploy.env is missing; copy deploy.env.example" >&2; exit 1; }
# shellcheck disable=SC1091
source deploy.env
mkdir -p .deploy
SITES=(global eu na)
SSH_OPTS=(-i "$SSH_KEY" -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR
	-o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$PWD/.deploy/known_hosts")

# Input: a site (global, eu, na). Output: prints its VM's IP; fails for an unknown site.
site_ip() {
	case "$1" in
	global) echo "$GLOBAL_IP" ;;
	eu) echo "$EU_IP" ;;
	na) echo "$NA_IP" ;;
	*) echo "unknown site '$1' (global, eu or na)" >&2; return 1 ;;
	esac
}

# Input: a site and a command. Output: the command's output, run on that site's VM.
vm() {
	local ip
	ip="$(site_ip "$1")" || return 1
	shift
	ssh "${SSH_OPTS[@]}" "debian@${ip}" "$@"
}

# Input: a command. Output: the command's output, run on the Proxmox host.
pve() { ssh "${SSH_OPTS[@]}" "$PVE_HOST" "$@"; }
