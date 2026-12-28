#!/usr/bin/env bash
# Replaces the dev instance and starts its daemon (docs/development.md, "Testing a branch beside your Piton"), without the
# app. Host only; the caller checks.
# Usage: bash scripts/dev-daemon.sh <a signed copy of piton (scripts/signed-copy.sh)> [seed]
set -euo pipefail

seed=()
[ -z "${2:-}" ] || seed=(--seed "$2")
# The app first: it keeps its unsent work in the folder the new instance replaces.
bash "$(dirname "$0")/quit-dev-app.sh"
"$1" dev up ${seed[@]+"${seed[@]}"}
