import { type AgentToolResult, type ExtensionToolContext, type ToolDefinition } from "@earendil-works/pi-coding-agent"
import { Type, type Static } from "typebox"
import { formatReviewNotes, ReviewNoteSchema } from "../__lib/review-notes.js"
import { compile } from "../__lib/schema.js"

const ReviewSchema = Type.Object({
    kind: Type.Literal("piton-file-review"),
    outcome: Type.Union([Type.Literal("accepted"), Type.Literal("modified"), Type.Literal("rejected")]),
    path: Type.String(),
    notes: Type.Array(ReviewNoteSchema),
})
const ReviewValidator = compile(ReviewSchema)
export type FileReview = Static<typeof ReviewSchema>
export interface FileReviewDetails {
    review: FileReview
}

export const EditorChoiceSchema = Type.Union([
    Type.Object({ result: Type.Literal("Accepted"), notes: Type.Optional(Type.Array(ReviewNoteSchema)) }),
    Type.Object({
        result: Type.Literal("AcceptModified"),
        content: Type.String(),
        notes: Type.Optional(Type.Array(ReviewNoteSchema)),
    }),
    Type.Object({ result: Type.Literal("Rejected"), notes: Type.Optional(Type.Array(ReviewNoteSchema)) }),
])
export const EditorChoiceValidator = compile(EditorChoiceSchema)

export function fileReviewResult(review: FileReview, text: string): AgentToolResult<FileReviewDetails> {
    return {
        content: [{ type: "text", text: text + formatReviewNotes(review.notes) }],
        details: { review },
        ...(review.outcome === "rejected" ? { isError: true } : {}),
    }
}

export function isFileReviewDetails(details: unknown): details is FileReviewDetails {
    return !!details && typeof details === "object" && "review" in details && ReviewValidator.check(details.review)
}

export function readReview(details: unknown): FileReview | undefined {
    return isFileReviewDetails(details) ? details.review : undefined
}

export function decorateReviewCodemode(native: ToolDefinition): ToolDefinition {
    return {
        ...native,
        async execute(id, input, signal, onUpdate, ctx) {
            const handoff = new AbortController()
            const combined = AbortSignal.any([...(signal ? [signal] : []), handoff.signal])
            const outcomes: Awaited<ReturnType<ExtensionToolContext["executeTool"]>>[] = []
            let ownedInterruption = false
            const executeTool: ExtensionToolContext["executeTool"] = async (name, args, options) => {
                if (outcomes.length) throw new Error("This script returned control for user review notes")
                const outcome = await ctx.executeTool(name, args, options)
                const review = name === "edit" || name === "write" ? readReview(outcome.result.details) : undefined
                if (review?.notes.length) {
                    outcomes.push(outcome)
                    // Native codemode aborts its per-call signal when a script ends independently.
                    // Do not claim that failure/cancellation as our own interruption.
                    if (!options?.signal?.aborted && !signal?.aborted) {
                        ownedInterruption = true
                        handoff.abort(new Error("Return control to the model for user review notes"))
                    }
                }
                return outcome
            }
            // Native contexts have a non-configurable executeTool value. Copy descriptors
            // to preserve live getters while replacing it on a separate context object.
            const context: ExtensionToolContext = Object.create(Object.getPrototypeOf(ctx), {
                ...Object.getOwnPropertyDescriptors(ctx),
                executeTool: { value: executeTool },
            })
            const result = await native.execute(id, input, combined, onUpdate, context)
            if (!outcomes.length) return result
            const handled = ownedInterruption && !signal?.aborted
            const explanation = handled
                ? "Script stopped for user review. The child edit outcome is final; do not repeat an accepted edit. Native cancellation text below describes the stopped script, not a failed accepted edit."
                : "User review notes were returned. The native script failure or external cancellation is preserved; child edit outcomes remain final."
            const notes = outcomes.flatMap((outcome) => outcome.result.content)
            return {
                ...result,
                ...(handled ? { isError: false } : {}),
                content: [{ type: "text", text: explanation }, ...notes, ...result.content],
                details: Object.assign({}, result.details, {
                    reviewHandoff: { status: handled ? "returned-to-model" : "failure-preserved", outcomes },
                }),
            }
        },
    }
}
