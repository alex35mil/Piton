#!/usr/bin/env bash
# Runs one relay on this Mac (relay/src/node.ts), `dev` or `local`, with its app's key alone, read from fnox: this
# checkout's fnox files name it. Host only: a sandbox can't read a secret store.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  dev) secret=PITON_DEV_APNS_KEY ;;
  local) secret=PITON_LOCAL_APNS_KEY ;;
  *) echo "usage: scripts/relay.sh dev|local" >&2; exit 2 ;;
esac
# A secret store that never answers mustn't hold up the next try.
APNS_KEY=$(perl -e 'alarm 60; exec @ARGV or die "$ARGV[0] was not found\n"' fnox --non-interactive --if-missing error get "$secret")
export APNS_KEY
exec node relay/src/node.ts "$1"
