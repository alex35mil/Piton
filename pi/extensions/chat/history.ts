// Where a chat looks for the past. Rotating chats get `history_search`, which finds earlier exchanges in the chat's
// archive (the daemon's full-text index of its earlier sessions), and `history_read`, which returns a verbatim window of
// turns around a hit. Earlier sessions are never preloaded; the descriptions tell the model when to look. A project's or
// parent's chat is also told that the project's plans, decisions, and research live in its tracker and forge.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import * as path from "node:path"
import { Type } from "typebox"

import {
    ChatRefused,
    chatHistoryRead,
    chatHistorySearch,
    describeChatRefusal,
    type ChatHit,
    type ChatScope,
    type ChatTurn,
    type SessionChannel,
} from "../__lib/agent.js"
import { type Contribution } from "../__lib/piton-context.js"
import { localTime } from "./stamp.js"

/** Where the note renders in `<piton>`: right after the memory. */
const EARLIER_WORK_ORDER = 110

/**
 * The `<piton>` note on where the project's earlier work is: a project's or parent's chat searches its tracker and forge
 * for plans, decisions, research, and what Tasks delivered, which its own history doesn't hold. The app's chat has no
 * project.
 */
export function earlierWorkContribution(scope: ChatScope): Contribution | undefined {
    switch (scope.kind) {
        case "app":
            return undefined
        case "project":
        case "parent":
            return {
                id: "chat-earlier-work",
                order: EARLIER_WORK_ORDER,
                title: "Earlier work",
                content: {
                    kind: "note",
                    text: "The project's plans, decisions, research, and what each Task delivered live in its tracker and forge (issues, their comments, pull requests), not in this chat. When the user asks what was decided or done, search there with the tracker's and forge's tools before answering from memory.",
                },
            }
    }
}

export const HISTORY_TOOLS = ["history_search", "history_read"] as const

/** The daemon's requests, replaceable in tests. */
export interface HistoryApi {
    search: typeof chatHistorySearch
    read: typeof chatHistoryRead
}

/**
 * Registers both tools. A hit names its file by name; a read resolves it in the folder of the session's own pi file,
 * where every file of the chat's chain is (a chat's folder never changes).
 */
export function registerHistoryTools(
    pi: ExtensionAPI,
    session: SessionChannel,
    api: HistoryApi = { search: chatHistorySearch, read: chatHistoryRead },
): void {
    pi.registerTool({
        name: "history_search",
        label: "history search",
        description:
            'Search this chat\'s earlier conversations, which aren\'t in your context. Call it whenever the user refers to something said before that isn\'t in this conversation ("yesterday", "last time", "the one we did", "as I said"), before answering or asking them to repeat it. Words are matched as written: search with the words the conversation would have used, and when nothing matches, try other words before giving up. Then read a hit with history_read before relying on it.',
        parameters: Type.Object({
            query: Type.String({ description: "Words to find" }),
            after: Type.Optional(
                Type.String({
                    description: "Only after this date or time (ISO 8601, such as 2026-12-14 or 2026-12-14T09:00)",
                }),
            ),
            before: Type.Optional(Type.String({ description: "Only before this date or time (ISO 8601)" })),
        }),
        async execute(_id, params, signal) {
            const { query, after, before } = params as { query: string; after?: string; before?: string }
            const bounds = { after: time(after), before: time(before) }
            for (const [name, value] of Object.entries(bounds)) {
                if (value === null)
                    return result(`Not searched: \`${name}\` isn't a date or time.`, { kind: "invalid" })
            }
            return answer(async () => {
                const hits = await api.search(
                    session,
                    { query, after: bounds.after ?? undefined, before: bounds.before ?? undefined },
                    signal,
                )
                return result(hits.length === 0 ? "No earlier exchange matches." : hits.map(hitLine).join("\n"), {
                    kind: "hits",
                    hits,
                })
            })
        },
    })
    pi.registerTool({
        name: "history_read",
        label: "history read",
        description:
            "Read earlier exchanges of this chat word for word: the turns around one turn of an earlier session, from a history_search hit or a memory entry's source.",
        parameters: Type.Object({
            session: Type.String({ description: "The earlier session's file name, as the hit names it" }),
            turn: Type.Integer({ description: "The turn's number, as the hit names it" }),
            around: Type.Optional(Type.Integer({ description: "Turns on each side (default 1, at most 4)" })),
        }),
        async execute(_id, params, signal, _onUpdate, ctx) {
            const { session: name, turn, around } = params as { session: string; turn: number; around?: number }
            const own = ctx.sessionManager.getSessionFile()
            const folder = own ? path.dirname(own) : undefined
            if (!folder || path.basename(name) !== name)
                return result(`Not read: ${name} isn't one of this chat's earlier sessions.`, { kind: "unknown" })
            return answer(async () => {
                const turns = await api.read(session, { file: path.join(folder, name), turn, around }, signal)
                return result(turns.length === 0 ? "No turns there." : turns.map(turnText).join("\n\n"), {
                    kind: "turns",
                    turns,
                })
            })
        },
    })
}

/** A hit as one line: where it is, when, and its snippet. */
export function hitLine(hit: ChatHit): string {
    return `${path.basename(hit.file)} turn ${hit.turn}, ${localTime(new Date(hit.at))}: ${hit.snippet.replace(/\s+/g, " ").trim()}`
}

/** A turn read in full. */
export function turnText(turn: ChatTurn): string {
    return `turn ${turn.turn}, ${localTime(new Date(turn.at))}\nuser: ${turn.user}\nassistant: ${turn.assistant}`
}

/** A date or time in Unix ms: undefined when absent, null when unreadable. A bare date is local midnight. */
export function time(value: string | undefined): number | undefined | null {
    if (value === undefined || value.trim() === "") return undefined
    const text = value.trim()
    const parsed = /^\d{4}-\d{2}-\d{2}$/.test(text) ? Date.parse(`${text}T00:00`) : Date.parse(text)
    return Number.isNaN(parsed) ? null : parsed
}

async function answer(run: () => Promise<ReturnType<typeof result>>) {
    try {
        return await run()
    } catch (error) {
        if (error instanceof ChatRefused)
            return result(`Refused: ${describeChatRefusal(error.refusal)}`, { kind: "refused", refusal: error.refusal })
        throw error
    }
}

function result(text: string, details: unknown) {
    return { content: [{ type: "text" as const, text }], details }
}
