/**
 * A review's reviewer as piton's daemon knows it: a subagent of the session, which starts, uses tokens, and ends. The daemon
 * keeps what it used. A review never depends on that: what the daemon refuses goes uncounted, and once it doesn't answer in
 * time, so does the rest.
 */

import { channel, subagentEnded, subagentReported, subagentStarted } from "../../__lib/agent.js"
import type { ReviewerLaunch } from "./model.js"

/** How long a daemon that doesn't answer may hold up a review, once. */
const ANSWER_MS = 5_000

export interface ReviewerSubagent {
    /** The reviewer's pi wrote `event`, in its run that started at `runStarted` (Unix ms). */
    wrote(runStarted: number, event: unknown): void
    /** The review is over, with a report or without one. Waits until everything before was told. */
    ended(answered: boolean): Promise<void>
}

const uncounted: ReviewerSubagent = { wrote() {}, async ended() {} }

/** Tells the daemon that the reviewer starts. Outside a Piton session, nobody is told anything. */
export async function startReviewerSubagent(launch: ReviewerLaunch): Promise<ReviewerSubagent> {
    const session = channel()
    if (session.kind === "noSession") return uncounted
    const soon = () => AbortSignal.timeout(ANSWER_MS)
    const model = { provider: launch.provider, id: launch.model }
    const thinking = launch.thinking === undefined ? {} : { thinking: launch.thinking }
    let subagent: number
    try {
        subagent = await subagentStarted(session, { works_as: "review", model, ...thinking }, soon())
    } catch {
        return uncounted
    }
    // One after the other, so nothing arrives after the end.
    let told: Promise<void> = Promise.resolve()
    let answers = true
    const tell = (request: (signal: AbortSignal) => Promise<void>) => {
        told = told.then(async () => {
            if (!answers) return
            const signal = soon()
            await request(signal).catch(() => (answers = !signal.aborted))
        })
        return told
    }
    return {
        wrote(runStarted, event) {
            const record = usageRecord(event)
            if (record) void tell((signal) => subagentReported(session, subagent, runStarted, record, signal))
        },
        ended: (answered) => tell((signal) => subagentEnded(session, subagent, answered, signal)),
    }
}

/**
 * What the daemon reads of a pi event that has usage (`cli/src/session/usage.rs`), and nothing else of it: no text leaves
 * the review.
 */
export function usageRecord(event: any): object | undefined {
    switch (event?.type) {
        case "message_end": {
            const { role, provider, model, responseModel, thinkingLevel, usage } = event.message ?? {}
            return (
                usage && { type: event.type, message: { role, provider, model, responseModel, thinkingLevel, usage } }
            )
        }
        case "compaction_end": {
            const usage = event.result?.usage
            return usage && { type: event.type, result: { usage } }
        }
        case "entry_appended": {
            const { type, provider, model, usage } = event.entry ?? {}
            return usage && { type: event.type, entry: { type, provider, model, usage } }
        }
        default:
            return undefined
    }
}
