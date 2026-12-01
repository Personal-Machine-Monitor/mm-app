#!/bin/sh
# Docker: each container's state, CPU and memory, and how many are running. Linux; needs the
# docker command.
#
# WARNING: mm-core can only ask Docker if its account may use the Docker socket, and access to
# that socket is as good as root (anyone who controls mm-core could start a container with the
# whole disk in it). Give it only on a machine where that's acceptable:
#   sudo usermod -aG docker mm && sudo systemctl restart mm-core
# and add SupplementaryGroups=docker to the service (sudo systemctl edit mm-core).
#
# Runs on: Linux
#
#   [[exec]]
#   name = "docker"
#   command = ["/usr/local/lib/mm/scripts/docker.sh"]
#   interval_s = 30
#   timeout_s = 20
set -u

echo '{"describe": [{"id": "running", "title": "Containers running", "kind": "gauge"}, {"id": "state", "title": "Container state", "kind": "state", "labels": ["container"]}, {"id": "cpu", "title": "Container CPU", "unit": "%", "kind": "gauge", "labels": ["container"], "help": "100% is one whole core."}, {"id": "memory", "title": "Container memory", "unit": "%", "kind": "gauge", "labels": ["container"], "min": 0, "max": 100, "warn": 85, "crit": 95}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

command -v docker >/dev/null || { echo "docker isn't installed" >&2; exit 1; }
states=$(docker ps -a --format '{{.Names}} {{.State}}' 2>&1) || { echo "can't ask Docker: $states" >&2; exit 1; }
stats=$(docker stats --no-stream --format '{{.Name}} {{.CPUPerc}} {{.MemPerc}}' 2>/dev/null)

# container names are letters, digits and _ . - only, so they need no escaping
out=""
running=0
while read -r name state; do
    [ -n "$name" ] || continue
    [ "$state" = running ] && running=$((running + 1))
    out="$out{\"id\": \"state\", \"labels\": {\"container\": \"$name\"}, \"text\": \"$state\"}, "
done <<EOF
$states
EOF
while read -r name cpu mem; do
    [ -n "$name" ] || continue
    cpu=${cpu%\%} mem=${mem%\%}
    # "--" while a container starts or stops
    case $cpu$mem in '' | *[!0-9.]*) continue ;; esac
    out="$out{\"id\": \"cpu\", \"labels\": {\"container\": \"$name\"}, \"value\": $cpu}, "
    out="$out{\"id\": \"memory\", \"labels\": {\"container\": \"$name\"}, \"value\": $mem}, "
done <<EOF
$stats
EOF
echo "{\"samples\": [$out{\"id\": \"running\", \"value\": $running}]}"
