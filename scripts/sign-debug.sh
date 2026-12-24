#!/usr/bin/env bash
# Signs a debug piton with the development identity, the same for every build in every checkout: a firewall tells
# programs apart by it, and the linker's ad hoc signature is new each time. Not the installed daemon's identifier, so what
# you allowed that one never extends to code under development.
# Does nothing in a sandbox (the keychain is closed there) or on a Mac without an Apple Development certificate: the ad
# hoc binary works as well.
# Usage: scripts/sign-debug.sh <piton>
set -euo pipefail

piton=$1
[ "$("$piton" sandbox inside)" != true ] || exit 0
# Output is read whole before it's matched: `grep -q` in a pipe ends it early, which `pipefail` takes for a failure.
identities=$(security find-identity -v -p codesigning)
[[ "$identities" == *'"Apple Development'* ]] || exit 0
if ! signed=$(codesign --force --sign "Apple Development" --identifier com.alex35mil.piton.daemon.dev "$piton" 2>&1); then
  echo "$signed" >&2
  echo "warning: couldn't sign $piton; a firewall may ask about this build" >&2
fi
codesign --verify --strict "$piton" || { echo "error: $piton isn't validly signed" >&2; exit 1; }
