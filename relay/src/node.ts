// The relay on this Mac, for Piton Dev and a Piton installed from it: `mise run relay`. The keys come in its environment,
// from fnox. It listens on loopback only.

import http from "node:http"
import http2 from "node:http2"

import apps from "./apps.json" with { type: "json" }
import type { Post } from "./apns.ts"
import { type Apps, type Options, Relay } from "./relay.ts"
import { REQUEST_MAX } from "./request.ts"

/** The port the daemons on this Mac reach it on: the dev instance's is `cli/src/dev/instance.rs`'s. */
export const PORT = 7359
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

export const options = (secrets: Options["secrets"]): Options => ({ apps: apps as Apps, secrets, post: http2Post() })

if (import.meta.main) {
    const relay = new Relay(options(process.env))
    if (relay.served.length === 0) {
        console.error("error: no key in the environment: start it with `mise run relay`")
        process.exit(1)
    }
    await serve(relay, PORT)
    console.log(`relay: http://127.0.0.1:${PORT}, with keys for ${relay.served.join(", ")}`)
}
