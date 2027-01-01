#!/bin/sh
# Fake `fnox` for tests (set as `[integrations.fnox] command`), mimicking fnox 1.48's output. What it does is decided by files
# in `FAKE_FNOX_DIR` (the daemon's environment; without it, the script's own folder), which its daemon's commands also read
# and write:
# - `fake-fnox-no-proxy`: no `[proxy]` applies (`proxy rules` fails with fnox's message);
# - `fake-fnox-broken`: the config is invalid (`proxy rules` and `proxy run` fail);
# - `fake-fnox-missing`: one secret name per line that fnox can't read: `proxy run` warns about each, as fnox does,
#   and starts the command anyway.
# - `fake-fnox-daemon`: fnox's daemon runs (`daemon status --json` says so, and `daemon clear` works); without it,
#   `daemon clear` fails as fnox 1.50 does with no daemon, and starts nothing.
# - `fake-fnox-stuck`: that daemon hangs on a read while the file is there: so does everything that waits for it, which
#   is `proxy run` without `--no-daemon`, and `daemon clear`.
# - `fake-fnox-queue`: that daemon's queue is long while the file is there: `proxy run` without `--no-daemon` waits, and
#   `daemon clear` gets its turn.
# - `fake-fnox-direct-seconds`: how long `proxy run --no-daemon` takes to read.
# - `fake-fnox-silent`: the secret store never answers while the file is there: `proxy run --no-daemon` hangs too.
# - `fake-fnox-starts-daemon`: `proxy run` without `--no-daemon` starts a daemon process, as fnox does when none runs:
#   its child, in a session of its own. Its pid goes to `fake-fnox-daemon-pid`; it ends when the file is gone.
# - `fake-fnox-hands-token`: `proxy run` puts its launch token in `fake-fnox-launch-token`, before it reads anything.
# - `fake-fnox-loses-token`: `proxy run` starts the command with a launch token the daemon never made.
# - `fake-fnox-rules`: more lines for `proxy rules`.
# - `fake-fnox-secret`: the value of every secret, instead of `secret`.
# `proxy rules` lists one secret rule, GITHUB_TOKEN for api.github.com.
# `proxy run` sets FAKE_FNOX=1 and a placeholder in GITHUB_TOKEN, records its arguments in `fake-fnox-args`, and
# whether it saw PITON_WORKSPACE_MARKER in `fake-fnox-env`; each start appends a line to `fake-fnox-starts`: how it reads
# its secrets, `daemon` or `direct`; and its pid to `fake-fnox-pids`.
# `daemon clear` appends its arguments to `fake-fnox-cleared`. Every call appends its command to `fake-fnox-commands`.
# `config-files` lists `fake-fnox-imported` too while it's there, and fails while it or the folder's `fnox.toml` says `broken`.
: "${FAKE_FNOX_DIR:=$(cd "$(dirname "$0")" && pwd)}"
reading=daemon
while [ "$#" -gt 0 ]; do
    case "$1" in
    --non-interactive) shift ;;
    --no-daemon)
        reading=direct
        shift
        ;;
    *) break ;;
    esac
done

# Hangs while `$1` is in FAKE_FNOX_DIR.
hang_while() {
    while [ -e "$FAKE_FNOX_DIR/$1" ]; do sleep 0.1; done
}

echo "$1 $2" >> "$FAKE_FNOX_DIR/fake-fnox-commands"
case "$1 $2" in
"proxy rules")
    if [ -e "$FAKE_FNOX_DIR/fake-fnox-no-proxy" ]; then
        echo 'Error: fnox::config::error' >&2
        echo '  × Configuration error: No [proxy] configuration found; add one or more' >&2
        exit 1
    fi
    if [ -e "$FAKE_FNOX_DIR/fake-fnox-broken" ]; then
        echo 'Error: fnox::config::invalid_toml' >&2
        echo '  × unknown field `hosts`' >&2
        exit 1
    fi
    echo 'egress: Permissive'
    echo 'audit: true'
    echo 'GITHUB_TOKEN -> https://api.github.com methods=* paths=* header=authorization env=GITHUB_TOKEN'
    cat "$FAKE_FNOX_DIR/fake-fnox-rules" 2>/dev/null
    true
    ;;
"daemon status")
    if [ -e "$FAKE_FNOX_DIR/fake-fnox-daemon" ]; then
        echo '{"running": true, "entries": []}'
    else
        echo '{"running": false}'
    fi
    ;;
"daemon clear")
    shift 2
    if [ ! -e "$FAKE_FNOX_DIR/fake-fnox-daemon" ]; then
        echo 'Error: fnox::config::error' >&2
        echo '  × Configuration error: Failed to connect to fnox daemon at /tmp/fnox-501/fnox/0-fnoxd.sock: Connection refused (os error 61)' >&2
        exit 1
    fi
    hang_while fake-fnox-stuck
    echo "clear $*" >> "$FAKE_FNOX_DIR/fake-fnox-cleared"
    ;;
"--if-missing error")
    echo "$reading" >> "$FAKE_FNOX_DIR/fake-fnox-gets"
    pwd >> "$FAKE_FNOX_DIR/fake-fnox-got-in"
    hang_while fake-fnox-get
    cat "$FAKE_FNOX_DIR/fake-fnox-secret" 2>/dev/null || echo secret
    ;;
"daemon serve")
    hang_while fake-fnox-starts-daemon
    ;;
"config-files "*)
    if grep -q broken "$PWD/fnox.toml" "$FAKE_FNOX_DIR/fake-fnox-imported" 2>/dev/null; then
        echo 'Error: fnox::config::invalid_toml' >&2
        exit 1
    fi
    echo "$FAKE_FNOX_DIR/fake-fnox-config/config.toml"
    [ -e "$PWD/fnox.toml" ] && echo "$PWD/fnox.toml"
    [ -e "$FAKE_FNOX_DIR/fake-fnox-imported" ] && echo "$FAKE_FNOX_DIR/fake-fnox-imported"
    true
    ;;
"proxy run")
    shift 2
    printf '%s\n' "$@" > "$FAKE_FNOX_DIR/fake-fnox-args"
    # What fnox itself sees: the daemon's base environment, never the workspace's.
    printf '%s\n' "FNOX_SEES_MARKER=${PITON_WORKSPACE_MARKER-unset}" > "$FAKE_FNOX_DIR/fake-fnox-env"
    echo "$reading" >> "$FAKE_FNOX_DIR/fake-fnox-starts"
    echo "$$" >> "$FAKE_FNOX_DIR/fake-fnox-pids"
    if [ -e "$FAKE_FNOX_DIR/fake-fnox-hands-token" ]; then
        printf '%s' "$PITON_LAUNCH_TOKEN" > "$FAKE_FNOX_DIR/fake-fnox-launch-token.part"
        mv "$FAKE_FNOX_DIR/fake-fnox-launch-token.part" "$FAKE_FNOX_DIR/fake-fnox-launch-token"
    fi
    [ -e "$FAKE_FNOX_DIR/fake-fnox-loses-token" ] && export PITON_LAUNCH_TOKEN=lost
    [ "$1" = --no-sandbox ] && shift
    [ "$1" = -- ] && shift
    if [ "$reading" = daemon ]; then
        if [ -e "$FAKE_FNOX_DIR/fake-fnox-starts-daemon" ] && [ ! -e "$FAKE_FNOX_DIR/fake-fnox-daemon-pid" ]; then
            /usr/bin/perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' "$0" daemon serve < /dev/null > /dev/null 2>&1 &
            echo "$!" > "$FAKE_FNOX_DIR/fake-fnox-daemon-pid"
        fi
        hang_while fake-fnox-stuck
        hang_while fake-fnox-queue
    else
        [ -e "$FAKE_FNOX_DIR/fake-fnox-direct-seconds" ] && sleep "$(cat "$FAKE_FNOX_DIR/fake-fnox-direct-seconds")"
        hang_while fake-fnox-silent
    fi
    if [ -e "$FAKE_FNOX_DIR/fake-fnox-missing" ]; then
        while read -r name; do
            printf '\033[2m2026-11-18T18:45:38.441779Z\033[0m \033[33m WARN\033[0m fnox_core::secret_resolver: Error resolving secret '\''%s'\'': op: not signed in\n' "$name" >&2
        done < "$FAKE_FNOX_DIR/fake-fnox-missing"
        while read -r name; do
            printf '2026-11-18T18:45:38.442312Z  WARN fnox::commands::proxy: fnox proxy: '\''%s'\'' is not set; requests that need it are refused until it is (for example, run `fnox set %s`)\n' "$name" "$name" >&2
        done < "$FAKE_FNOX_DIR/fake-fnox-missing"
    fi
    # fnox stays, with its command as its child.
    if [ -e "$FAKE_FNOX_DIR/fake-fnox-starts-daemon" ]; then
        FAKE_FNOX=1 GITHUB_TOKEN=fnox_proxy_0000 "$@"
        exit
    fi
    FAKE_FNOX=1 GITHUB_TOKEN=fnox_proxy_0000 exec "$@"
    ;;
*)
    echo "fake fnox: unsupported command $*" >&2
    exit 1
    ;;
esac
