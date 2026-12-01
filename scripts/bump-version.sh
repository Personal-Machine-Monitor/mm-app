#!/bin/sh
# Raises the version everywhere it's written: `scripts/bump-version.sh` adds one to the last
# number, `scripts/bump-version.sh 0.2.0` sets it. scripts/version.sh reads it back; the desktop
# app's installers take theirs from app/Cargo.toml (tauri.conf.json has none on purpose).
set -eu
cd "$(dirname "$0")/.."
old=$(sh scripts/version.sh plain)
new=${1:-$(echo "$old" | awk -F. '{ printf "%d.%d.%d", $1, $2, $3 + 1 }')}
for f in core/Cargo.toml app/Cargo.toml; do
    sed -i.bak "1,/^version = /s/^version = \".*\"/version = \"$new\"/" "$f" && rm "$f.bak"
done
(cd ui && npm version "$new" --no-git-tag-version --allow-same-version >/dev/null)
# the lock files carry the version too
cargo update -p mm-core --offline -q
(cd app && cargo update -p mm-desktop --offline -q)
# Nothing else may carry the version: a committed file that does (api/openapi.yaml once did)
# goes stale with every bump and fails a check later. Say where, rather than leave it to the tests.
if [ "$old" != "$new" ] && stale=$(git grep -l -F "$old" -- . ':!*.lock' ':!ui/package-lock.json'); then
    echo "these committed files still say $old; take the version out of them:" >&2
    echo "$stale" >&2
    exit 1
fi
echo "$old -> $new"
