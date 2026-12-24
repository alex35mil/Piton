# Relay

Hands Piton's notifications to Apple. A daemon sends every notification to one address (`[notifications] relay`),
whichever app it's for; the relay holds Apple's push keys, picks the app's, and says what came of it. No daemon and no
app ever has a key.

- **`src/request.ts`:** the interface, `POST /v1/push`: `{to: {token, topic, environment}, push}`, answered with
  `{result: "sent" | "gone" | "busy" | "down" | "refused", reason?}`. The daemon mirrors it in
  `cli/src/notifications/relay.rs`.
- **`src/apps.json`:** which key signs for which app: its bundle ID, how it was installed (`development` from a Mac,
  `production` from TestFlight or the App Store), the key's ID, and the name of the secret that holds the key.
- **`src/relay.ts`, `src/apns.ts`:** the relay itself and Apple's side, in web standards only, so the same code runs
  everywhere. It keeps nothing, and logs no text, token, or key.
- **`src/node.ts`:** on a Mac, for Piton Dev and a Piton installed from it: `mise run relay`, on
  `http://127.0.0.1:7359`. The keys come from fnox, by the names in `apps.json`.
- **`src/worker.ts`:** in production, a Cloudflare Worker (`wrangler.jsonc`). Its `fetch` reaches Apple only once
  deployed: Apple speaks HTTP/2 only, and `wrangler dev` doesn't.

## Keys

Apple takes a notification only when it's signed with a key of the app's developer, a `.p8` file from the Apple developer
account. Make one per entry of `apps.json`, limited to its app (its "topic") and to Apple's sandbox environment
(`development`) or production. An app Apple doesn't list needs its bundle ID registered with Push Notifications on.

Keep the keys in a secret store, never on disk. On a Mac, a fnox file of the checkout (`fnox.local.toml`, which Git
ignores) names them, here as files attached to 1Password items:

```toml
[secrets]
PITON_DEV_APNS_KEY = { provider = "op", value = "op://Agent/piton-dev/AuthKey_ABC1234567.p8", env = false }
```

They need no `[[proxy.rules]]`: no agent uses them.

## Before publishing

Not there yet, and needed before Piton is published: limits on use, and notification text the relay can't read (#882).
