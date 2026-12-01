#!/bin/bash
# Builds mm-core (dashboard included) on the Mac, signs it, and installs or updates it.
# First install: scripts/mac-build.sh --role both   (any `mm-core install` options)
#
# Why sign: macOS remembers permissions such as "find devices on local networks" by who signed a
# program. An unsigned program is known only by its exact bytes, so every update asked again.
#
# Signs with the first "Developer ID Application" identity in your keychain, or MM_SIGN_IDENTITY.
# The first run may ask to let codesign use the key: choose Always Allow.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "==> mm-app $(scripts/version.sh) ($(git rev-parse --short HEAD))"
(cd ui && npm ci --no-audit --no-fund --no-update-notifier && npm run build)
cargo build --release -p mm-core

IDENTITY="${MM_SIGN_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"$/\1/p' | head -1)}"
if [ -z "$IDENTITY" ]; then
    echo "No Developer ID Application identity in the keychain; set MM_SIGN_IDENTITY." >&2
    exit 1
fi
codesign --force --sign "$IDENTITY" --identifier io.github.atchett.mm-core \
    --options runtime --timestamp target/release/mm-core
codesign --verify --strict target/release/mm-core

# a release wants the signed build only (MM_NO_INSTALL=1)
[ "${MM_NO_INSTALL:-}" = 1 ] && exit 0

# installs if mm-core isn't installed yet (extra arguments go to install: --role, --pair HOST CODE)
if target/release/mm-core status | grep -q "service: not installed"; then
    target/release/mm-core install "$@"
else
    target/release/mm-core update
fi
