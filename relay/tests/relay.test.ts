import assert from "node:assert/strict"
import { createPublicKey, generateKeyPairSync, verify } from "node:crypto"
import http2 from "node:http2"
import type { AddressInfo } from "node:net"
import { describe, it } from "node:test"

import { answer, payload, PAYLOAD_MAX, Signer } from "../src/apns.ts"
import { http2Post, serve } from "../src/node.ts"
import { type Apps, Relay } from "../src/relay.ts"
import { parseRequest, type Push } from "../src/request.ts"
import worker from "../src/worker.ts"

const key = generateKeyPairSync("ec", { namedCurve: "P-256" })
const pem = key.privateKey.export({ type: "pkcs8", format: "pem" }).toString()
const apps: Apps = {
    team_id: "TEAM",
    apps: [
        { topic: "com.x", environment: "development", key_id: "LOCAL", secret: "LOCAL_KEY" },
        { topic: "com.x", environment: "production", key_id: "PROD", secret: "PROD_KEY" },
    ],
}
const show = (body = "Done."): Push => ({
    kind: "show",
    host: "h1",
    session: 7,
    chat: null,
    at: 5,
    title: "Fix the login",
    subtitle: "app · #12",
    body,
    action: { kind: "answer", dialog: "d1" },
})
const to = { token: "0aff", topic: "com.x", environment: "development" }

const decode = (text: string): Record<string, unknown> => JSON.parse(Buffer.from(text, "base64url").toString())

describe("the interface", () => {
    it("takes only whole requests that fit a URL and headers", () => {
        assert.deepEqual(parseRequest(JSON.stringify({ to, push: show() })), { to, push: show() })
        const handled = { kind: "handled", host: "h1", session: 7, at: 9 }
        assert.deepEqual(parseRequest(JSON.stringify({ to, push: handled }))?.push, handled)
        for (const bad of [
            { to: { ...to, token: "a/../b" }, push: show() },
            { to: { ...to, topic: "a\nb" }, push: show() },
            { to: { ...to, environment: "staging" }, push: show() },
            { to, push: { ...show(), action: { kind: "answer" } } },
            { to, push: { ...show(), session: "7" } },
            { to, push: { kind: "other" } },
            { push: show() },
        ])
            assert.equal(parseRequest(JSON.stringify(bad)), undefined, JSON.stringify(bad))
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

    it("carries what the app acts on, within Apple's limit", () => {
        const sent = JSON.parse(payload(show("Name?")))
        assert.equal(sent.aps.alert.body, "Name?")
        assert.equal(sent.aps.category, "answer")
        assert.deepEqual(sent.piton.action, { kind: "answer", dialog: "d1" })
        for (const wide of ["🙂", "\u0001", "é"]) {
            const text = payload(show(wide.repeat(5000)))
            const size = Buffer.byteLength(text)
            assert.ok(size <= PAYLOAD_MAX && size > PAYLOAD_MAX - 10, `${size}`)
            assert.ok(!JSON.parse(text).aps.alert.body.includes("\ufffd"), "no character cut in half")
        }
        const silent = JSON.parse(payload({ kind: "handled", host: "h1", session: 7, at: 9 }))
        assert.deepEqual(silent.aps, { "content-available": 1 }, "nothing that shows")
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
    it("signs each app's notifications with its own key, over HTTP/2, and says what came of them", async () => {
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
            apps,
            secrets: { LOCAL_KEY: pem, PROD_KEY: pem },
            post,
            apple: `http://127.0.0.1:${(apple.address() as AddressInfo).port}`,
        })
        const server = await serve(relay, 0)
        const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1/push`
        const push = async (address: object, body: Push): Promise<unknown> =>
            (await fetch(url, { method: "POST", body: JSON.stringify({ to: address, push: body }) })).json()
        try {
            assert.deepEqual(await push(to, show()), { result: "sent" })
            assert.deepEqual(await push({ ...to, environment: "production" }, show()), { result: "sent" })
            const handled: Push = { kind: "handled", host: "h1", session: 7, at: 9 }
            assert.deepEqual(await push({ ...to, token: "dead" }, handled), {
                result: "gone",
                reason: "Unregistered (HTTP 410)",
            })
            const kid = (i: number): unknown =>
                decode(String(got[i].headers.authorization).replace("bearer ", "").split(".")[0]).kid
            assert.deepEqual([kid(0), kid(1)], ["LOCAL", "PROD"])
            assert.equal(got[0].headers[":path"], "/3/device/0aff")
            assert.equal(got[0].headers["apns-topic"], "com.x")
            assert.equal(got[0].headers["apns-push-type"], "alert")
            assert.equal(got[0].headers["apns-collapse-id"], "session-7")
            assert.equal(got[2].headers["apns-push-type"], "background")
            assert.equal(got[2].headers["apns-priority"], "5")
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

    it("refuses an app it has no usable key for, naming the app and never the key", async () => {
        const relay = new Relay({ apps, secrets: { PROD_KEY: "nope" }, post: async () => ({ status: 200, body: "" }) })
        assert.deepEqual(relay.served, ["production com.x"])
        const push = async (environment: string): Promise<{ result: string; reason: string }> => {
            const body = JSON.stringify({ to: { ...to, environment }, push: show() })
            return (await relay.handle(new Request("http://relay/v1/push", { method: "POST", body }))).json() as never
        }
        assert.deepEqual(await push("development"), {
            result: "refused",
            reason: "the relay has no development key for com.x",
        })
        const unusable = await push("production")
        assert.equal(unusable.result, "refused")
        assert.ok(!unusable.reason.includes("nope"))
    })
})

describe("the relay as a Worker", () => {
    it("answers the same interface from its own secrets", async () => {
        const body = JSON.stringify({ to: { ...to, topic: "com.alex35mil.piton.ios" }, push: show() })
        const reply = await worker.fetch(new Request("https://relay/v1/push", { method: "POST", body }), {})
        assert.equal(reply.status, 200)
        assert.equal(((await reply.json()) as { result: string }).result, "refused", "no secrets here")
    })
})
