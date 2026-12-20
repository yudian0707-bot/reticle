#!/usr/bin/env bash
# 01 · open a page, read the compact snapshot, print its title.
#
# Bash example (Git Bash on Windows works too).
# Prerequisite: `cargo build --release` (or the prebuilt zip on PATH).
#
#   bash examples/01-open-snapshot.sh [url]
#
set -euo pipefail

URL="${1:-https://example.com}"
AB="${AGENT_BROWSER_BIN:-agent-browser}"

# A Space = isolated kernel process + profile + debug port. Reused across calls.
SPACE="demo"

"$AB" --space "$SPACE" open "$URL"
echo "--- title ---"
"$AB" --space "$SPACE" title
echo "--- snapshot (compact text, first 40 lines) ---"
"$AB" --space "$SPACE" snapshot --format text | head -40
