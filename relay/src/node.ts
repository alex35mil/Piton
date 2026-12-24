// The relays that run on a Mac, one app each: `mise run relay:dev` for Piton Dev, `mise run relay:local` for a Piton
// installed from this Mac. The app's key comes as `APNS_KEY`, from fnox. They listen on loopback only.

import http from "node:http"
import http2 from "node:http2"

import type { Post } from "./apns.ts"
import { type App, Relay } from "./relay.ts"
import relays from "./relays.json" with { type: "json" }
import { REQUEST_MAX } from "./request.ts"

/** The port each is reached on. The dev instance's daemon has `dev`'s in `cli/src/dev/instance.rs`. */
const PORTS = { dev: 7359, local: 7360 }
const TIMEOUT = 20_000

/** POSTs over HTTP/2, one connection per host kept for the next while it answers within `timeout` ms. */
export function http2Post(timeout = TIMEOUT): Post & { close(): void } {
    const sessions = new Map<string, http2.ClientHttp2Session>()
    const open = (origin: string): http2.ClientHttp2Session => {
        const kept = sessions.get(origin)
        if (kept && !kept.closed && !kept.destroyed) return kept
        const session = http2.connect(origin)
        const drop = () => {
            if (sessions.get(origin) === session) sessions.delete(origin)
        }
        // A failure is each request's to report; an idle one never keeps the process.
        session.on("error", drop)
        session.on("goaway", drop)
        session.on("close", drop)
        session.unref()
        sessions.set(origin, session)
        return session
    }
    const post: Post = (url, headers, body) =>
        new Promise((resolve, reject) => {
            const { origin, pathname } = new URL(url)
            const session = open(origin)
            const stream = session.request({ ":method": "POST", ":path": pathname, ...headers })
            let status = 0
            let text = ""
            stream.setTimeout(timeout, () => {
                stream.destroy(new Error("timed out"))
                // The network may have changed under it, which nothing else reports: the next request connects again.
                session.destroy()
            })
            stream.setEncoding("utf8")
            stream.on("response", (reply) => (status = reply[":status"] ?? 0))
            stream.on("data", (chunk: string) => (text += chunk))
            stream.on("end", () => (status ? resolve({ status, body: text }) : reject(new Error("no reply"))))
            stream.on("error", reject)
            stream.end(body)
        })
    return Object.assign(post, {
        close: () => {
            for (const session of sessions.values()) session.close()
        },
    })
}

/** Serves `relay` over HTTP on loopback; `port` 0 takes any free one. */
export function serve(relay: Relay, port: number): Promise<http.Server> {
    const server = http.createServer((request, response) => {
        const chunks: Buffer[] = []
        let size = 0
        request.on("data", (chunk: Buffer) => {
            size += chunk.length
            if (size <= REQUEST_MAX) chunks.push(chunk)
        })
        request.on("end", () => {
            const method = request.method ?? "GET"
            const body = method === "GET" || method === "HEAD" ? undefined : Buffer.concat(chunks)
            const tooLarge = size > REQUEST_MAX
            void (async () => {
                const reply = tooLarge
                    ? new Response("too large", { status: 413 })
                    : await relay.handle(new Request(new URL(request.url ?? "/", "http://relay"), { method, body }))
                response.writeHead(reply.status, Object.fromEntries(reply.headers))
                response.end(await reply.text())
            })().catch(() => response.writeHead(500).end())
        })
    })
    return new Promise((resolve, reject) => {
        server.once("error", reject)
        server.listen(port, "127.0.0.1", () => resolve(server))
    })
}

if (import.meta.main) {
    const name = process.argv[2]
    const key = process.env.APNS_KEY
    if ((name !== "dev" && name !== "local") || !key) {
        console.error("error: start it with `mise run relay:dev` or `mise run relay:local`")
        process.exit(1)
    }
    const app = relays[name] as App
    await serve(new Relay({ app, key, post: http2Post() }), PORTS[name])
    console.log(`${name} relay: http://127.0.0.1:${PORTS[name]}, for ${app.environment} ${app.topics.join(", ")}`)
}
