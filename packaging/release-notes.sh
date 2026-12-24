#!/bin/sh
# Prints the section of CHANGELOG.md for one version: release-notes.sh 0.1.0
set -eu
cd "$(dirname "$0")/.."
notes=$(awk -v heading="## $1" '
    /^## / { on = ($0 == heading || index($0, heading " ") == 1); next }
    on' CHANGELOG.md)
if [ -z "$notes" ]; then
    echo "CHANGELOG.md has no section \"## $1\"" >&2
    exit 1
fi
printf '%s\n' "$notes"
