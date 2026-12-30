/**
 * The notes a user leaves on a change's lines in pi.nvim's review, how the agent reads them, and how a tool that calls
 * `edit` and `write` finds them in a result: it returns control to the model, which answers the notes first.
 */

import { Type, type Static } from "typebox"

import { compile } from "./schema.js"

export const ReviewNoteSchema = Type.Object({
    path: Type.String(),
    side: Type.Union([Type.Literal("current"), Type.Literal("proposed")]),
    lineStart: Type.Number(),
    lineEnd: Type.Number(),
    lines: Type.Array(Type.String()),
    note: Type.String(),
})
export type ReviewNote = Static<typeof ReviewNoteSchema>

const FileReviewSchema = Type.Object({
    kind: Type.Literal("piton-file-review"),
    outcome: Type.Union([Type.Literal("accepted"), Type.Literal("modified"), Type.Literal("rejected")]),
    path: Type.String(),
    notes: Type.Array(ReviewNoteSchema),
})
const FileReviewValidator = compile(FileReviewSchema)
/** The user's review of one edit or write, as its result's `details.review` carries it. */
export type FileReview = Static<typeof FileReviewSchema>
export interface FileReviewDetails {
    review: FileReview
}

export function isFileReviewDetails(details: unknown): details is FileReviewDetails {
    return !!details && typeof details === "object" && "review" in details && FileReviewValidator.check(details.review)
}

/** The review the result of a call of `toolName` carries; only edits and writes are reviewed. */
export function readReview(toolName: string, details: unknown): FileReview | undefined {
    if (toolName !== "edit" && toolName !== "write") return undefined
    return isFileReviewDetails(details) ? details.review : undefined
}

export function formatReviewNotes(notes?: ReviewNote[]): string {
    if (!notes?.length) return ""
    return (
        '\n\nUser review notes require explicit response. Before doing anything else, you MUST reply in chat to the user with every note below and your response to each one. For each note in your chat reply, quote the full note text exactly with every quoted line prefixed by `>`, then write your response below the quote. Do not respond with only a label or summary. Do not ignore, silently drop, or skip a note because you disagree. A response may be as short as "Accepted and agreed.", but every note must have an explicit response: accepted, rejected with reason, or needs clarification. If every note is fully accepted and has an obvious local resolution, do not stop after the chat response and do not wait for user approval; immediately continue with the follow-up edit/tool call. Stop and ask the user only for unclear, rejected, conflicting, scope-changing, or product/domain notes.\n\nReview notes:\n' +
        notes
            .map((note, index) => {
                const range =
                    note.lineStart === note.lineEnd ? `${note.lineStart}` : `${note.lineStart}-${note.lineEnd}`
                return [
                    `- N${index + 1}: ${note.side}:${range}`,
                    `  lines: ${JSON.stringify(note.lines)}`,
                    `  note: ${note.note}`,
                ].join("\n")
            })
            .join("\n")
    )
}
