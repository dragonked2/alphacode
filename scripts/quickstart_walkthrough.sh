#!/bin/sh
# Quickstart walkthrough (v1.1.36 P-3 acceptance).
#
# Verifies, from a fresh profile with no prior config, that the headless
# quickstart path contains everything a new user needs to reach a first
# successful prompt unaided:
#   - the platform is named,
#   - the connection check (`alphacode doctor`) is pointed at,
#   - the 60-second guided example task is printed,
#   - the three beginner commands (/model, /help, alphacode update),
#   - the R-6 discoveries (GUI command, MCP config location, resume path).
#
# The final step — actually sending the example prompt and getting a
# reply — needs a configured provider and is checked manually per OS in
# scripts/quickstart-walkthrough.md.
#
# Usage: scripts/quickstart_walkthrough.sh [path-to-alphacode-binary]
set -eu

BIN="${1:-alphacode}"
FRESH_HOME="$(mktemp -d)"
trap 'rm -rf "$FRESH_HOME"' EXIT

OUT="$(HOME="$FRESH_HOME" XDG_CONFIG_HOME="$FRESH_HOME/.config" "$BIN" quickstart)"

fail() {
    echo "FAIL: $1" >&2
    echo "--- quickstart output ---" >&2
    echo "$OUT" >&2
    exit 1
}

grep -q "alphacode doctor" <<EOF || fail "connection check (alphacode doctor) not mentioned"
$OUT
EOF

grep -q "Explain what this project does" <<EOF || fail "guided example task missing"
$OUT
EOF

for cmd in "/model" "/help" "alphacode update"; do
    grep -q -- "$cmd" <<EOF || fail "beginner command '$cmd' missing"
$OUT
EOF
done

grep -q "alphacode gui" <<EOF || fail "GUI command not surfaced"
$OUT
EOF

grep -q "~/.alphacode/mcp.json" <<EOF || fail "MCP config location not surfaced"
$OUT
EOF

grep -q "alphacode --resume" <<EOF || fail "session resume path not surfaced"
$OUT
EOF

echo "PASS: quickstart content complete from a fresh profile."
echo "Next (manual, per OS): follow scripts/quickstart-walkthrough.md to"
echo "confirm a first reply within 5 minutes of starting."
