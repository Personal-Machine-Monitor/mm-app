#!/bin/sh
# Certificate expiry: days until each site's HTTPS certificate runs out. Linux and macOS; needs
# openssl. Arguments: host or host:port (443 if not given)
#
# Fewer days is worse, which the dashboard's colours can't show, so add an alert rule on the host:
#   mm-core alerts add exec.certs.days --below 14 --for 1
#
# Runs on: Linux, macOS
#
#   [[exec]]
#   name = "certs"
#   command = ["/usr/local/lib/mm/scripts/cert-expiry.sh", "example.com", "192.168.0.50:8443"]
#   interval_s = 21600
#   timeout_s = 60
set -u
[ $# -gt 0 ] || { echo "give the hosts to check" >&2; exit 1; }

echo '{"describe": [{"id": "days", "title": "Certificate expires in", "unit": "days", "kind": "gauge", "labels": ["host"]}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

command -v openssl >/dev/null || { echo "openssl isn't installed" >&2; exit 1; }
now=$(date +%s)
out=""
for target in "$@"; do
    case $target in *[!A-Za-z0-9.:-]*) echo "not a host: $target" >&2; exit 1 ;; esac
    host=${target%:*}
    port=443
    [ "$host" != "$target" ] && port=${target##*:}
    end=$(echo | openssl s_client -servername "$host" -connect "$host:$port" 2>/dev/null \
        | openssl x509 -noout -enddate 2>/dev/null | sed 's/^notAfter=//')
    [ -n "$end" ] || { echo "no certificate from $target" >&2; exit 1; }
    # GNU date (Linux), then BSD date (macOS)
    t=$(date -d "$end" +%s 2>/dev/null || date -j -f "%b %e %T %Y %Z" "$end" +%s 2>/dev/null) \
        || { echo "can't read the date $end" >&2; exit 1; }
    days=$(( (t - now) / 86400 ))
    out="$out{\"id\": \"days\", \"labels\": {\"host\": \"$target\"}, \"value\": $days}, "
done
echo "{\"samples\": [${out%, }]}"
