// Apple's push service (APNs): one POST per notification, over HTTP/2, authorized by a token signed with the app's key.
// The rules are Apple's ("Sending notification requests to APNs", "Establishing a token-based connection to APNs",
// "Handling notification responses from APNs"). Only web standards here: it runs in a Cloudflare Worker and in Node.

import type { Answer, Environment, Push, PushRequest } from "./request.ts"

/** How long a provider token is used, in seconds: Apple refuses one older than an hour, or a new one within 20 minutes. */
const TOKEN_LIFE = 50 * 60
/** How long an undelivered notification is worth keeping for a device that's off, in seconds. */
const EXPIRY = 60 * 60
/** Apple's limit on a payload, in bytes. */
export const PAYLOAD_MAX = 4096

export const APPLE: Record<Environment, string> = {
    development: "https://api.sandbox.push.apple.com",
    production: "https://api.push.apple.com",
}

/** One POST over HTTP/2: `fetch` in a Worker, `node:http2` in Node, whose `fetch` speaks only HTTP/1.1. */
export type Post = (
    url: string,
    headers: Record<string, string>,
    body: string,
) => Promise<{ status: number; body: string }>

const base64url = (bytes: Uint8Array): string =>
    btoa(String.fromCharCode(...bytes))
        .replace(/\+/g, "-")
        .replace(/\//g, "_")
        .replace(/=+$/, "")
const encoder = new TextEncoder()
const part = (value: unknown): string => base64url(encoder.encode(JSON.stringify(value)))

/** Signs requests with one key, the text of Apple's `.p8` file. */
export class Signer {
    private readonly teamId: string
    private readonly keyId: string
    private readonly pem: string
    private key: Promise<CryptoKey> | undefined
    /** Kept from before it's signed, so sends at the same time wait for one token. */
    private token: { text: Promise<string>; at: number } | undefined

    constructor(teamId: string, keyId: string, pem: string) {
        this.teamId = teamId
        this.keyId = keyId
        this.pem = pem
    }

    private import(): Promise<CryptoKey> {
        // Between its two marks, whatever a secret store did to its line breaks.
        const body = /-----BEGIN PRIVATE KEY-----([^-]+)-----END PRIVATE KEY-----/.exec(this.pem)?.[1]
        if (!body) return Promise.reject(new Error("not an Apple push key"))
        const der = Uint8Array.from(atob(body.replace(/\s+/g, "")), (c) => c.charCodeAt(0))
        return crypto.subtle.importKey("pkcs8", der, { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"])
    }

    /** The provider token at `now` (Unix seconds): the one in use until it's {@link TOKEN_LIFE} old. */
    bearer(now: number): Promise<string> {
        if (this.token && now - this.token.at < TOKEN_LIFE) return this.token.text
        const token = { text: this.sign(now), at: now }
        this.token = token
        token.text.catch(() => {
            // One that couldn't be signed isn't in use: the next send tries again.
            if (this.token === token) this.token = undefined
        })
        return token.text
    }

    private async sign(now: number): Promise<string> {
        this.key ??= this.import()
        const signed = `${part({ alg: "ES256", kid: this.keyId })}.${part({ iss: this.teamId, iat: now })}`
        const signature = await crypto.subtle.sign(
            { name: "ECDSA", hash: "SHA-256" },
            await this.key,
            encoder.encode(signed),
        )
        return `${signed}.${base64url(new Uint8Array(signature))}`
    }
}

function shown(push: Extract<Push, { kind: "show" }>, badge: number, body: string): string {
    return JSON.stringify({
        aps: {
            alert: { title: push.title, subtitle: push.subtitle, body },
            sound: "default",
            badge,
            // The app registered each kind of action's buttons under its name.
            category: push.action.kind,
            "thread-id": `session-${push.session}`,
        },
        piton: {
            kind: "show",
            host: push.host,
            session: push.session,
            chat: push.chat,
            at: push.at,
            action: push.action,
        },
    })
}

/** The request's body, within Apple's limit: a text too long in bytes gives way, and shows that it did. */
export function payload(push: Push, badge: number): string {
    switch (push.kind) {
        case "handled":
            // Apple allows no badge in a background push: the app sets it.
            return JSON.stringify({ aps: { "content-available": 1 }, piton: { ...push, badge } })
        case "show": {
            // By characters, never through one: some are several units long.
            const body = Array.from(push.body)
            const cut = (length: number): string => shown(push, badge, `${body.slice(0, length).join("")}…`)
            const size = (text: string): number => encoder.encode(text).byteLength
            const whole = shown(push, badge, push.body)
            if (size(whole) <= PAYLOAD_MAX) return whole
            let [fits, over] = [0, body.length]
            while (over - fits > 1) {
                const middle = Math.floor((fits + over) / 2)
                if (size(cut(middle)) <= PAYLOAD_MAX) fits = middle
                else over = middle
            }
            return cut(fits)
        }
    }
}

function headers(push: Push, topic: string, bearer: string, now: number): Record<string, string> {
    const common = {
        authorization: `bearer ${bearer}`,
        "apns-topic": topic,
        "apns-expiration": String(now + EXPIRY),
    }
    switch (push.kind) {
        case "show":
            return {
                ...common,
                "apns-push-type": "alert",
                "apns-priority": "10",
                // A session's newest notification replaces the one before it.
                "apns-collapse-id": `session-${push.session}`,
            }
        case "handled":
            // Apple refuses a background push with another priority.
            return { ...common, "apns-push-type": "background", "apns-priority": "5" }
    }
}

/** What Apple's `status` and reply come to. */
export function answer(status: number, body: string): Answer {
    if (status === 200) return { result: "sent" }
    let said = ""
    try {
        said = String((JSON.parse(body) as { reason?: unknown }).reason ?? "")
    } catch {
        // Not Apple's JSON: the status says enough.
    }
    const reason = said ? `${said} (HTTP ${status})` : `HTTP ${status}`
    if (status === 410 || (status === 400 && (said === "BadDeviceToken" || said === "DeviceTokenNotForTopic")))
        return { result: "gone", reason }
    if (status === 429) return { result: "busy", reason }
    if (status >= 500) return { result: "down", reason }
    return { result: "refused", reason }
}

/** Sends `push` to a device, through Apple's service at `apple`. */
export async function send(
    post: Post,
    signer: Signer,
    apple: string,
    { to, push, badge }: PushRequest,
    now: number = Math.floor(Date.now() / 1000),
): Promise<Answer> {
    const bearer = await signer.bearer(now)
    try {
        const reply = await post(
            `${apple}/3/device/${to.token}`,
            headers(push, to.topic, bearer, now),
            payload(push, badge),
        )
        return answer(reply.status, reply.body)
    } catch {
        // Never the error's text: it may name the URL, which has the device's token.
        return { result: "busy", reason: "Apple can't be reached" }
    }
}
