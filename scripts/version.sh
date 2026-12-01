#!/bin/sh
# Prints this build's version: the one in core/Cargo.toml, which scripts/bump-version.sh raises
# with each change, so cargo, npm and the installers all print the same number. Uncommitted
# changes add "+dev", so a build made from them can't pass for the committed one with that
# number, unless run as `version.sh plain` (installers want a plain number).
cd "$(dirname "$0")/.." || exit 1
version=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)"/\1/p' core/Cargo.toml | head -1)
dirty=$(git status --porcelain --untracked-files=no 2>/dev/null)
[ "$1" = plain ] && dirty=
echo "$version${dirty:++dev}"
