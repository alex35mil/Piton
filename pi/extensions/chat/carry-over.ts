// The carry-over: a rotated session's first prompt brings the previous session's last exchanges, capped and dated, so
// the conversation continues where it left off. It's a visible `custom_message` added once per session, at its first
// run (`before_agent_start`), and decided from the session's own entries, so pi's double `session_start` on
// `new_session` and a daemon restart never add it twice.

import {
    buildContextEntries,
    migrateSessionEntries,
    parseSessionEntries,
    type SessionEntry,
} from "@earendil-works/pi-coding-agent"
import * as fs from "node:fs"

import { chatState, type SessionChannel } from "../__lib/agent.js"
import { localTime } from "../__lib/time.js"
import { gapText } from "./stamp.js"

/**
 * The session before this one, looked up once per session at its first prompt. Not earlier: pi starts a new session's
 * extensions before it answers `new_session`, and the daemon records the rotation only after that answer, so until
 * then `chat_state` names the session before the one just closed. The daemon sends the first prompt only once the
 * rotation is recorded.
 */
export class PreviousSession {
    private lookup: Promise<Conversation | undefined> | undefined

    constructor(
        private readonly session: SessionChannel,
        private readonly api: { state: typeof chatState; read: typeof readConversation } = {
            state: chatState,
            read: readConversation,
        },
    ) {}

    /** The previous session's conversation; nothing when there's none or it can't be read. */
    conversation(): Promise<Conversation | undefined> {
        this.lookup ??= this.api.state(this.session).then(
            (state) => (state.previous ? this.api.read(state.previous.file) : undefined),
            (error: unknown) => {
                console.error(
                    `[chat] can't ask for the previous session: ${error instanceof Error ? error.message : String(error)}`,
                )
                return undefined
            },
        )
        return this.lookup
    }
}

/** The carry-over message's type, in the session file and the view. */
export const CARRY_OVER_TYPE = "piton-chat-carry-over"

/** One exchange: a user message and the last assistant text after it, before the next user message. */
export interface Exchange {
    user: string
    assistant: string
}

/** What a session's conversation was: its exchanges in order, and its last message's time (Unix ms). */
export interface Conversation {
    exchanges: Exchange[]
    last?: number
}

/** The previous session's conversation from its pi file, along its active branch; nothing when it can't be read. */
export function readConversation(file: string): Conversation | undefined {
    let content: string
    try {
        content = fs.readFileSync(file, "utf-8")
    } catch {
        return undefined
    }
    const parsed = parseSessionEntries(content)
    migrateSessionEntries(parsed)
    const entries = parsed.filter((entry): entry is SessionEntry => entry.type !== "session")
    if (entries.length === 0) return undefined
    return conversationOf(buildContextEntries(entries))
}

/**
 * A branch's exchanges, oldest first, and its last message's time. Tool calls and results are left out; a user message
 * the run never answered in text has an empty assistant side.
 */
export function conversationOf(branch: readonly SessionEntry[]): Conversation {
    const exchanges: Exchange[] = []
    let last: number | undefined
    for (const entry of branch) {
        if (entry.type !== "message") continue
        const message = entry.message as { role: string; content?: unknown; timestamp?: number }
        switch (message.role) {
            case "user": {
                exchanges.push({ user: textOf(message.content), assistant: "" })
                last = timeOf(message.timestamp, entry.timestamp)
                break
            }
            case "assistant": {
                const text = textOf(message.content)
                const current = exchanges.at(-1)
                if (current && text) current.assistant = text
                last = timeOf(message.timestamp, entry.timestamp)
                break
            }
            default:
                break
        }
    }
    return { exchanges, last }
}

/** The newest user or assistant message's time on a branch (Unix ms), for the stamp's gap. */
export function lastMessageAt(branch: readonly SessionEntry[]): number | undefined {
    return conversationOf(branch).last
}

/** Whether a session's branch already started its conversation: an assistant reply, or the carry-over itself. */
export function conversationStarted(branch: readonly SessionEntry[]): boolean {
    return branch.some(
        (entry) =>
            (entry.type === "custom_message" && entry.customType === CARRY_OVER_TYPE) ||
            (entry.type === "message" && (entry.message as { role: string }).role === "assistant"),
    )
}

/**
 * What the carry-over message shows the apps (its `details`): the exchanges it carries, capped as the agent got them,
 * and when the previous conversation ended (Unix ms).
 */
export interface CarryOverDetails {
    exchanges: Exchange[]
    ended?: number
}

/**
 * The carry-over's message: its text for the agent (the last `exchanges` exchanges, each message capped at `maxChars`
 * characters, labeled with when the conversation ended and how long before `now`) and its details for the apps.
 * Nothing when there's no exchange.
 */
export function carryOver(
    conversation: Conversation,
    limits: { exchanges: number; message_length: number },
    now: Date,
): { text: string; details: CarryOverDetails } | undefined {
    const kept = carriedExchanges(conversation, limits)
    const text = carryOverText(conversation, limits, now)
    if (!text || kept.length === 0) return undefined
    return { text, details: { exchanges: kept, ended: conversation.last } }
}

/** The exchanges a carry-over keeps: the last `exchanges` with any text, each side capped. */
function carriedExchanges(
    conversation: Conversation,
    limits: { exchanges: number; message_length: number },
): Exchange[] {
    if (limits.exchanges <= 0) return []
    return conversation.exchanges
        .filter((e) => e.user || e.assistant)
        .slice(-limits.exchanges)
        .map((e) => ({ user: cap(e.user, limits.message_length), assistant: cap(e.assistant, limits.message_length) }))
}

/**
 * The carry-over's text: the last `exchanges` exchanges, each message capped at `maxChars` characters, labeled with
 * when the conversation ended (its last message) and how long before `now`. Nothing when there's no exchange.
 */
export function carryOverText(
    conversation: Conversation,
    limits: { exchanges: number; message_length: number },
    now: Date,
): string | undefined {
    const kept = conversation.exchanges.filter((e) => e.user || e.assistant).slice(-limits.exchanges)
    if (kept.length === 0 || limits.exchanges <= 0) return undefined
    const lines = kept.flatMap((e) => [
        `user: ${cap(e.user, limits.message_length)}`,
        ...(e.assistant ? [`assistant: ${cap(e.assistant, limits.message_length)}`] : []),
    ])
    const ended = conversation.last
    const label =
        ended === undefined
            ? ""
            : ` ended="${localTime(new Date(ended))}" ago="${gapText(Math.max(0, now.getTime() - ended))}"`
    return `<previous_conversation${label}>\n${lines.join("\n")}\n</previous_conversation>`
}

/** `text` cut to `max` characters with an ellipsis, its lines kept. */
export function cap(text: string, max: number): string {
    const trimmed = text.trim()
    return trimmed.length <= max ? trimmed : `${trimmed.slice(0, Math.max(0, max - 1)).trimEnd()}…`
}

/** A message content's text parts, joined by newlines; images and tool calls are left out. */
export function textOf(content: unknown): string {
    if (typeof content === "string") return content
    if (!Array.isArray(content)) return ""
    return content
        .filter(
            (part): part is { type: "text"; text: string } => part?.type === "text" && typeof part.text === "string",
        )
        .map((part) => part.text)
        .join("\n")
}

function timeOf(timestamp: number | undefined, entryTimestamp: string): number | undefined {
    if (typeof timestamp === "number") return timestamp
    const parsed = Date.parse(entryTimestamp)
    return Number.isNaN(parsed) ? undefined : parsed
}
