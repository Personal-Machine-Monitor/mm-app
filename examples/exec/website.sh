#!/bin/sh
# Websites: whether each URL answers, and how long it takes. A site that's down shows red, so it
# raises an alert straight away. Linux and macOS; needs curl. Arguments: URLs
#
# Runs on: Linux, macOS
#
#   [[exec]]
#   name = "sites"
#   command = ["/usr/local/lib/mm/scripts/website.sh", "https://example.com", "http://192.168.0.50:8080/health"]
#   interval_s = 60
#   timeout_s = 50
set -u
[ $# -gt 0 ] || { echo "give the URLs to check" >&2; exit 1; }

echo '{"describe": [{"id": "down", "title": "Site down", "kind": "gauge", "labels": ["url"], "min": 0, "max": 1, "crit": 1, "help": "1 when the site gives no answer, or an error (HTTP 400 and over)."}, {"id": "response", "title": "Response time", "unit": "ms", "kind": "gauge", "labels": ["url"], "warn": 1000, "crit": 3000}, {"id": "status", "title": "HTTP status", "kind": "state", "labels": ["url"]}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

out=""
for url in "$@"; do
    # " and \ would need escaping in JSON; real URLs don't have them
    case $url in *'"'* | *'\'*) echo "not a URL: $url" >&2; exit 1 ;; esac
    if r=$(curl -s -o /dev/null --max-time 15 -w '%{http_code} %{time_total}' "$url"); then
        code=${r% *}
        ms=$(echo "$r" | awk '{ printf "%.0f", $2 * 1000 }')
        down=0
        [ "$code" -ge 400 ] && down=1
        out="$out{\"id\": \"response\", \"labels\": {\"url\": \"$url\"}, \"value\": $ms}, "
        status="HTTP $code"
    else
        down=1
        status="no answer"
    fi
    out="$out{\"id\": \"down\", \"labels\": {\"url\": \"$url\"}, \"value\": $down}, "
    out="$out{\"id\": \"status\", \"labels\": {\"url\": \"$url\"}, \"text\": \"$status\"}, "
done
echo "{\"samples\": [${out%, }]}"
