# Relay

Hands Piton's push notifications to Apple. A daemon sends every one to one address (`[notifications.push] relay`),
and the relay signs it, hands it to Apple, and says what came of it. No daemon and no app ever has a key.

**One relay, one Piton, one key.** A relay serves a Piton's iPhone and Mac apps, and refuses any other app:

| Relay | Serves | Runs | Address |
| --- | --- | --- | --- |
| dev | Piton Dev | `mise run relay:dev` | `http://127.0.0.1:7359` |
| local | Piton installed from a Mac | `mise run relay:install`, once | `http://127.0.0.1:7360` |
| production | Piton from TestFlight or the App Store | Cloudflare | not deployed yet |

- **`src/request.ts`:** the interface, `POST /v1/push`: `{to: {token, topic, environment}, push, badge}`, answered with
  `{result: "sent" | "gone" | "busy" | "down" | "refused", reason?}`. The daemon mirrors it in
  `cli/src/notifications/relay.rs`.
- **`src/relays.json`:** each relay's apps: their bundle IDs, how they're installed (`development` from a Mac, `production` from
  TestFlight or the App Store), and its key's ID. The key itself comes as `APNS_KEY`.
- **`src/relay.ts`, `src/apns.ts`:** the relay itself and Apple's side, in web standards only, so the same code runs
  everywhere. It keeps nothing, and logs no text, token, or key.
- **`src/node.ts`:** the dev and local relays, on a Mac. `scripts/relay.sh` reads the one key from fnox
  (`PITON_DEV_APNS_KEY` or `PITON_LOCAL_APNS_KEY`).
- **`src/worker.ts`:** the production relay, a Cloudflare Worker (`wrangler.jsonc`), with its key as a Worker secret. Its `fetch` reaches Apple only once
  deployed: Apple speaks HTTP/2 only, and `wrangler dev` doesn't.

## The local relay, always on

`mise run relay:install` makes it a launchd agent of its own: it starts at login, beside the daemon, and again whenever it
stops. When the key can't be read yet, as right after login, it tries again every 15 seconds. `mise run cli:install`
updates it along with the daemon. Installing or updating it ends no session.

- It runs from a copy in `~/.local/share/piton/relay`, so branches and workers don't affect it. Installing from a
  checkout whose fnox files don't have `PITON_LOCAL_APNS_KEY`, such as an older worker's, keeps the ones it has. Run
  `relay:install` again after changing the key's entry.
- System Settings lists it under Login Items as `piton-relay`.
- `mise run relay:status` says whether it runs. Its log is `~/.local/state/piton/logs/relay/current.log`.
- `mise run relay:uninstall` removes it. `mise run relay:local` runs it in a terminal instead.

## Keys

Apple takes a notification only when it's signed with a key of the app's developer, a `.p8` file from the Apple developer
account. Make one per relay, limited to its two apps (its "topics": `com.example.piton.ios` and
`com.example.piton.macos`) and to Apple's sandbox environment (`development`) or production. An app can be
added to a key's topics later, in the account's Keys page; the key stays the same. An app Apple doesn't list needs its bundle ID registered with Push Notifications on.

Keep the keys in a secret store, never on disk. On a Mac, a fnox file of the checkout (`fnox.local.toml`, which Git
ignores) names them, here as files attached to 1Password items:

```toml
[secrets]
PITON_DEV_APNS_KEY = { provider = "op", value = "op://Agent/piton-dev/AuthKey_ABC1234567.p8", env = false }
```

They need no `[[proxy.rules]]`: no agent uses them.

## Before publishing

Not there yet, and needed before Piton is published: limits on use, and notification text the relay can't read (#882).
