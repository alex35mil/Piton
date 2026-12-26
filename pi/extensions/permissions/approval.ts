/**
 * A permission prompt as an approval of the daemon's: what the call is, why it asks, and which broader answers would end
 * the question. The daemon asks, keeps "for this session", and saves "always".
 */

import * as path from "node:path"

import type { ApprovalOutcome, ApprovalRequest, ApprovalSubject } from "../__lib/approval.js"
import { theirReason } from "../__lib/approval.js"
import type { McpToolMetadata } from "../__lib/mcp.js"
import { type AskCause, getMatchValue, STATUS_REJECTED } from "./rules.js"

/** A tool call that needs the user, and why. */
export interface AskedCall {
    tool: string
    input: Record<string, unknown>
    cause: AskCause
    /** The file the `ask` rule is in. */
    ruleFile?: string
    /** For an MCP tool. */
    metadata?: McpToolMetadata
}

function why(call: AskedCall): string {
    switch (call.cause.kind) {
        case "rule":
            return `Your rule asks first: \`${call.cause.rule}\`${call.ruleFile ? `, in ${call.ruleFile}` : ""}.`
        case "session":
            return `You set \`${call.tool}\` to ask in this session.`
        case "redirect":
            return "It writes a file through a shell redirect, which allow rules don't cover."
        case "default":
            return "No rule allows it, so it asks."
        case "bashDefault":
            return call.cause.commands.length > 1
                ? `No rule allows these, so it asks: ${call.cause.commands.map((command) => `\`${command}\``).join(", ")}.`
                : "No rule allows this command, so it asks."
    }
}

/** What "always" would save: nothing when an allow rule wouldn't end the question. */
function always(call: AskedCall): ApprovalRequest["always"] {
    switch (call.cause.kind) {
        case "rule":
        case "session":
        case "redirect":
            return undefined
        case "bashDefault":
            return { commands: call.cause.commands }
        case "default": {
            if (call.metadata) return { rules: [`mcp(${call.metadata.serverName}, ${call.metadata.serverToolName})`] }
            const value = getMatchValue(call.tool, call.input)
            return { rules: [value ? `${call.tool}(${value})` : call.tool] }
        }
    }
}

/** The change an `edit` or `write` call makes; undefined for any other call. */
function change(call: AskedCall): Extract<ApprovalSubject, { kind: "change" }> | undefined {
    const file = String(call.input.path)
    switch (call.tool) {
        case "write":
            return {
                kind: "change",
                toolName: "write",
                toolInput: { path: file, content: String(call.input.content ?? "") },
            }
        case "edit": {
            const edits = Array.isArray(call.input.edits) ? call.input.edits : [call.input]
            return {
                kind: "change",
                toolName: "edit",
                toolInput: {
                    path: file,
                    edits: edits.map((edit) => ({ oldText: String(edit.oldText), newText: String(edit.newText) })),
                },
            }
        }
        default:
            return undefined
    }
}

/** The arguments by name, each as text. */
function argumentsText(input: Record<string, unknown>): Record<string, string> {
    return Object.fromEntries(
        Object.entries(input)
            .filter(([, value]) => value !== undefined)
            .map(([name, value]) => [name, typeof value === "string" ? value : JSON.stringify(value, null, 2)]),
    )
}

/** The question for `call`. */
export function permissionApproval(call: AskedCall): ApprovalRequest {
    const { tool, input } = call
    const value = getMatchValue(tool, input)
    const reason = tool === "bash" && typeof input.reason === "string" ? input.reason : undefined
    const common = {
        asker: { kind: "agent" as const, ...(reason ? { reason } : {}) },
        notes: [{ text: why(call) }],
        always: always(call),
    }
    // What the session's approval covers: exactly this command, path, or address, else the tool.
    const key = JSON.stringify(value ? [tool, value] : [tool])
    if (tool === "bash" && value) {
        return {
            ...common,
            title: "Run this command?",
            subject: { kind: "command", command: value },
            session: { key, label: "Allow for this session" },
        }
    }
    const changed = change(call)
    if (changed) {
        return {
            ...common,
            title: `${changed.toolName === "edit" ? "Edit" : "Write"} \`${path.basename(changed.toolInput.path)}\`?`,
            subject: changed,
            session: { key, label: `Allow ${changed.toolName}s of this file for this session` },
        }
    }
    const name = call.metadata?.serverToolName ?? tool
    const covered = value ? `\`${name}\` here` : `\`${name}\``
    return {
        ...common,
        title: `Let the agent use \`${name}\`?`,
        subject: {
            kind: "tool_call",
            tool: name,
            ...(call.metadata ? { server: call.metadata.serverName } : {}),
            arguments: argumentsText(input),
        },
        session: { key, label: `Allow ${covered} for this session` },
    }
}

/** Why a call the user was asked about doesn't run, for the agent; undefined when it does. */
export function notApproved(outcome: ApprovalOutcome): string | undefined {
    switch (outcome.outcome) {
        case "approved":
        case "applied":
            return undefined
        case "denied":
            return `${STATUS_REJECTED} The user denied it.${theirReason(outcome.reason)}`
        case "not_answered":
            return `${STATUS_REJECTED} Not run: ${outcome.reason}. That isn't a denial.`
    }
}
