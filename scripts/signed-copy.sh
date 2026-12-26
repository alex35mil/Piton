#!/usr/bin/env bash
# Copies this checkout's debug piton to a path of its own, signs the copy (scripts/sign-debug.sh), and prints its path.
# For a host run that needs the signature, or the same build, for longer than a moment: every `cargo build` in the
# checkout, a sandboxed one included, puts Cargo's unsigned binary back at `cli/target/debug/piton`.
# Each call makes a new folder, so runs never share a copy. The caller removes the folder when it ends; one that a killed
# run left behind is removed here a day later.
# Usage: piton=$(bash scripts/signed-copy.sh); trap 'rm -rf "$(dirname "$piton")"' EXIT
set -euo pipefail

target=$(cd "$(dirname "$0")/../cli/target" && pwd -P)
copies="$target/signed"
mkdir -p "$copies"
find "$copies" -mindepth 1 -maxdepth 1 -type d -mmin +1440 -exec rm -rf {} +
folder=$(mktemp -d "$copies/XXXXXX")
trap 'rm -rf "$folder"' EXIT
cp "$target/debug/piton" "$folder/piton"
bash "$(dirname "$0")/sign-debug.sh" "$folder/piton" >&2
trap - EXIT
echo "$folder/piton"
