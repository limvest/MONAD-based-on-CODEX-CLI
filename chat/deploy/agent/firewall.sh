#!/usr/bin/env bash
# Network rules for agent sandboxes that may use the internet (AGENT_NETWORK=internet).
#
# Sandboxes may reach the public internet and nothing else: not this server, not the
# private network it sits in, not the cloud provider's metadata service (which hands
# out the server's own credentials), and no outgoing mail (spam). Without AGENT_NETWORK
# =internet the sandboxes have no network at all and these rules are not needed.
#
# install.sh runs this at every boot through the aigate-agent-firewall service, since
# Docker recreates its chains when it starts. Safe to run again.
set -euo pipefail

BRIDGE=${AGENT_BRIDGE:-docker0}
rule() { local chain=$1; shift; iptables -C "$chain" "$@" 2>/dev/null || iptables -I "$chain" "$@"; }

# Name lookups stay possible even when the resolver is on a private address.
# (Rules are inserted at the top, so the last one inserted is checked first.)
for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16 100.64.0.0/10 169.254.0.0/16; do
    rule DOCKER-USER -i "$BRIDGE" -d "$net" -j DROP
done
rule DOCKER-USER -i "$BRIDGE" -p tcp -m multiport --dports 25,465,587 -j DROP
rule DOCKER-USER -i "$BRIDGE" -p udp --dport 53 -j RETURN
rule DOCKER-USER -i "$BRIDGE" -p tcp --dport 53 -j RETURN

# This server itself (its API, SSH, anything listening) is off limits.
rule INPUT -i "$BRIDGE" -m conntrack --ctstate NEW -j DROP
rule INPUT -i "$BRIDGE" -p udp --dport 53 -j ACCEPT

echo "agent firewall rules in place on $BRIDGE"
