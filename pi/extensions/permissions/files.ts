import * as fs from "node:fs"

import {
    createEditToolDefinition,
    createWriteToolDefinition,
    type AgentToolResult,
    type ExtensionAPI,
    type ExtensionToolContext,
    type ToolDefinition,
} from "@earendil-works/pi-coding-agent"
import type { TSchema } from "typebox"

import { channel, requestWrite, type ProtectedOutcome, type SessionChannel } from "../__lib/agent.js"
import { requestApproval, theirReason, type ApprovalRequest } from "../__lib/approval.js"
import { isProtected } from "../__lib/protected.js"
import { type FileReviewDetails, isFileReviewDetails } from "../__lib/review-notes.js"
import { notApproved } from "./approval.js"
import { EditorChoiceValidator, fileReviewResult } from "./review.js"

type FileKind = "edit" | "write"
// An ask carries its question, a deny the reason returned to the model.
export type FilePermission =
    | { mode: "allow" }
    | { mode: "ask"; approval: ApprovalRequest }
    | { mode: "deny"; reason: string }
export type FilePermissionResolver = (
    kind: FileKind,
    input: Record<string, unknown>,
    ctx: ExtensionToolContext,
) => Promise<FilePermission>

// A native operation hook returns an editor-owned outcome without continuing the file mutation.
class ReviewedFile extends Error {
    constructor(
        readonly result: AgentToolResult<FileReviewDetails>,
        readonly completion: "review" | "turn-abort",
    ) {
        super("File review completed")
    }
}

type ReviewNotes = FileReviewDetails["review"]["notes"]

/** The user accepted the change as proposed, and it's written. */
function accepted(file: string, notes: ReviewNotes): ReviewedFile {
    return new ReviewedFile(
        fileReviewResult(
            { kind: "piton-file-review", outcome: "accepted", path: file, notes },
            `[accepted] User approved the edit. Changes applied to ${file} as proposed.`,
        ),
        "review",
    )
}

/** The user's own version is written instead. */
function modified(file: string, content: string, notes: ReviewNotes): ReviewedFile {
    return new ReviewedFile(
        fileReviewResult(
            { kind: "piton-file-review", outcome: "modified", path: file, notes },
            `[accepted] User approved with modifications. ${file} was updated with user's version, which differs from what you proposed. Current content of ${file}:\n\`\`\`\n${content}\n\`\`\``,
        ),
        "review",
    )
}

/** The user rejected it. With nothing for the agent the run stops, and that abort doesn't replace the result. */
function rejected(file: string, notes: ReviewNotes, reason?: string): ReviewedFile {
    return new ReviewedFile(
        fileReviewResult(
            { kind: "piton-file-review", outcome: "rejected", path: file, notes },
            `[rejected] User rejected the edit to ${file}. File unchanged.${theirReason(reason)}`,
        ),
        notes.length === 0 && reason === undefined ? "turn-abort" : "review",
    )
}

/** The review with pi's own dialog: returns when the native tool should write the change, else throws the outcome. */
async function reviewFile(
    kind: FileKind,
    input: Record<string, unknown>,
    ctx: ExtensionToolContext,
    signal?: AbortSignal,
): Promise<void> {
    signal?.throwIfAborted()
    const target = String(input.path)
    const title = JSON.stringify({ prompt: `${kind}: ${target}`, toolName: kind, toolInput: input })
    const choice = await ctx.ui.select(title, ["Accept", "Reject"], { signal })
    signal?.throwIfAborted()
    if (choice === "Accept") return
    if (choice?.startsWith("{")) {
        const value: unknown = JSON.parse(choice)
        if (!EditorChoiceValidator.check(value)) throw new Error("Invalid editor file-review response")
        const notes = value.notes ?? []
        if (value.result === "Accepted") throw accepted(target, notes)
        if (value.result === "AcceptModified") throw modified(target, value.content, notes)
        if (notes.length) throw rejected(target, notes)
    }
    ctx.abort()
    throw rejected(target, [])
}

/**
 * The review through the daemon, which asks in every client: returns when the native tool should write the change, else
 * throws the outcome. The daemon stops the run for a rejection that says nothing.
 */
async function approveFile(
    session: SessionChannel,
    file: string,
    approval: ApprovalRequest,
    signal: AbortSignal | undefined,
): Promise<void> {
    const outcome = await requestApproval(session, approval, signal)
    switch (outcome.outcome) {
        case "approved":
            return
        case "applied": {
            const notes = outcome.notes as ReviewNotes
            throw outcome.content === undefined ? accepted(file, notes) : modified(file, outcome.content, notes)
        }
        case "denied":
            throw rejected(file, outcome.notes as ReviewNotes, outcome.reason)
        case "not_answered":
            throw new Error(notApproved(outcome))
    }
}

/**
 * A write to a protected file, through the daemon: it asks the user and writes on approval. Returns when written as
 * proposed; otherwise throws the outcome the agent gets.
 */
async function writeThroughDaemon(
    session: SessionChannel,
    file: string,
    content: string,
    signal: AbortSignal | undefined,
): Promise<void> {
    const outcome: ProtectedOutcome = await requestWrite(session, file, content, signal)
    switch (outcome.outcome) {
        case "approved": {
            if (!outcome.modified && outcome.notes.length === 0) return
            const notes = outcome.notes as ReviewNotes
            throw outcome.modified ? modified(file, outcome.content, notes) : accepted(file, notes)
        }
        case "rejected":
            throw rejected(file, outcome.notes as ReviewNotes, outcome.reason)
        case "refused":
            throw new Error(`[rejected] ${outcome.reason}`)
    }
}

/** The native tool with its writes sent to the daemon, for a protected file. Reads stay local (they're allowed). */
function protectedTool(
    kind: FileKind,
    cwd: string,
    write: (file: string, content: string) => Promise<void>,
): ToolDefinition {
    switch (kind) {
        case "edit":
            return createEditToolDefinition(cwd, {
                operations: {
                    access: (file) => fs.promises.access(file, fs.constants.R_OK),
                    readFile: (file) => fs.promises.readFile(file),
                    writeFile: write,
                },
            }) as unknown as ToolDefinition
        case "write":
            return createWriteToolDefinition(cwd, {
                operations: {
                    // The daemon creates missing folders; the sandbox can't.
                    mkdir: async () => {},
                    writeFile: write,
                },
            }) as unknown as ToolDefinition
    }
}

function isFileInput(value: unknown): value is Record<string, unknown> & { path: string } {
    return !!value && typeof value === "object" && "path" in value && typeof value.path === "string"
}

function wrapFileTool<TParams extends TSchema, TDetails, TRenderState>(
    native: ToolDefinition<TParams, TDetails | undefined, TRenderState>,
    makeReviewed: (
        cwd: string,
        review: () => Promise<void>,
    ) => ToolDefinition<TParams, TDetails | undefined, TRenderState>,
    resolvePermission: FilePermissionResolver,
    kind: FileKind,
): ToolDefinition<TParams, TDetails | FileReviewDetails | undefined, TRenderState> {
    const renderer = native.renderResult
    return {
        ...native,
        renderResult: renderer
            ? (result, options, theme, context) => {
                  const details = isFileReviewDetails(result.details) ? undefined : result.details
                  return renderer({ ...result, details }, options, theme, context)
              }
            : undefined,
        async execute(id, input, signal, onUpdate, ctx) {
            if (!isFileInput(input)) throw new Error("Expected a file path")
            const permission = await resolvePermission(kind, input, ctx)
            // A deny fails only this call; the turn continues.
            if (permission.mode === "deny") throw new Error(permission.reason)
            // A protected file always goes to the user, whatever the permission mode: through the daemon when this pi
            // runs under it (the sandbox can't write it), else with the review below.
            const protectedFile = isProtected(ctx.cwd, input.path)
            const current = channel()
            if (protectedFile && current.kind === "session") {
                const tool = protectedTool(kind, ctx.cwd, (file, content) =>
                    writeThroughDaemon(current, file, content, signal),
                )
                try {
                    return (await tool.execute(id, input as never, signal, onUpdate as never, ctx)) as never
                } catch (error) {
                    if (!(error instanceof ReviewedFile)) throw error
                    if (error.completion === "review") signal?.throwIfAborted()
                    return error.result
                }
            }
            if (permission.mode === "allow" && !protectedFile) return native.execute(id, input, signal, onUpdate, ctx)
            if (!ctx.hasUI) throw new Error(`[rejected] Blocked (no UI for confirmation): ${native.name}`)
            // The daemon asks in a session it launched; elsewhere pi does.
            const reviewed = makeReviewed(ctx.cwd, () =>
                current.kind === "session" && permission.mode === "ask"
                    ? approveFile(current, input.path, permission.approval, signal)
                    : reviewFile(kind, input, ctx, signal),
            )
            try {
                return await reviewed.execute(id, input, signal, onUpdate, ctx)
            } catch (error) {
                if (!(error instanceof ReviewedFile)) throw error
                if (error.completion === "review") signal?.throwIfAborted()
                return error.result
            }
        },
    }
}

export function registerPermissionFiles(pi: ExtensionAPI, resolvePermission: FilePermissionResolver) {
    pi.registerTool(
        wrapFileTool(
            createEditToolDefinition(process.cwd()),
            (cwd, review) =>
                createEditToolDefinition(cwd, {
                    operations: {
                        access: (file) => fs.promises.access(file, fs.constants.R_OK | fs.constants.W_OK),
                        async readFile(file) {
                            await review()
                            return fs.promises.readFile(file)
                        },
                        writeFile: (file, content) => fs.promises.writeFile(file, content, "utf-8"),
                    },
                }),
            resolvePermission,
            "edit",
        ),
    )
    pi.registerTool(
        wrapFileTool(
            createWriteToolDefinition(process.cwd()),
            (cwd, review) =>
                createWriteToolDefinition(cwd, {
                    operations: {
                        async mkdir(directory) {
                            await review()
                            await fs.promises.mkdir(directory, { recursive: true })
                        },
                        writeFile: (file, content) => fs.promises.writeFile(file, content, "utf-8"),
                    },
                }),
            resolvePermission,
            "write",
        ),
    )
}
