/**
 * An approval: code in pi's process asks the user to approve something it's about to do, and does it once they have. The
 * daemon shows it in every client with its other approvals; it times out after `approvals.timeout`. Denied without a
 * reason, the daemon stops the run; with one, the caller passes the reason on to the agent and the run goes on. The
 * daemon's side is `cli/src/agent/approval.rs`.
 */

import { send, type SessionChannel } from "./agent.js"
import type { Detail, Note } from "./form.js"

/** What it's about, shown whole. */
export type ApprovalSubject =
    | { kind: "command"; command: string }
    | { kind: "tool_call"; tool: string; server?: string; arguments?: Record<string, string> }
    /** pi's `write` or `edit` with its arguments: its diff is shown. */
    | { kind: "change"; toolName: "write"; toolInput: { path: string; content: string } }
    | {
          kind: "change"
          toolName: "edit"
          toolInput: { path: string; edits: { oldText: string; newText: string }[] }
      }
    | { kind: "host"; host: string }
    | { kind: "text"; text: string }

export interface ApprovalRequest {
    /** What's asked, in one line; a name in backticks shows as code, as in every label. */
    title: string
    /** Who asks, with why. */
    asker: { kind: "agent" | "extension"; reason?: string }
    subject: ApprovalSubject
    notes?: Note[]
    details?: Detail[]
    /** The first answer's label: "Allow once" without it. */
    allow?: string
    /** Offers "for this session": a later request with the same `key` is approved without asking. `label` says what's covered. */
    session?: { key: string; label: string }
    /** Offers "always": allow rules for these commands (the daemon suggests their patterns), or these rules. */
    always?: { commands: string[] } | { rules: string[] }
}

export type ApprovalOutcome =
    /** Go ahead. */
    | { outcome: "approved" }
    /** A change the user's editor wrote already: `content` is their own version, when they changed it. */
    | { outcome: "applied"; content?: string; notes: unknown[] }
    /** With why, or the user's notes on a change, when they gave some. */
    | { outcome: "denied"; reason?: string; notes: unknown[] }
    /** Nobody answered in time, or the run ended: not approved, and not a denial. */
    | { outcome: "not_answered"; reason: string }

type ApprovalLine = ({ type: "approval" } & ApprovalOutcome) | { type: "ended" }

/** Asks the user and waits for their answer; `signal` withdraws the question, and this rejects. */
export function requestApproval(
    session: SessionChannel,
    request: ApprovalRequest,
    signal?: AbortSignal,
): Promise<ApprovalOutcome> {
    return send<ApprovalLine, ApprovalOutcome>(
        session,
        { type: "approve", ...request },
        (line) => {
            switch (line.type) {
                case "approval": {
                    const { type: _, ...outcome } = line
                    return { done: outcome as ApprovalOutcome }
                }
                case "ended":
                    throw new Error("the session ended before the user answered")
            }
        },
        signal,
    )
}

/** The user's reason as the agent reads it, after a sentence that says they denied it; nothing without one. */
export function theirReason(reason: string | undefined): string {
    return reason === undefined ? "" : ` Their reason: ${reason}`
}
