// The relay: takes a notification from a daemon, signs it, and hands it to Apple. Each relay serves one
// Piton (its iPhone and Mac apps) and has that one's key alone. The daemons know only its address. It keeps nothing and logs no text, token, or key.

import { APPLE, type Post, send, Signer } from "./apns.ts"
import { type Answer, type Environment, parseRequest, type PushRequest, REQUEST_MAX } from "./request.ts"

/** The Piton a relay serves, and which key it's signed with (`relays.json`); the key itself comes from the environment. */
export interface App {
    team_id: string
    key_id: string
    /** The bundle IDs of its apps, which the key covers. */
    topics: string[]
    environment: Environment
}

export interface Options {
    app: App
    /** The app's key: the text of its `.p8` file. */
    key: string
    post: Post
    /** Replaces Apple's service, in tests. */
    apple?: string
}

const json = (status: number, value: unknown): Response =>
    new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } })

export class Relay {
    private readonly options: Options
    private readonly signer: Signer

    constructor(options: Options) {
        this.options = options
        this.signer = new Signer(options.app.team_id, options.app.key_id, options.key)
    }

    async handle(request: Request): Promise<Response> {
        const { pathname } = new URL(request.url)
        if (pathname !== "/v1/push") return json(404, { error: "not found" })
        if (request.method !== "POST") return json(405, { error: "POST only" })
        const text = await request.text()
        const parsed = text.length <= REQUEST_MAX ? parseRequest(text) : undefined
        if (!parsed) return json(400, { error: "not a push request" })
        return json(200, await this.push(parsed))
    }

    private async push(request: PushRequest): Promise<Answer> {
        const { to } = request
        const { topics, environment } = this.options.app
        if (!topics.includes(to.topic) || to.environment !== environment) {
            const reason = `this relay serves ${environment} ${topics.join(", ")}, not ${to.environment} ${to.topic}`
            return { result: "refused", reason }
        }
        try {
            return await send(this.options.post, this.signer, this.options.apple ?? APPLE[to.environment], request)
        } catch {
            return { result: "refused", reason: "the relay's key can't be used" }
        }
    }
}
