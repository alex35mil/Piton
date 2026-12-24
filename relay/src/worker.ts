// The production relay, a Cloudflare Worker. Its key is the Worker's secret `APNS_KEY`. Cloudflare's `fetch` reaches Apple
// over HTTP/2 only once deployed, never in `wrangler dev`: on a Mac, run `node.ts`.

import { type App, Relay } from "./relay.ts"
import relays from "./relays.json" with { type: "json" }

let relay: Relay | undefined

export default {
    async fetch(request: Request, env: { APNS_KEY?: string }): Promise<Response> {
        if (!env.APNS_KEY) return new Response("the relay has no key: set the secret APNS_KEY", { status: 500 })
        // Kept while the Worker's instance lives, so the token it signs is used again, as Apple asks.
        relay ??= new Relay({
            app: relays.production as App,
            key: env.APNS_KEY,
            post: async (url, headers, body) => {
                const reply = await fetch(url, { method: "POST", headers, body })
                return { status: reply.status, body: await reply.text() }
            },
        })
        return relay.handle(request)
    },
}
