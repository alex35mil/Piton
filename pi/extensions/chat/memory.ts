// The chat's essential memory in its session: the `<piton>` section's part (the entries, each with its id and source,
// and how the agent writes), and the `remember` and `forget` tools, which follow the chat's write mode. The daemon keeps
// the file (`cli/src/chat/memory.rs`), cites the session's current turn on a write, and enforces the budget and
// `manual`; the other modes are this extension's.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import {
    ChatRefused,
    chatMemoryRead,
    chatMemoryWrite,
    describeChatRefusal,
    type ChatMemory,
    type MemoryChange,
    type MemoryEntry,
    type MemoryWriteMode,
    type SessionChannel,
} from "../__lib/agent.js"
import { requestApproval, theirReason, type ApprovalRequest } from "../__lib/approval.js"
import { type Contribution } from "../__lib/piton-context.js"

/** Where the memory renders in `<piton>`: before the workflows' parts. */
const MEMORY_ORDER = 100

export const MEMORY_TOOLS = ["remember", "forget"] as const

/** The latest read of the chat's memory, kept for the section between reads. */
export class MemoryCache {
    private latest: ChatMemory | undefined

    constructor(
        private readonly session: SessionChannel,
        private readonly api: {
            read: typeof chatMemoryRead
            write: typeof chatMemoryWrite
            approve: typeof requestApproval
        } = { read: chatMemoryRead, write: chatMemoryWrite, approve: requestApproval },
    ) {}

    get memory(): ChatMemory | undefined {
        return this.latest
    }

    /** Reads the memory again; a failed read keeps the last one. */
    async refresh(signal?: AbortSignal): Promise<void> {
        try {
            this.latest = await this.api.read(this.session, signal)
        } catch (error) {
            console.error(`[chat] can't read the chat's memory: ${message(error)}`)
        }
    }

    /** Asks the user about a change: undefined once they approve it, else why it isn't made. */
    async refused(change: ApprovalRequest, signal?: AbortSignal): Promise<string | undefined> {
        const outcome = await this.api.approve(this.session, change, signal)
        switch (outcome.outcome) {
            case "approved":
            case "applied":
                return undefined
            case "denied":
                return `the user declined.${theirReason(outcome.reason)}`
            case "not_answered":
                return `${outcome.reason}. That isn't a denial.`
        }
    }

    /** Sends a change as the agent; the answer becomes the latest read. */
    async write(change: MemoryChange, signal?: AbortSignal): Promise<ChatMemory> {
        this.latest = await this.api.write(this.session, change, signal)
        return this.latest
    }
}

/**
 * The section's part: the entries, the budget warning, and how the agent writes. Nothing before the first read, nor for
 * an empty memory only the user edits.
 */
export function memoryContribution(memory: ChatMemory | undefined): Contribution | undefined {
    if (!memory) return undefined
    if (memory.entries.length === 0 && memory.write_mode === "manual" && !memory.warning) return undefined
    const entries = memory.entries.map(entryLine)
    const parts = [
        entries.length > 0 ? entries.join("\n") : "No entries yet.",
        memory.warning ? `Warning: ${memory.warning}` : undefined,
        WRITE_MODE_NOTES[memory.write_mode],
    ]
    return {
        id: "chat-memory",
        order: MEMORY_ORDER,
        title: "Essential memory",
        content: {
            kind: "userContent",
            text: [MEMORY_LEAD, ...parts.filter((part) => part !== undefined)].join("\n\n"),
        },
    }
}

const MEMORY_LEAD =
    "The user's lasting preferences for this chat, each with its id and source. Current state (configuration, issues, code) isn't here: read it with tools. When a newer exchange contradicts an entry, trust the exchange."

const WRITE_MODE_NOTES: Record<MemoryWriteMode, string> = {
    autonomous:
        "Save lasting preferences with `remember` when you judge them worth keeping, without announcing it. Replace a contradicted entry: `forget` it, then `remember` the new one.",
    "save-explicit":
        "When the user states a lasting preference, save it with `remember` and say so in one line. Ask before saving one you only inferred. Replace a contradicted entry: `forget` it, then `remember` the new one.",
    "always-ask":
        "`remember` and `forget` ask the user before they change anything: call them when a lasting preference comes up, and don't ask in the chat first.",
    manual: "Only the user edits this memory, in the apps: never offer to save anything.",
}

function entryLine(entry: MemoryEntry): string {
    switch (entry.source.kind) {
        case "user":
            return `- [${entry.id}] ${entry.text} (from the user)`
        case "session":
            return `- [${entry.id}] ${entry.text} (from ${entry.source.file}, turn ${entry.source.turn})`
    }
}

/** Registers `remember` and `forget` as the write mode allows: none for `manual`. */
export function registerMemoryTools(pi: ExtensionAPI, cache: MemoryCache, mode: MemoryWriteMode): void {
    switch (mode) {
        case "manual":
            return
        case "autonomous":
        case "save-explicit":
        case "always-ask":
            break
    }
    const asks = mode === "always-ask"
    pi.registerTool({
        name: "remember",
        label: "remember",
        description:
            "Save one lasting preference of the user's to this chat's essential memory, loaded into every later conversation. One short directive per entry (\"Prefers dark themes\"), never events or current state." +
            (asks ? " The user is asked first." : ""),
        parameters: Type.Object({
            text: Type.String({ description: "The preference, one line" }),
        }),
        async execute(_id, params, signal) {
            const { text } = params as { text: string }
            const change: MemoryChange = { kind: "add", text }
            const approval = question("Save to this chat's memory?", text, "Save")
            const refused = asks ? await cache.refused(approval, signal) : undefined
            if (refused !== undefined) return result(`Not saved: ${refused}`, { kind: "declined" })
            return write(cache, change, signal, (memory) => {
                const saved = memory.entries.at(-1)
                return `Saved${saved ? ` as [${saved.id}]` : ""}.`
            })
        },
    })
    pi.registerTool({
        name: "forget",
        label: "forget",
        description:
            "Remove one entry from this chat's essential memory, by its id in the memory section: when it's wrong or a newer exchange contradicts it." +
            (asks ? " The user is asked first." : ""),
        parameters: Type.Object({
            id: Type.Integer({ description: "The entry's id, the number in brackets" }),
        }),
        async execute(_id, params, signal) {
            const { id } = params as { id: number }
            const text = cache.memory?.entries.find((e) => e.id === id)?.text ?? `entry ${id}`
            const approval = question("Remove from this chat's memory?", text, "Remove")
            const refused = asks ? await cache.refused(approval, signal) : undefined
            if (refused !== undefined) return result(`Not removed: ${refused}`, { kind: "declined" })
            return write(cache, { kind: "remove", id }, signal, () => `Removed [${id}].`)
        },
    })
}

function question(title: string, text: string, allow: string): ApprovalRequest {
    return { title, asker: { kind: "agent" }, subject: { kind: "text", text }, allow }
}

async function write(
    cache: MemoryCache,
    change: MemoryChange,
    signal: AbortSignal | undefined,
    done: (memory: ChatMemory) => string,
) {
    try {
        const memory = await cache.write(change, signal)
        const warning = memory.warning ? `\n${memory.warning}` : ""
        return result(`${done(memory)}${warning}`, { kind: "done", change })
    } catch (error) {
        if (error instanceof ChatRefused)
            return result(`Refused: ${describeChatRefusal(error.refusal)}`, { kind: "refused", refusal: error.refusal })
        throw error
    }
}

function result(text: string, details: unknown) {
    return { content: [{ type: "text" as const, text }], details }
}

function message(error: unknown): string {
    return error instanceof Error ? error.message : String(error)
}
