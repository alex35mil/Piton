#!/usr/bin/env bash
# The local relay as a launchd user agent, like the daemon's: it starts at login, and again whenever it stops.
#
#   scripts/relay-service.sh install     copy it out of this checkout and (re)start it; no session is touched
#   scripts/relay-service.sh update      the same, only when it's installed (`mise run cli:install`)
#   scripts/relay-service.sh uninstall
#   scripts/relay-service.sh status
#
# It runs from a copy, never from the checkout: a branch switch or a deleted worker can't break it, and a sandboxed
# session, which can write the checkout, can't change what runs on the host. The copy has fnox files of its own, which name
# the key's place: the checkout's when they have the key's entry, else the ones it has (a worker's may be older than the
# entry). The key is read at each start and is never on disk.
set -euo pipefail
cd "$(dirname "$0")/.."

label=com.alex35mil.piton.relay
agent="gui/$(id -u)/$label"
plist="$HOME/Library/LaunchAgents/$label.plist"
copy="${XDG_DATA_HOME:-$HOME/.local/share}/piton/relay"
log="$HOME/.local/state/piton/logs/relay/current.log"
port=7360
fnox_files=(fnox.toml fnox.local.toml)
# The key's entry in them, as an inline value or a table of its own (`secret` in scripts/relay.sh).
key_entry='^[[:space:]]*(PITON_LOCAL_APNS_KEY[[:space:]]*=|\[secrets\.PITON_LOCAL_APNS_KEY\])'

if [ -x cli/target/debug/piton ] && [ "$(cli/target/debug/piton sandbox inside)" = true ]; then
  echo "error: the relay's service is host-only" >&2
  exit 1
fi

answers() { curl -s -o /dev/null --max-time 2 "http://127.0.0.1:$port/"; }

stop() {
  launchctl bootout "$agent" 2>/dev/null || true
  for _ in $(seq 50); do
    launchctl print "$agent" >/dev/null 2>&1 || return 0
    sleep 0.2
  done
  echo "error: the running relay didn't stop" >&2
  exit 1
}

# Gives the copy this checkout's fnox files, all or none: they work together, and one left from before could win over them.
take_fnox_files() {
  local file
  if ! grep -Eqs "$key_entry" "${fnox_files[@]}"; then
    echo "the relay keeps the fnox files it has: this checkout's have no PITON_LOCAL_APNS_KEY"
    return
  fi
  for file in "${fnox_files[@]}"; do
    rm -f "$copy/$file"
    [ ! -f "$file" ] || install -m 600 "$file" "$copy/$file"
  done
}

set_up() {
  stop
  if answers; then
    echo "error: something else is on port $port: stop \`mise run relay:local\` first" >&2
    exit 1
  fi
  rm -rf "$copy/relay" "$copy/scripts"
  mkdir -p "$copy/relay" "$copy/scripts" "$(dirname "$log")" "$(dirname "$plist")"
  cp -R relay/src relay/package.json "$copy/relay/"
  cp scripts/relay.sh "$copy/scripts/"
  take_fnox_files
  # The agent's program: macOS shows its file name in Login Items. It goes through a login shell, since launchd's
  # environment is minimal, and node and fnox are on the user's PATH. The log starts over with each start, so one that
  # keeps failing doesn't fill it.
  cat >"$copy/piton-relay" <<START
#!/bin/bash
exec "\${SHELL:-/bin/zsh}" -l -c "exec bash '$copy/scripts/relay.sh' local >'$log' 2>&1"
START
  chmod 755 "$copy/piton-relay"
  cat >"$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>$label</string>
    <key>ProgramArguments</key>
    <array>
        <string>$copy/piton-relay</string>
    </array>
    <key>WorkingDirectory</key>
    <string>$copy</string>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>15</integer>
</dict>
</plist>
PLIST
  : >"$log"
  launchctl bootstrap "gui/$(id -u)" "$plist"
  for _ in $(seq 45); do
    if answers; then
      echo "the local relay runs at http://127.0.0.1:$port and starts at login; log: $log"
      return 0
    fi
    sleep 1
  done
  echo "error: the relay is installed but isn't answering yet; launchd keeps trying. Its log ($log):" >&2
  tail -5 "$log" >&2
  exit 1
}

case "${1:-}" in
  install) set_up ;;
  update) [ ! -f "$plist" ] || set_up ;;
  uninstall)
    stop
    rm -f "$plist"
    rm -rf "$copy"
    echo "the local relay is removed"
    ;;
  status)
    if [ ! -f "$plist" ]; then
      echo "not installed: \`mise run relay:install\`"
      exit 1
    fi
    if answers; then echo "running at http://127.0.0.1:$port"; else echo "not answering; launchd keeps trying"; fi
    tail -5 "$log"
    ;;
  *)
    echo "usage: scripts/relay-service.sh install|update|uninstall|status" >&2
    exit 2
    ;;
esac
