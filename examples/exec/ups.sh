#!/bin/sh
# UPS: battery charge, minutes left, load, and whether it's on battery, from Network UPS Tools
# (upsc). Running on battery shows red, so it raises an alert straight away. Linux and macOS.
# Arguments: [ups name] (default ups@localhost; `upsc -l` lists them)
#
# Runs on: Linux, macOS
#
#   [[exec]]
#   name = "ups"
#   command = ["/usr/local/lib/mm/scripts/ups.sh", "ups@localhost"]
#   interval_s = 30
#   timeout_s = 10
set -u
UPS=${1:-ups@localhost}

echo '{"describe": [{"id": "battery", "title": "UPS battery", "unit": "%", "kind": "gauge", "min": 0, "max": 100}, {"id": "runtime", "title": "UPS time left", "unit": "s", "kind": "gauge"}, {"id": "load", "title": "UPS load", "unit": "%", "kind": "gauge", "min": 0, "max": 100, "warn": 80, "crit": 95}, {"id": "on_battery", "title": "On battery", "kind": "gauge", "min": 0, "max": 1, "crit": 1}, {"id": "status", "title": "UPS status", "kind": "state"}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

command -v upsc >/dev/null || { echo "upsc isn't installed (Network UPS Tools)" >&2; exit 1; }
data=$(upsc "$UPS" 2>/dev/null) || { echo "upsc can't read $UPS" >&2; exit 1; }
get() { echo "$data" | sed -n "s/^$1: //p"; }

status=$(get ups.status)
case $status in
    *OB*LB* | *LB*OB*) text="battery low" ;;
    *OB*) text="on battery" ;;
    *OL*) text="on mains" ;;
    *) text="unknown" ;;
esac
case $status in *OB*) on=1 ;; *) on=0 ;; esac

out="{\"id\": \"on_battery\", \"value\": $on}, {\"id\": \"status\", \"text\": \"$text\"}"
for pair in battery:battery.charge runtime:battery.runtime load:ups.load; do
    v=$(get "${pair#*:}")
    case $v in '' | *[!0-9.]*) ;; *) out="$out, {\"id\": \"${pair%%:*}\", \"value\": $v}" ;; esac
done
echo "{\"samples\": [$out]}"
