// The relay as a Cloudflare Worker: production. The keys are the Worker's secrets, named as in `apps.json`. Cloudflare's
// `fetch` reaches Apple over HTTP/2 only once deployed, never in `wrangler dev`: on a Mac, run `node.ts`.

import apps from "./apps.json" with { type: "json" }
import { type Apps, Relay } from "./relay.ts"

let relay: Relay | undefined

export default {
    fetch(request: Request, env: Record<string, string | undefined>): Promise<Response> {
        // Kept while the Worker's instance lives, so the token it signs is used again, as Apple asks.
        relay ??= new Relay({
            apps: apps as Apps,
            secrets: env,
            post: async (url, headers, body) => {
                const reply = await fetch(url, { method: "POST", headers, body })
                return { status: reply.status, body: await reply.text() }
            },
        })
        return relay.handle(request)
    },
}
