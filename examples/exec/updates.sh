#!/bin/sh
# Updates: how many package updates are waiting, how many are security fixes, and whether the
# machine needs a restart for ones already installed. Linux (apt or dnf).
#
# It only reads what the package manager already knows (apt's daily timer refreshes that), so it
# needs no root and installs nothing.
#
# Runs on: Linux
#
#   [[exec]]
#   name = "updates"
#   command = ["/usr/local/lib/mm/scripts/updates.sh"]
#   interval_s = 3600
#   timeout_s = 120
set -u

echo '{"describe": [{"id": "pending", "title": "Updates waiting", "kind": "gauge"}, {"id": "security", "title": "Security updates waiting", "kind": "gauge", "warn": 1}, {"id": "reboot", "title": "Restart needed", "kind": "gauge", "min": 0, "max": 1, "warn": 1, "help": "1 when installed updates need a restart to take effect."}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

if command -v apt-get >/dev/null; then
    # a dry run: lists what an upgrade would install, without the lock or root
    list=$(apt-get -s -o Debug::NoLocking=true upgrade 2>/dev/null | grep '^Inst ')
    pending=$(printf '%s' "$list" | grep -c '^Inst ')
    security=$(printf '%s' "$list" | grep -ci 'security')
elif command -v dnf >/dev/null; then
    pending=$(dnf -q --cacheonly check-update 2>/dev/null | grep -c '^[A-Za-z0-9]')
    security=$(dnf -q --cacheonly updateinfo list --security 2>/dev/null | grep -c '^[A-Z]')
else
    echo "neither apt nor dnf is here" >&2
    exit 1
fi
reboot=0
[ -f /var/run/reboot-required ] && reboot=1
# dnf: needs-restarting (dnf-utils) says so with exit code 1
command -v needs-restarting >/dev/null && ! needs-restarting -r >/dev/null 2>&1 && reboot=1

echo "{\"samples\": [{\"id\": \"pending\", \"value\": $pending}, {\"id\": \"security\", \"value\": $security}, {\"id\": \"reboot\", \"value\": $reboot}]}"
