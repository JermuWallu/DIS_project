#!/bin/bash
# Prepares one demo VM; deploy.sh copies it there and runs it as root. Safe to run again.
#   1. installs Docker from Docker's Debian repository;
#   2. opens the published database ports (5401–5599) only to the demo VMs. Docker's published
#      ports bypass the INPUT chain, so the rule sits in DOCKER-USER and matches the original port.
#
# Input:  the IPs that may reach the databases, e.g. `vm_setup.sh 192.168.1.61 192.168.1.62`
# Output: Docker running, and woah-firewall.service applying the rule at every boot.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive

if ! command -v docker >/dev/null; then
	apt-get update -qq
	apt-get install -y -qq ca-certificates curl iptables qemu-guest-agent >/dev/null
	systemctl start qemu-guest-agent || true
	install -m 0755 -d /etc/apt/keyrings /etc/docker
	curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc
	echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian trixie stable" \
		>/etc/apt/sources.list.d/docker.list
	# Publish ports on IPv4 only; the firewall rule below is IPv4.
	echo '{ "ip": "0.0.0.0", "log-opts": { "max-size": "10m", "max-file": "3" } }' >/etc/docker/daemon.json
	apt-get update -qq
	apt-get install -y -qq docker-ce docker-ce-cli containerd.io docker-compose-plugin >/dev/null
fi
usermod -aG docker debian

cat >/usr/local/sbin/woah-firewall <<FW
#!/bin/bash
# Written by scripts/vm_setup.sh. Input: none. Output: DB ports reachable only from the demo VMs.
set -euo pipefail
dev="\$(ip -4 route show default | awk '{print \$5; exit}')"
iptables -N WOAH-DB 2>/dev/null || iptables -F WOAH-DB
for ip in $*; do iptables -A WOAH-DB -s "\$ip" -j RETURN; done
iptables -A WOAH-DB -j DROP
rule=(-i "\$dev" -p tcp -m conntrack --ctorigdstport 5401:5599 --ctdir ORIGINAL -j WOAH-DB)
iptables -C DOCKER-USER "\${rule[@]}" 2>/dev/null || iptables -I DOCKER-USER "\${rule[@]}"
FW
chmod 755 /usr/local/sbin/woah-firewall

cat >/etc/systemd/system/woah-firewall.service <<'UNIT'
[Unit]
Description=Allow the WOAH database ports only from the demo VMs
After=docker.service
PartOf=docker.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/sbin/woah-firewall

[Install]
WantedBy=docker.service
UNIT
systemctl daemon-reload
systemctl enable woah-firewall.service 2>/dev/null
systemctl restart woah-firewall.service
install -d -o debian -g debian /opt/woah
