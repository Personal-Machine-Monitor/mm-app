#!/bin/sh
# Backups: hours since anything in each folder last changed, and the folder's size. A backup that
# stops running shows amber after 26 hours and red after 48. Linux and macOS. Arguments: folders
#
# On Linux mm-core can't see inside /home (its service is kept out of it), and every folder must
# be readable by the mm user.
#
# Runs on: Linux, macOS
#
#   [[exec]]
#   name = "backups"
#   command = ["/usr/local/lib/mm/scripts/backup-age.sh", "/mnt/backup/nightly"]
#   interval_s = 900
#   timeout_s = 120
set -u
[ $# -gt 0 ] || { echo "give the folders to check" >&2; exit 1; }

echo '{"describe": [{"id": "age", "title": "Newest backup", "unit": "h", "kind": "gauge", "labels": ["folder"], "warn": 26, "crit": 48, "help": "Hours since the newest file in the folder changed."}, {"id": "size", "title": "Backup size", "unit": "By", "kind": "gauge", "labels": ["folder"]}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

# a file's modification time: GNU stat (Linux), then BSD stat (macOS)
if stat -c %Y / >/dev/null 2>&1; then MTIME="stat -c %Y"; else MTIME="stat -f %m"; fi
now=$(date +%s)
out=""
for dir in "$@"; do
    case $dir in *'"'* | *'\'*) echo "a folder name with \" or \\ in it: $dir" >&2; exit 1 ;; esac
    [ -d "$dir" ] || { echo "can't see the folder $dir" >&2; exit 1; }
    newest=$(find "$dir" -type f -exec $MTIME {} + 2>/dev/null | sort -n | tail -n 1)
    kib=$(du -sk "$dir" 2>/dev/null | cut -f1)
    out="$out{\"id\": \"size\", \"labels\": {\"folder\": \"$dir\"}, \"value\": $(( ${kib:-0} * 1024 ))}, "
    if [ -n "$newest" ]; then
        hours=$(awk -v n="$now" -v t="$newest" 'BEGIN { printf "%.1f", (n - t) / 3600 }')
        out="$out{\"id\": \"age\", \"labels\": {\"folder\": \"$dir\"}, \"value\": $hours}, "
    fi
done
echo "{\"samples\": [${out%, }]}"
