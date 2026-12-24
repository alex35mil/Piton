// The relay: takes a notification from a daemon, picks the key of the app it's for, and hands it to Apple. The daemons
// know only its address; the keys are here alone. It keeps nothing and logs no text, token, or key.

import { APPLE, type Post, send, Signer } from "./apns.ts"
import { type Answer, type Environment, parseRequest, REQUEST_MAX } from "./request.ts"

/** Which key each app's notifications are signed with (`apps.json`): names only, the keys come from the environment. */
export interface Apps {
    team_id: string
    apps: { topic: string; environment: Environment; key_id: string; secret: string }[]
}

export interface Options {
    apps: Apps
    /** The keys, by the names `apps` gives them. An app whose key isn't here is refused. */
    secrets: Record<string, string | undefined>
    post: Post
    /** Replaces Apple's service, in tests. */
    apple?: string
}

const json = (status: number, value: unknown): Response =>
    new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } })

export class Relay {
    private readonly options: Options
    private readonly signers = new Map<string, Signer>()

    constructor(options: Options) {
        this.options = options
        for (const app of options.apps.apps) {
            const pem = options.secrets[app.secret]
            if (pem)
                this.signers.set(`${app.environment} ${app.topic}`, new Signer(options.apps.team_id, app.key_id, pem))
        }
    }

    /** The apps it has a key for, for the log at start. */
    get served(): string[] {
        return [...this.signers.keys()]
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

    private async push({ to, push }: NonNullable<ReturnType<typeof parseRequest>>): Promise<Answer> {
        const signer = this.signers.get(`${to.environment} ${to.topic}`)
        if (!signer) return { result: "refused", reason: `the relay has no ${to.environment} key for ${to.topic}` }
        try {
            return await send(this.options.post, signer, this.options.apple ?? APPLE[to.environment], to, push)
        } catch {
            return { result: "refused", reason: `the relay's ${to.environment} key for ${to.topic} can't be used` }
        }
    }
}
