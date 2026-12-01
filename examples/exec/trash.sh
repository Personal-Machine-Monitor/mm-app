#!/bin/sh
# Trash: how much is in the Trash, and how many items. macOS, where mm-core runs as you.
#
# macOS asks before any program reads the Trash: give mm-core Full Disk Access (System Settings →
# Privacy & Security → Full Disk Access) or this reports an error. On Linux mm-core runs as its
# own account and can't see anyone's Trash, so this doesn't apply there.
#
# Runs on: macOS
#
#   [[exec]]
#   name = "trash"
#   command = ["/Users/you/Library/Application Support/mm/scripts/trash.sh"]
#   interval_s = 600
#   timeout_s = 60
set -u
TRASH="$HOME/.Trash"

echo '{"describe": [{"id": "size", "title": "Trash size", "unit": "By", "kind": "gauge"}, {"id": "items", "title": "Items in the Trash", "kind": "gauge"}]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0

items=$(ls -A "$TRASH" 2>/dev/null | wc -l) || true
ls "$TRASH" >/dev/null 2>&1 || { echo "can't read $TRASH (give mm-core Full Disk Access)" >&2; exit 1; }
kib=$(du -sk "$TRASH" 2>/dev/null | cut -f1)
echo "{\"samples\": [{\"id\": \"size\", \"value\": $(( ${kib:-0} * 1024 ))}, {\"id\": \"items\", \"value\": $(echo $items)}]}"
