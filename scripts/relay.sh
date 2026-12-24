#!/usr/bin/env bash
# Runs the relay on this Mac (relay/src/node.ts), with each app's key from fnox: this checkout's fnox files name them,
# and the keys reach only the relay's own environment. Host only: a sandbox can't read a secret store.
set -euo pipefail
cd "$(dirname "$0")/.."
loaded=0
while read -r name; do
  if key=$(fnox --non-interactive --if-missing error get "$name" 2>/dev/null); then
    export "$name=$key"
    loaded=$((loaded + 1))
  else
    echo "relay: fnox has no $name: its app gets no notifications from here" >&2
  fi
done < <(node -p 'require("./relay/src/apps.json").apps.map((app) => app.secret).join("\n")')
unset key
[ "$loaded" -gt 0 ] || { echo "error: fnox read none of the keys; check \`fnox get\` in this folder" >&2; exit 1; }
exec node relay/src/node.ts
