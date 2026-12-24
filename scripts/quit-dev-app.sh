#!/usr/bin/env bash
# Quits Piton Dev, whichever checkout built it, and waits until it's gone. Never the installed Piton: its process has
# another name (`Piton`), matched whole.
set -euo pipefail

app="Piton Dev"
pgrep -qx "$app" || exit 0
osascript -e 'tell application id "com.alex35mil.piton.macos.dev" to quit' >/dev/null 2>&1 || true
for _ in $(seq 50); do
  pgrep -qx "$app" || exit 0
  sleep 0.1
done
# It didn't quit in 5 s (a hung build): its unsent work is thrown away with the instance anyway.
pkill -x "$app" || true
for _ in $(seq 20); do
  pgrep -qx "$app" || exit 0
  sleep 0.1
done
echo "error: $app is still running" >&2
exit 1
