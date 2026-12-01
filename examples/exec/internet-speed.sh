#!/bin/sh
# Internet speed: download and upload speed, and the time to reach the test server, measured
# against Cloudflare's speed test (speed.cloudflare.com). Linux and macOS; needs curl.
#
# Each run moves about 30 MB (25 down, 5 up), so hourly is about 720 MB a day. Smaller sizes use
# less but read lower on fast connections. Arguments: [download MB] [upload MB]
#
# Runs on: Linux, macOS
#
#   [[exec]]
#   name = "internet"
#   command = ["/usr/local/lib/mm/scripts/internet-speed.sh", "25", "5"]
#   interval_s = 3600
#   timeout_s = 120
set -u
DOWN_MB=${1:-25}
UP_MB=${2:-5}
URL=https://speed.cloudflare.com

echo '{"describe": [{"id": "download", "title": "Download speed", "unit": "bit/s", "kind": "gauge", "help": "Measured against speed.cloudflare.com."}, {"id": "upload", "title": "Upload speed", "unit": "bit/s", "kind": "gauge"}, {"id": "latency", "title": "Internet latency", "unit": "ms", "kind": "gauge", "warn": 100, "crit": 300, "help": "Time to open a connection to the speed test server: the best of three."}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

command -v curl >/dev/null || { echo "curl isn't installed" >&2; exit 1; }

# TCP connect time, the best of three, in ms
best=""
for _ in 1 2 3; do
    t=$(curl -s -o /dev/null --max-time 10 -w '%{time_connect} %{time_namelookup}' "$URL/__down?bytes=0") || continue
    ms=$(echo "$t" | awk '{ printf "%.1f", ($1 - $2) * 1000 }')
    if [ -z "$best" ]; then best=$ms; else best=$(echo "$best $ms" | awk '{ print ($2 < $1) ? $2 : $1 }'); fi
done
[ -n "$best" ] || { echo "can't reach $URL" >&2; exit 1; }

# curl reports bytes per second; the dashboard shows bits
down=$(curl -s -o /dev/null --max-time 60 -w '%{speed_download}' "$URL/__down?bytes=$((DOWN_MB * 1000000))") \
    || { echo "the download test failed" >&2; exit 1; }
up=$(head -c $((UP_MB * 1000000)) /dev/zero | curl -s -o /dev/null --max-time 60 -w '%{speed_upload}' --data-binary @- "$URL/__up") \
    || { echo "the upload test failed" >&2; exit 1; }

awk -v d="$down" -v u="$up" -v l="$best" 'BEGIN {
    printf "{\"samples\": [{\"id\": \"download\", \"value\": %.0f}, {\"id\": \"upload\", \"value\": %.0f}, {\"id\": \"latency\", \"value\": %s}]}\n", d * 8, u * 8, l
}'
