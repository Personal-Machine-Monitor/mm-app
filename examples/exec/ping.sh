#!/bin/sh
# Ping: round-trip time and packet loss to each host given (your router, a DNS server, another
# office). Linux and macOS. Four pings per host, so allow about 5 s per host for the timeout.
# Arguments: hosts (default 1.1.1.1 and 8.8.8.8)
#
# Runs on: Linux, macOS
#
#   [[exec]]
#   name = "ping"
#   command = ["/usr/local/lib/mm/scripts/ping.sh", "192.168.0.1", "1.1.1.1"]
#   interval_s = 60
#   timeout_s = 30
set -u
[ $# -gt 0 ] || set -- 1.1.1.1 8.8.8.8

echo '{"describe": [{"id": "latency", "title": "Ping", "unit": "ms", "kind": "gauge", "labels": ["host"], "warn": 100, "crit": 300}, {"id": "loss", "title": "Packet loss", "unit": "%", "kind": "gauge", "labels": ["host"], "min": 0, "max": 100, "warn": 5, "crit": 25}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

out=""
for host in "$@"; do
    # host names and addresses only: nothing that needs escaping in JSON
    case $host in *[!A-Za-z0-9.:-]*) echo "not a host: $host" >&2; exit 1 ;; esac
    result=$(ping -c 4 "$host" 2>/dev/null)
    loss=$(echo "$result" | sed -n 's/.* \([0-9.]*\)% packet loss.*/\1/p')
    [ -n "$loss" ] || loss=100
    # Linux: rtt min/avg/max/mdev = 1/2/3/4 ms; macOS: round-trip min/avg/max/stddev = ...
    avg=$(echo "$result" | sed -n 's|.*= [0-9.]*/\([0-9.]*\)/.*|\1|p')
    out="$out{\"id\": \"loss\", \"labels\": {\"host\": \"$host\"}, \"value\": $loss}, "
    [ -n "$avg" ] && out="$out{\"id\": \"latency\", \"labels\": {\"host\": \"$host\"}, \"value\": $avg}, "
done
echo "{\"samples\": [${out%, }]}"
