import assert from "node:assert/strict"
import { createPublicKey, generateKeyPairSync, verify } from "node:crypto"
import http2 from "node:http2"
import type { AddressInfo } from "node:net"
import { describe, it } from "node:test"

import { answer, payload, PAYLOAD_MAX, Signer } from "../src/apns.ts"
import { http2Post, serve } from "../src/node.ts"
import { type App, Relay } from "../src/relay.ts"
import { parseRequest, type Push } from "../src/request.ts"
import worker from "../src/worker.ts"

const key = generateKeyPairSync("ec", { namedCurve: "P-256" })
const pem = key.privateKey.export({ type: "pkcs8", format: "pem" }).toString()
const app: App = { team_id: "TEAM", key_id: "KEY", topics: ["com.x", "com.x.mac"], environment: "development" }
const show = (body = "Done."): Push => ({
    kind: "show",
    host: "h1",
    session: 7,
    chat: null,
    at: 5,
    title: "Fix the login",
    subtitle: "app · #12",
    body,
    action: { kind: "approve", question: "q1" },
})
const to = { token: "0aff", topic: "com.x", environment: "development" }

const decode = (text: string): Record<string, unknown> => JSON.parse(Buffer.from(text, "base64url").toString())

describe("the interface", () => {
    it("takes only whole requests that fit a URL and headers", () => {
        assert.deepEqual(parseRequest(JSON.stringify({ to, push: show(), badge: 2 })), { to, push: show(), badge: 2 })
        const handled = { kind: "handled", host: "h1", session: 7, at: 9 }
        assert.deepEqual(parseRequest(JSON.stringify({ to, push: handled, badge: 0 }))?.push, handled)
        for (const bad of [
            { to: { ...to, token: "a/../b" }, push: show() },
            { to: { ...to, topic: "a\nb" }, push: show() },
            { to: { ...to, environment: "staging" }, push: show() },
            { to, push: { ...show(), action: { kind: "approve" } } },
            { to, push: { ...show(), session: "7" } },
            { to, push: { kind: "other" } },
            { push: show() },
            { to, push: show(), badge: -1 },
        ])
            assert.equal(parseRequest(JSON.stringify({ badge: 1, ...bad })), undefined, JSON.stringify(bad))
        assert.equal(parseRequest("{"), undefined)
    })
})

describe("Apple's side", () => {
    it("signs a token Apple can check, and renews it before Apple refuses it", async () => {
        for (const newline of ["\n", "\r\n", " "]) {
            const signer = new Signer("TEAM", "KEY", pem.replaceAll("\n", newline))
            const token = await signer.bearer(1000)
            const [head, claims, signature] = token.split(".")
            assert.deepEqual(decode(head), { alg: "ES256", kid: "KEY" })
            assert.deepEqual(decode(claims), { iss: "TEAM", iat: 1000 })
            const publicKey = createPublicKey(key.publicKey.export({ type: "spki", format: "pem" }))
            assert.ok(
                verify(
                    "sha256",
                    Buffer.from(`${head}.${claims}`),
                    { key: publicKey, dsaEncoding: "ieee-p1363" },
                    Buffer.from(signature, "base64url"),
                ),
            )
            assert.equal(await signer.bearer(1000 + 50 * 60 - 1), token)
            assert.notEqual(await signer.bearer(1000 + 50 * 60), token)
        }
        await assert.rejects(new Signer("T", "K", "hello").bearer(1))
    })

    it("shares one token between sends at the same time, so Apple sees no more than it allows", async () => {
        const signer = new Signer("TEAM", "KEY", pem)
        for (const now of [1000, 1000 + 50 * 60]) {
            const [one, other] = await Promise.all([signer.bearer(now), signer.bearer(now)])
            assert.equal(one, other, `at ${now}`)
        }
    })

    it("carries what the app acts on, within Apple's limit", () => {
        const sent = JSON.parse(payload(show("Push it?"), 3))
        assert.equal(sent.aps.badge, 3)
        assert.equal(sent.aps.alert.body, "Push it?")
        assert.equal(sent.aps.category, "approve")
        assert.deepEqual(sent.piton.action, { kind: "approve", question: "q1" })
        for (const wide of ["🙂", "\u0001", "é"]) {
            const text = payload(show(wide.repeat(5000)), 3)
            const size = Buffer.byteLength(text)
            assert.ok(size <= PAYLOAD_MAX && size > PAYLOAD_MAX - 10, `${size}`)
            const { body } = JSON.parse(text).aps.alert
            assert.ok(!body.includes("\ufffd"), "no character cut in half")
            assert.ok(body.endsWith("…"), "it shows that it's cut")
        }
        const silent = JSON.parse(payload({ kind: "handled", host: "h1", session: 7, at: 9 }, 2))
        assert.deepEqual(silent.aps, { "content-available": 1 }, "nothing that shows, a badge included")
        assert.equal(silent.piton.badge, 2)
    })

    it("says what to do next", () => {
        const reason = (text: string): string => JSON.stringify({ reason: text })
        assert.deepEqual(answer(200, ""), { result: "sent" })
        assert.equal(answer(410, reason("Unregistered")).result, "gone")
        assert.equal(answer(400, reason("BadDeviceToken")).result, "gone")
        assert.equal(answer(429, reason("TooManyRequests")).result, "busy")
        assert.equal(answer(503, "oops").result, "down")
        assert.deepEqual(answer(403, reason("InvalidProviderToken")), {
            result: "refused",
            reason: "InvalidProviderToken (HTTP 403)",
        })
    })
})

describe("the relay on a Mac", () => {
    it("signs its app's notifications, over HTTP/2, and says what came of them", async () => {
        const got: { headers: http2.IncomingHttpHeaders; body: string }[] = []
        const apple = http2.createServer()
        apple.on("stream", (stream: http2.ServerHttp2Stream, headers: http2.IncomingHttpHeaders) => {
            let body = ""
            stream.on("data", (chunk) => (body += chunk))
            stream.on("end", () => {
                got.push({ headers, body })
                const gone = headers[":path"]?.endsWith("dead")
                stream.respond({ ":status": gone ? 410 : 200 })
                stream.end(gone ? JSON.stringify({ reason: "Unregistered" }) : "")
            })
        })
        await new Promise<void>((done) => apple.listen(0, "127.0.0.1", done))
        const post = http2Post()
        const relay = new Relay({
            app,
            key: pem,
            post,
            apple: `http://127.0.0.1:${(apple.address() as AddressInfo).port}`,
        })
        const server = await serve(relay, 0)
        const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1/push`
        const push = async (address: object, body: Push): Promise<unknown> =>
            (await fetch(url, { method: "POST", body: JSON.stringify({ to: address, push: body, badge: 1 }) })).json()
        try {
            assert.deepEqual(await push(to, show()), { result: "sent" })
            const handled: Push = { kind: "handled", host: "h1", session: 7, at: 9 }
            assert.deepEqual(await push({ ...to, token: "dead" }, handled), {
                result: "gone",
                reason: "Unregistered (HTTP 410)",
            })
            const token = String(got[0].headers.authorization).replace("bearer ", "")
            assert.equal(decode(token.split(".")[0]).kid, "KEY")
            assert.equal(got[0].headers[":path"], "/3/device/0aff")
            assert.equal(got[0].headers["apns-topic"], "com.x")
            assert.equal(got[0].headers["apns-push-type"], "alert")
            assert.equal(got[0].headers["apns-collapse-id"], "session-7")
            assert.equal(got[1].headers["apns-push-type"], "background")
            assert.equal(got[1].headers["apns-priority"], "5")
            assert.equal((await fetch(url, { method: "POST", body: "{}" })).status, 400)
            assert.equal((await fetch(url, { method: "POST", body: "x".repeat(20_000) })).status, 413)
            assert.equal((await fetch(url)).status, 405)
            apple.close()
            post.close()
            const down = await push(to, show())
            assert.equal((down as { result: string }).result, "busy", JSON.stringify(down))
        } finally {
            server.close()
            server.closeAllConnections()
            apple.close()
            post.close()
        }
    })

    it("connects to Apple again after a connection stops answering", async () => {
        let connections = 0
        const apple = http2.createServer()
        apple.on("session", () => connections++)
        // The first connection takes requests and never answers.
        apple.on("stream", (stream: http2.ServerHttp2Stream) => {
            stream.on("error", () => {})
            if (connections > 1) stream.respond({ ":status": 200 }, { endStream: true })
        })
        await new Promise<void>((done) => apple.listen(0, "127.0.0.1", done))
        const post = http2Post(200)
        const url = `http://127.0.0.1:${(apple.address() as AddressInfo).port}/3/device/0aff`
        try {
            await assert.rejects(post(url, {}, "{}"), /timed out/)
            assert.equal((await post(url, {}, "{}")).status, 200)
            assert.equal(connections, 2)
        } finally {
            post.close()
            apple.close()
        }
    })

    it("serves its own apps only, and never says its key", async () => {
        const posted: string[] = []
        const push = async (key: string, address: object): Promise<{ result: string; reason: string }> => {
            const post = async (url: string) => (posted.push(url), { status: 200, body: "" })
            const body = JSON.stringify({ to: address, push: show(), badge: 1 })
            const request = new Request("http://relay/v1/push", { method: "POST", body })
            return (await new Relay({ app, key, post }).handle(request)).json() as never
        }
        assert.deepEqual(await push(pem, { ...to, environment: "production" }), {
            result: "refused",
            reason: "this relay serves development com.x, com.x.mac, not production com.x",
        })
        assert.equal((await push(pem, { ...to, topic: "com.y" })).result, "refused")
        assert.deepEqual(await push("nope", to), { result: "refused", reason: "the relay's key can't be used" })
        assert.deepEqual(posted, [], "nothing reached Apple")
        assert.equal((await push(pem, { ...to, topic: "com.x.mac" })).result, "sent", "one key for both apps")
    })
})

describe("the relay as a Worker", () => {
    it("serves the app from TestFlight and the App Store, with its one secret", async () => {
        const push = (environment: string, env: { APNS_KEY?: string }): Promise<Response> => {
            const body = JSON.stringify({
                to: { ...to, topic: "com.alex35mil.piton.ios", environment },
                push: show(),
                badge: 1,
            })
            return worker.fetch(new Request("https://relay/v1/push", { method: "POST", body }), env)
        }
        assert.equal((await push("production", {})).status, 500, "no key yet")
        const local = (await (await push("development", { APNS_KEY: "nope" })).json()) as { reason: string }
        assert.match(local.reason, /^this relay serves production /)
        const own = (await (await push("production", { APNS_KEY: "nope" })).json()) as { reason: string }
        assert.equal(own.reason, "the relay's key can't be used")
    })
})
