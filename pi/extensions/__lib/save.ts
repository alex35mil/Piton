/**
 * A save: code in pi's process asks the user to write several files at once, protected ones included. The daemon shows
 * every file's diff in one question, with its other approvals, and writes them all or none; nothing here writes a file.
 * It times out after `approvals.timeout`. Denied without a reason, the daemon stops the run; with one, the caller passes
 * the reason on to the agent (`theirReason` in `approval.ts`) and the run goes on. The daemon's side is
 * `cli/src/agent/save.rs`.
 */

import { send, type SessionChannel } from "./agent.js"

export interface SaveRequest {
    /** What's asked, in one line of at most 200 characters. */
    title: string
    /** Who asks, with why. */
    asker: { kind: "agent" | "extension"; reason?: string }
    /**
     * Each file's absolute path and whole new content: the session's protected files, and others in its checkout that it
     * may write itself. One that already has its content isn't asked about.
     */
    files: { path: string; content: string }[]
}

export type SaveOutcome =
    /** These were written; none when every file had its content already. */
    | { outcome: "saved"; files: string[] }
    /** With why when the user said. Nothing was written. */
    | { outcome: "denied"; reason?: string }
    /** Approved, but these changed since their diffs were made. Nothing was written: read them and ask again. */
    | { outcome: "changed"; files: string[] }
    /** Approved, but `file` couldn't be written. The others were put back, except `left`. */
    | { outcome: "failed"; file: string; reason: string; left: string[] }
    /** Not asked: a file the session may not save, one that isn't text, a path named twice. */
    | { outcome: "refused"; reason: string }
    /** Nobody answered in time, or the run ended: not a denial, and nothing was written. */
    | { outcome: "not_answered"; reason: string }

type SaveLine = ({ type: "save" } & SaveOutcome) | { type: "ended" }

/** Asks the user and waits for the files to be written; `signal` withdraws the question, and this rejects. */
export function requestSave(session: SessionChannel, request: SaveRequest, signal?: AbortSignal): Promise<SaveOutcome> {
    return send<SaveLine, SaveOutcome>(
        session,
        { type: "save", ...request },
        (line) => {
            switch (line.type) {
                case "save": {
                    const { type: _, ...outcome } = line
                    return { done: outcome as SaveOutcome }
                }
                case "ended":
                    throw new Error("the session ended before the user answered")
            }
        },
        signal,
    )
}
