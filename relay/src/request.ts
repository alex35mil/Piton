// What a daemon asks the relay, and what it hears back: the relay's whole interface, the same wherever it runs.
// Mirrored by the daemon's `cli/src/notifications/relay.rs`.

/** Which of Apple's two services a device's token is for: how its app was installed decides. */
export type Environment = "development" | "production"

/** Where Apple reaches one device's app, as the app says. */
export interface Address {
    /** Hexadecimal. */
    token: string
    /** The app's bundle ID. */
    topic: string
    environment: Environment
}

/** What the user can do from a notification. The relay passes it on; the app acts on it. */
export type Action =
    | { kind: "reply" }
    | { kind: "answer"; dialog: string }
    | { kind: "confirm"; dialog: string }
    | { kind: "open" }

export type Push =
    | {
          kind: "show"
          host: string
          session: number
          chat: number | null
          at: number
          title: string
          subtitle: string
          body: string
          action: Action
      }
    /** The user dealt with `session` elsewhere: the app removes its notifications up to `at`. Shows nothing. */
    | { kind: "handled"; host: string; session: number; at: number }

export interface PushRequest {
    to: Address
    push: Push
    /** The number on the app's icon from now on. */
    badge: number
}

/** What came of a push. */
export type Answer =
    | { result: "sent" }
    /** The device's token is no good any more: forget the device. */
    | { result: "gone"; reason: string }
    /** Worth another try soon. */
    | { result: "busy"; reason: string }
    /** Apple's side failed: it asks for a pause of 15 minutes. */
    | { result: "down"; reason: string }
    /** Another try won't change it. */
    | { result: "refused"; reason: string }

/** The largest request read, in bytes: a notification's text is at most 1,000 characters. */
export const REQUEST_MAX = 16 * 1024

type Fields = Record<string, unknown>

const isObject = (value: unknown): value is Fields =>
    typeof value === "object" && value !== null && !Array.isArray(value)
const isText = (value: unknown): value is string => typeof value === "string"
const isId = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0

function parseAddress(value: unknown): Address | undefined {
    if (!isObject(value)) return undefined
    const { token, topic, environment } = value
    // Both end up in a URL or a header.
    if (!isText(token) || !/^[0-9a-fA-F]{1,200}$/.test(token)) return undefined
    if (!isText(topic) || !/^[A-Za-z0-9.-]{1,200}$/.test(topic)) return undefined
    if (environment !== "development" && environment !== "production") return undefined
    return { token, topic, environment }
}

function parseAction(value: unknown): Action | undefined {
    if (!isObject(value)) return undefined
    switch (value.kind) {
        case "reply":
        case "open":
            return { kind: value.kind }
        case "answer":
        case "confirm":
            return isText(value.dialog) ? { kind: value.kind, dialog: value.dialog } : undefined
        default:
            return undefined
    }
}

function parsePush(value: unknown): Push | undefined {
    if (!isObject(value)) return undefined
    const { host, session, at } = value
    if (!isText(host) || !isId(session) || !isId(at)) return undefined
    switch (value.kind) {
        case "handled":
            return { kind: "handled", host, session, at }
        case "show": {
            const { title, subtitle, body } = value
            const chat = value.chat ?? null
            const action = parseAction(value.action)
            if (!isText(title) || !isText(subtitle) || !isText(body) || !action) return undefined
            if (chat !== null && !isId(chat)) return undefined
            return { kind: "show", host, session, chat, at, title, subtitle, body, action }
        }
        default:
            return undefined
    }
}

/** The request in `text`; undefined when it isn't one. */
export function parseRequest(text: string): PushRequest | undefined {
    let value: unknown
    try {
        value = JSON.parse(text)
    } catch {
        return undefined
    }
    if (!isObject(value)) return undefined
    const to = parseAddress(value.to)
    const push = parsePush(value.push)
    return to && push && isId(value.badge) ? { to, push, badge: value.badge } : undefined
}
