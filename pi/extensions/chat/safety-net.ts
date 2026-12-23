// The long-run safety net for rotating chats: the daemon rotates only between runs, so one long tool run could grow the
// context past the chat's budget. At `turn_end` of a turn that goes on (it made tool calls) and is past the budget, the
// extension appends a `compaction` entry that keeps the turn's assistant message and its results word for word and
// replaces everything before them with its own summary: no model call, and no floor (docs/pi-findings.md, "Boundary
// drafts"). The daemon's view rebuilds on the `entry_appended` that follows.

import type { CompactionEntryDraft, SessionEntry } from "@earendil-works/pi-coding-agent"

import { cap, carryOverText, conversationOf, textOf } from "./carry-over.js"

/** What a cut's summary keeps, also in its entry's `details`, so a later cut in the same run carries it on. */
export interface CutDetails {
    kind: "piton-chat-cut"
    /** This session's exchanges before the run, as a carry-over block. */
    earlier?: string
    /** The run's request. */
    request: string
    /** The run's steps so far, oldest first. */
    steps: string[]
}

/** The most steps a summary lists: the newest ones. */
const MAX_STEPS = 40
/** A step's argument summary, in characters. */
const STEP_ARGUMENTS = 120

/**
 * The compaction to append at this turn's end, or nothing: only past `budget` tokens (an unknown size never cuts), and
 * only when the context holds something before the kept assistant message.
 */
export function cut(input: {
    contextTokens: number | null | undefined
    budget: number
    /** The session's context entries (compaction applied), oldest first. */
    context: readonly SessionEntry[]
    /** The turn's assistant message: it and what follows stay. */
    keep: string
    limits: { exchanges: number; message_length: number }
    now: Date
}): CompactionEntryDraft | undefined {
    if (input.contextTokens == null || input.contextTokens <= input.budget) return undefined
    const at = input.context.findIndex((entry) => entry.id === input.keep)
    if (at <= 0) return undefined
    const details = summarize(input.context.slice(0, at), input.limits, input.now)
    return { type: "compaction", summary: summaryText(details), firstKeptEntryId: input.keep, details }
}

/** What the entries before the kept message hold: an earlier cut's summary, earlier exchanges, the run so far. */
export function summarize(
    before: readonly SessionEntry[],
    limits: { exchanges: number; message_length: number },
    now: Date,
): CutDetails {
    const previous = before.find(
        (entry): entry is Extract<SessionEntry, { type: "compaction" }> =>
            entry.type === "compaction" && (entry.details as CutDetails | undefined)?.kind === "piton-chat-cut",
    )?.details as CutDetails | undefined
    // The run starts at its last user message. With none, an earlier cut in this run replaced it: its summary carries
    // the request, what came before, and the steps it cut.
    const runStart = lastIndex(before, (entry) => entry.type === "message" && role(entry) === "user")
    if (runStart < 0) {
        const steps = [...(previous?.steps ?? []), ...before.flatMap(stepsOf)].slice(-MAX_STEPS)
        return { ...(previous ?? { kind: "piton-chat-cut", request: "" }), steps }
    }
    const run = before.slice(runStart)
    const request = oneLine(
        textOf((run[0] as { message: { content: unknown } }).message.content),
        limits.message_length,
    )
    const earlier = carryOverText(conversationOf(before.slice(0, runStart)), limits, now)
    const steps = run.flatMap(stepsOf).slice(-MAX_STEPS)
    return { kind: "piton-chat-cut", ...(earlier ? { earlier } : {}), request, steps }
}

/** The summary the model reads in place of what was cut. */
export function summaryText(details: CutDetails): string {
    return [
        "This run grew past the chat's context budget, so its earlier steps were replaced by this summary. The latest step and its results follow word for word.",
        details.earlier ? `Earlier in this conversation:\n${details.earlier}` : undefined,
        `The request:\n${details.request}`,
        details.steps.length > 0 ? `Steps so far:\n${details.steps.map((step) => `- ${step}`).join("\n")}` : undefined,
        "Repeat a step if you need its full output again.",
    ]
        .filter((part) => part !== undefined)
        .join("\n\n")
}

function stepsOf(entry: SessionEntry): string[] {
    if (entry.type !== "message" || role(entry) !== "assistant") return []
    const content = (entry.message as { content?: unknown }).content
    if (!Array.isArray(content)) return []
    return content.flatMap((part: { type?: string; name?: string; arguments?: unknown; text?: string }) => {
        switch (part.type) {
            case "toolCall":
                return [`${part.name}(${oneLine(JSON.stringify(part.arguments ?? {}), STEP_ARGUMENTS)})`]
            case "text":
                return part.text?.trim() ? [`said: ${oneLine(part.text, STEP_ARGUMENTS)}`] : []
            default:
                return []
        }
    })
}

function role(entry: SessionEntry): string | undefined {
    return entry.type === "message" ? (entry.message as { role: string }).role : undefined
}

function lastIndex<T>(items: readonly T[], test: (item: T) => boolean): number {
    for (let i = items.length - 1; i >= 0; i--) if (test(items[i])) return i
    return -1
}

/** `text` on one line, cut to `max` characters: a summary lists each step on a line of its own. */
function oneLine(text: string, max: number): string {
    return cap(text.replace(/\s+/g, " "), max)
}
