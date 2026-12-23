#!/bin/bash
# Creates the three demo VMs on the Proxmox host from the Debian 13 cloud image:
#   201 woah-global (2 cores, 2 GB), 202 woah-eu (4 cores, 3 GB), 203 woah-na (2 cores, 2 GB)
#
# Input:  deploy.env. Refuses to run if one of the VM ids is taken or an IP answers.
# Output: three running VMs with the ssh key installed for user `debian` and a static IP.
#         Undo by hand on the Proxmox host: qm stop <id> && qm destroy <id>
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/deploy_lib.sh

image=debian-13-generic-amd64.qcow2
url=https://cloud.debian.org/images/cloud/trixie/latest

for id in 201 202 203; do
	if pve "qm status $id || pct status $id" >/dev/null 2>&1; then
		echo "id $id already exists on ${PVE_HOST}; nothing was created" >&2
		exit 1
	fi
done
for s in "${SITES[@]}"; do
	ip="$(site_ip "$s")"
	if ping -c1 -W1 "$ip" >/dev/null 2>&1; then
		echo "$ip is already in use; nothing was created" >&2
		exit 1
	fi
done

echo "== downloading ${image} (checksum verified)"
pve "set -e; cd /var/lib/vz/import
	[ -f $image ] || wget -q $url/$image
	wget -qO- $url/SHA512SUMS | grep ' $image\$' | sha512sum -c -"

pve "cat > /root/woah-vm-key.pub" <"${SSH_KEY}.pub"

# Input: id, name, site, cores, memory (MB), disk (GB). Output: the VM, created and started.
create() {
	echo "== creating $1 $2 ($(site_ip "$3"))"
	pve "set -e
		qm create $1 --name $2 --ostype l26 --cpu host --cores $4 --memory $5 \
			--net0 virtio,bridge=vmbr0 --scsihw virtio-scsi-single --serial0 socket \
			--agent enabled=1 --onboot 0 --tags woah
		qm set $1 --scsi0 $STORAGE:0,import-from=local:import/$image,discard=on,ssd=1
		qm set $1 --scsi1 $STORAGE:cloudinit --boot order=scsi0
		qm set $1 --ciuser debian --sshkeys /root/woah-vm-key.pub --ciupgrade 0 \
			--ipconfig0 ip=$(site_ip "$3")/24,gw=$GATEWAY --nameserver '$DNS'
		qm disk resize $1 scsi0 ${6}G
		qm start $1" >/dev/null
}
create 201 woah-global global 2 2048 12
create 202 woah-eu eu 4 3072 16
create 203 woah-na na 2 2048 12
pve "rm -f /root/woah-vm-key.pub"

for s in "${SITES[@]}"; do
	echo "== waiting for ssh on woah-$s"
	for _ in $(seq 1 60); do vm "$s" true 2>/dev/null && break; sleep 3; done
	vm "$s" "cloud-init status --wait >/dev/null; hostname"
done
