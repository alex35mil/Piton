/**
 * Always-on rules enter the system prompt; path-scoped rules stay lazy.
 * Reads queue full reminders, including nested reads. Later reads of a queued rule add
 * nothing; reads of a visible rule get a compact reminder. Only a successful model
 * response after context delivery establishes visibility for edit/write gates.
 * A gate that refuses an edit queues its rules too, and holds the refused calls (held-calls.ts).
 * Visible rule versions follow the session branch; compaction clears them.
 * Glob matching supports *, **, ?, and brace expansion ({a,b}).
 */

import * as fs from "node:fs"
import * as path from "node:path"

import {
    convertToLlm,
    type ExtensionAPI,
    type ExtensionContext,
    type ContextWithSystemEvent,
    type ToolCallEvent,
} from "@earendil-works/pi-coding-agent"
import type { TextContent, ImageContent } from "@earendil-works/pi-ai"

import {
    describeIssue,
    HELD_CALLS_TOOL,
    matchesRule,
    normalizePosixPath,
    type RuleFile,
    type RuleInventory,
    scanRules,
} from "../__lib/rules.js"
import { resolveSettings, section } from "../__lib/settings.js"
import { describeCall, HeldCalls, type Refused, registerHeldCallsTool } from "./held-calls.js"

const EXTENSION = "rules"

const RULES_STATE_ENTRY = "rules-state"

interface RuntimeState extends RuleInventory {
    pendingRuleIds: Set<string>
    deliveryRuleIds: Set<string>
    visibleRuleIds: Set<string>
    /**
     * The edit this turn blocked for an unseen rule, if any. Calls after it in the same turn (siblings in one message,
     * or a script's later calls) would run on code that edit was meant to change, so they're blocked too, reads aside.
     */
    blockedEdit: { tool: string; path: string } | undefined
    /** The refused calls, until they run or the session leaves this branch. */
    held: HeldCalls
    /**
     * Edits and writes of rule files in flight, by tool call: the file, and whether the model had seen the version the
     * call changes. A rule file the model wrote, or edited from a version it had seen, is seen in its new version too.
     */
    ruleFileChanges: Map<string, { filePath: string; seenBefore: boolean }>
}

type ContentPart = TextContent | ImageContent

export default function (pi: ExtensionAPI) {
    const runtime: RuntimeState = {
        ...scanRules(process.cwd()),
        pendingRuleIds: new Set(),
        deliveryRuleIds: new Set(),
        visibleRuleIds: new Set(),
        blockedEdit: undefined,
        held: new HeldCalls(),
        ruleFileChanges: new Map(),
    }
    registerHeldCallsTool(pi, runtime.held)
    const syncState = (ctx: ExtensionContext) => refreshRuntimeState(runtime, ctx)
    const resetState = (ctx: ExtensionContext) => {
        runtime.pendingRuleIds.clear()
        runtime.deliveryRuleIds.clear()
        runtime.blockedEdit = undefined
        runtime.held.clear()
        syncState(ctx)
    }
    /** Queues the rules the model neither has nor is about to get, and returns them. */
    const queueRules = (rules: RuleFile[]): RuleFile[] => {
        const queued = rules.filter(
            (rule) => !runtime.visibleRuleIds.has(rule.id) && !runtime.pendingRuleIds.has(rule.id),
        )
        for (const rule of queued) runtime.pendingRuleIds.add(rule.id)
        if (queued.length > 0) {
            pi.appendEntry(`${EXTENSION}:load`, {
                paths: queued.map((rule) => normalizePosixPath(path.relative(runtime.repoRoot, rule.filePath))),
            })
        }
        return queued
    }

    const announceStartup = (ctx: ExtensionContext) => {
        const alwaysOn = runtime.rules.filter((r) => r.patterns.length === 0)
        const conditional = runtime.rules.filter((r) => r.patterns.length > 0)
        if (alwaysOn.length === 0 && conditional.length === 0 && runtime.issues.length === 0) {
            ctx.ui.setWidget(`${EXTENSION}:startup`, undefined)
            return
        }
        const lines: string[] = []
        if (runtime.issues.length > 0) {
            lines.push("Rules:")
            for (const issue of runtime.issues) lines.push(`- ${describeIssue(issue)}`)
        }
        if (alwaysOn.length > 0) {
            if (lines.length > 0) lines.push("")
            lines.push("Always-on:")
            for (const rule of alwaysOn) lines.push(`- ${ruleLabel(rule)}`)
        }
        if (conditional.length > 0) {
            if (lines.length > 0) lines.push("")
            lines.push("Conditional:")
            for (const rule of conditional) lines.push(`- ${ruleLabel(rule)}`)
        }
        ctx.ui.setWidget(`${EXTENSION}:startup`, lines)
    }

    pi.on("session_start", async (_event, ctx) => {
        resetState(ctx)
        announceStartup(ctx)
    })
    // pi discovers `.agents/skills` up to the repository root; piton's chain adds the parent folders' and the global
    // tier's (`agents/skills`). A configuration error adds none; the rules widget reports it.
    pi.on("resources_discover", async (event) => {
        try {
            const skillPaths = section(resolveSettings(event.cwd).instructions).skills.filter((dir) =>
                fs.existsSync(dir),
            )
            return { skillPaths }
        } catch {
            return {}
        }
    })
    pi.on("session_tree", async (_event, ctx) => resetState(ctx))
    pi.on("session_compact", async () => {
        runtime.pendingRuleIds.clear()
        runtime.deliveryRuleIds.clear()
        runtime.visibleRuleIds.clear()
        runtime.blockedEdit = undefined
        persistVisibleRuleState(pi, runtime)
    })
    pi.on("turn_start", async (_event, ctx) => {
        runtime.blockedEdit = undefined
        syncState(ctx)
    })

    pi.registerCommand("rules", {
        description: "Show discovered rules and current activation state",
        handler: async (_args, ctx) => {
            syncState(ctx)
            await ctx.ui.editor("Rules", formatRulesReport(runtime))
        },
    })

    pi.on("before_agent_start", async (event, ctx) => {
        runtime.deliveryRuleIds.clear()
        syncState(ctx)
        // A named section, not a whole-prompt override, so other extensions' sections still reach the model.
        // Not `rules`: that's pi's built-in section of agent guidelines.
        const prompt = buildRulesSystemPrompt(runtime)
        if (prompt) event.systemPromptOptions.sections.project_rules = prompt
        else delete event.systemPromptOptions.sections.project_rules
    })

    pi.on("turn_end", (event, ctx) => {
        syncState(ctx)
        const text = modelText(event.context.contextMessages)
        const missing = runtime.rules.filter(
            (rule) => runtime.pendingRuleIds.has(rule.id) && !text.some((part) => part.includes(buildRuleText(rule))),
        )
        const held = runtime.held.takeFromScripts()
        if (missing.length === 0 && held.length === 0) return
        return {
            entries: [
                ...(missing.length === 0
                    ? []
                    : [
                          {
                              type: "custom_message" as const,
                              customType: "rules-delivery",
                              display: false,
                              content: buildFullReminder(missing),
                              details: { rulesDelivery: { ids: missing.map((rule) => rule.id) } },
                          },
                      ]),
                ...(held.length === 0
                    ? []
                    : [
                          {
                              type: "custom_message" as const,
                              customType: "rules-held-calls",
                              display: false,
                              content: `<system-reminder>These calls of your script were held, not run. Run the ones the rules don't change with ${HELD_CALLS_TOOL}:\n${held.map((call) => `- ${describeCall(call)}`).join("\n")}\n</system-reminder>`,
                          },
                      ]),
            ],
        }
    })

    pi.on("context_with_system", (event, ctx) => {
        syncState(ctx)
        const text = modelText(event.messages)
        runtime.deliveryRuleIds = new Set(
            runtime.rules
                .filter(
                    (rule) =>
                        runtime.pendingRuleIds.has(rule.id) && text.some((part) => part.includes(buildRuleText(rule))),
                )
                .map((rule) => rule.id),
        )
    })

    pi.on("message_end", (event, ctx) => {
        if (event.message.role !== "assistant") return
        const delivered = new Set(runtime.deliveryRuleIds)
        runtime.deliveryRuleIds.clear()
        if (event.message.stopReason === "error" || event.message.stopReason === "aborted") return
        syncState(ctx)
        let changed = false
        for (const rule of runtime.rules) {
            if (!delivered.has(rule.id) || runtime.visibleRuleIds.has(rule.id)) continue
            runtime.visibleRuleIds.add(rule.id)
            runtime.pendingRuleIds.delete(rule.id)
            changed = true
        }
        if (changed) persistVisibleRuleState(pi, runtime)
    })

    pi.on("tool_call", async (event, ctx) => {
        const targetPath = editTarget(event, ctx.cwd)
        let missingRules: RuleFile[] = []
        if (targetPath !== undefined) {
            syncState(ctx)
            missingRules = getConditionalRulesForTarget(runtime, targetPath).filter(
                (rule) => !runtime.visibleRuleIds.has(rule.id),
            )
            // Also for an edit refused below for an earlier one: its rules come in the same round trip.
            queueRules(missingRules)
        }

        // After a blocked edit, the rest of the turn waits for the rules. Reads still run: they change nothing.
        const blocked = runtime.blockedEdit
        if (blocked && event.toolName !== "read") {
            const refused = runtime.held.refuse(event, targetPath, pi.getAllTools())
            return {
                block: true,
                reason: refusal(
                    refused,
                    `Not run: an earlier ${blocked.tool} of ${blocked.path} in this batch was blocked by the rules extension.`,
                ),
            }
        }
        if (targetPath === undefined) return
        if (missingRules.length === 0) {
            if (isRuleFilePath(runtime, targetPath)) {
                const current = runtime.rules.find((rule) => rule.filePath === targetPath)
                runtime.ruleFileChanges.set(event.toolCallId, {
                    filePath: targetPath,
                    seenBefore: current === undefined || runtime.visibleRuleIds.has(current.id),
                })
            }
            return
        }

        runtime.blockedEdit = { tool: event.toolName, path: targetPath }
        const refused = runtime.held.refuse(event, targetPath, pi.getAllTools())
        return {
            block: true,
            reason: refusal(
                refused,
                `Blocked by rules extension before ${event.toolName} ${targetPath}: you hadn't been given its path-scoped rules. They come with this batch's results, so don't read a file for them. Later calls in this batch don't run, except reads.`,
            ),
        }
    })

    pi.on("tool_result", async (event, ctx) => {
        if (event.toolName === "edit" || event.toolName === "write") {
            const change = runtime.ruleFileChanges.get(event.toolCallId)
            runtime.ruleFileChanges.delete(event.toolCallId)
            if (!change || event.isError) return
            // The model wrote this version: a write authored it whole, and an edit knows it when it knew the version
            // it changed. Either way the next edit in its scope needn't read it again.
            if (event.toolName === "edit" && !change.seenBefore) return
            syncState(ctx)
            const updated = runtime.rules.find((rule) => rule.filePath === change.filePath)
            if (!updated || updated.patterns.length === 0 || runtime.visibleRuleIds.has(updated.id)) return
            runtime.visibleRuleIds.add(updated.id)
            runtime.pendingRuleIds.delete(updated.id)
            persistVisibleRuleState(pi, runtime)
            return
        }
        if (event.toolName !== "read" || event.isError) return

        syncState(ctx)

        const rawPath = (event.input as { path?: string }).path
        if (typeof rawPath !== "string" || !rawPath.trim()) return

        const targetPath = resolveToolPath(rawPath, ctx.cwd)
        const matchingRules = runtime.rules.filter(
            (rule) =>
                rule.patterns.length > 0 &&
                (rule.filePath === targetPath || matchesRule(rule, targetPath, runtime.repoRoot)),
        )

        if (matchingRules.length === 0) return

        // A visible rule reached the model in an earlier response: point back to it. A queued rule's full text came
        // with an earlier read in this batch or an unconfirmed response (or `turn_end` restores it): add nothing.
        const newRules = queueRules(matchingRules)
        const existingRules = matchingRules.filter((rule) => runtime.visibleRuleIds.has(rule.id))
        if (newRules.length === 0 && existingRules.length === 0) return
        const parts: string[] = []
        if (newRules.length > 0) parts.push(buildFullReminder(newRules))
        if (existingRules.length > 0) parts.push(buildCompactReminder(existingRules))
        return {
            content: appendTextContent(event.content, parts.join("\n\n")),
            details: {
                ...(typeof event.details === "object" && event.details !== null ? event.details : {}),
                rulesDelivery: { ids: newRules.map((rule) => rule.id) },
            },
        }
    })
}

/** The file an `edit` or `write` changes, or `undefined` for any other call and for one without a path. */
function editTarget(event: ToolCallEvent, cwd: string): string | undefined {
    if (event.toolName !== "edit" && event.toolName !== "write") return undefined
    const rawPath = (event.input as { path?: unknown }).path
    return typeof rawPath === "string" && rawPath.trim() ? resolveToolPath(rawPath, cwd) : undefined
}

/** A refusal's text. The number comes first: a script's list of failed calls cuts long errors in the middle. */
function refusal(refused: Refused, why: string): string {
    switch (refused.kind) {
        case "held":
            return `Held as call ${refused.id}. ${why} Once you have the rules, run it unchanged with ${HELD_CALLS_TOOL}, or send a changed call instead.`
        case "stillHeld":
            return why
        case "notHeld":
            return `${why} Once you have the rules, send this call again.`
    }
}

function ruleIds(value: unknown): string[] {
    return Array.isArray(value) ? value.filter((id): id is string => typeof id === "string") : []
}

function restoreRuleState(ctx: ExtensionContext, rules: RuleFile[]) {
    const allowed = new Set(rules.map((rule) => rule.id))
    let visible = new Set<string>()
    const pending = new Set<string>()
    for (const entry of ctx.sessionManager.getBranch()) {
        if (entry.type === "compaction") {
            visible.clear()
            pending.clear()
        } else if (entry.type === "custom" && entry.customType === RULES_STATE_ENTRY) {
            const data = entry.data
            if (!data || typeof data !== "object" || !("visible" in data)) continue
            visible = new Set(ruleIds(data.visible).filter((id) => allowed.has(id)))
            for (const id of visible) pending.delete(id)
        }
        const details =
            entry.type === "custom_message" && entry.customType === "rules-delivery"
                ? entry.details
                : entry.type === "message" &&
                    entry.message.role === "toolResult" &&
                    entry.message.toolName === "read" &&
                    !entry.message.isError
                  ? entry.message.details
                  : undefined
        if (!details || typeof details !== "object" || !("rulesDelivery" in details)) continue
        const delivery = details.rulesDelivery
        if (!delivery || typeof delivery !== "object" || !("ids" in delivery)) continue
        for (const id of ruleIds(delivery.ids)) {
            if (allowed.has(id) && !visible.has(id)) pending.add(id)
        }
    }
    return { visible, pending }
}

function refreshRuntimeState(runtime: RuntimeState, ctx: ExtensionContext) {
    const scanned = scanRules(ctx.cwd)
    const restored = restoreRuleState(ctx, scanned.rules)
    const allowed = new Set(scanned.rules.map((rule) => rule.id))
    Object.assign(runtime, scanned)
    runtime.visibleRuleIds = restored.visible
    runtime.pendingRuleIds = new Set(
        [...runtime.pendingRuleIds, ...restored.pending].filter((id) => allowed.has(id) && !restored.visible.has(id)),
    )
}

function persistVisibleRuleState(pi: ExtensionAPI, runtime: RuntimeState) {
    pi.appendEntry(RULES_STATE_ENTRY, { visible: [...runtime.visibleRuleIds].sort() })
}

function modelText(messages: ContextWithSystemEvent["messages"]): string[] {
    return convertToLlm(messages).flatMap((message) =>
        typeof message.content === "string"
            ? [message.content]
            : message.content.filter((part) => part.type === "text").map((part) => part.text),
    )
}

function getActiveRules(runtime: RuntimeState): RuleFile[] {
    return runtime.rules.filter((rule) => rule.patterns.length === 0 || runtime.visibleRuleIds.has(rule.id))
}

function getUnloadedConditionalRules(runtime: RuntimeState): RuleFile[] {
    return runtime.rules.filter((rule) => rule.patterns.length > 0 && !runtime.visibleRuleIds.has(rule.id))
}

/** Whether a path is a rule file: one the inventory has, or a new Markdown file in one of its rule folders. */
function isRuleFilePath(runtime: RuntimeState, targetPath: string): boolean {
    if (runtime.rules.some((rule) => rule.filePath === targetPath)) return true
    return (
        targetPath.endsWith(".md") &&
        runtime.ruleDirs.some(({ dir }) => targetPath.startsWith(canonicalPath(path.resolve(dir)) + path.sep))
    )
}

function getConditionalRulesForTarget(runtime: RuntimeState, targetPath: string): RuleFile[] {
    return runtime.rules.filter((rule) => rule.patterns.length > 0 && matchesRule(rule, targetPath, runtime.repoRoot))
}

/** A rule as the widget and `/rules` name it, with the base rule a user's file replaces. */
function ruleLabel(rule: RuleFile): string {
    switch (rule.role.kind) {
        case "replacement":
            return `${rule.displayPath} (replaces base: ${rule.role.name})`
        case "base":
        case "own":
            return rule.displayPath
    }
}

function buildRulesSystemPrompt(runtime: RuntimeState): string {
    const alwaysOnRules = runtime.rules.filter((rule) => rule.patterns.length === 0)
    const conditionalRules = runtime.rules.filter((rule) => rule.patterns.length > 0)

    if (alwaysOnRules.length === 0 && conditionalRules.length === 0) return ""

    const lines: string[] = []
    lines.push("Follow the active rules below when working in this project.")

    if (alwaysOnRules.length > 0) {
        lines.push("")
        lines.push("### Active rules")
        for (const rule of alwaysOnRules) {
            lines.push("")
            lines.push(`#### ${rule.displayPath}`)
            lines.push("")
            lines.push(rule.body)
        }
    }

    if (conditionalRules.length > 0) {
        lines.push("")
        lines.push(
            "Some rules are path-scoped. Read relevant files before composing an editing script. A read queues their rules for the next model response; a nested read or a read in the same pre-authored tool batch does not authorize edits. Return from the script to receive new rules before editing that scope. An edit in a scope whose rules you don't have is held with the rest of its batch, except reads, and the rules come with the results: then run the held calls the rules don't change with run_held_calls instead of sending them again. Already-visible scopes need no extra rule-loading round trip.",
        )
    }

    return lines.join("\n")
}

function buildRuleText(rule: RuleFile): string {
    const patterns = rule.patterns.join(", ")
    return `You must follow these path-scoped rules when reviewing, editing, or writing any file matching the following path patterns ${patterns}:\n\n#### Rules for paths: ${patterns}\n${rule.body}`
}

function buildFullReminder(rules: RuleFile[]): string {
    return `<system-reminder>\n\n${rules.map(buildRuleText).join("\n\n")}\n</system-reminder>`
}

function buildCompactReminder(rules: RuleFile[]): string {
    const patterns = rules.map((rule) => rule.patterns.join(", ")).join(", ")
    return `<system-reminder>This file matches path-scoped rules for paths ${patterns} - you loaded them earlier. Follow the loaded rules.</system-reminder>`
}

function formatRulesReport(runtime: RuntimeState): string {
    const activeRuleIds = new Set(getActiveRules(runtime).map((rule) => rule.id))
    const unloadedRules = getUnloadedConditionalRules(runtime)

    const lines: string[] = []
    lines.push(`Repo root: ${runtime.repoRoot}`)
    for (const issue of runtime.issues) lines.push(describeIssue(issue))
    for (const { dir, level } of runtime.ruleDirs) lines.push(`Rules dir (${level}): ${dir}`)
    lines.push("")

    lines.push(`Rules: ${runtime.rules.length}`)
    lines.push(`Active: ${activeRuleIds.size}`)
    lines.push(`Awaiting model delivery: ${runtime.pendingRuleIds.size}`)
    lines.push(`Unloaded conditional: ${unloadedRules.length}`)
    lines.push("")

    lines.push("Active rules")
    if (activeRuleIds.size === 0) {
        lines.push("  (none)")
    } else {
        for (const rule of getActiveRules(runtime)) {
            const applies = rule.patterns.length > 0 ? ` [${rule.patterns.join(", ")}]` : ""
            lines.push(`  - ${ruleLabel(rule)}${applies}`)
            lines.push(`    ${rule.filePath}`)
        }
    }

    lines.push("")
    lines.push("Unloaded conditional rules")
    if (unloadedRules.length === 0) {
        lines.push("  (none)")
    } else {
        for (const rule of unloadedRules) {
            lines.push(`  - ${ruleLabel(rule)} [${rule.patterns.join(", ")}]`)
            lines.push(`    ${rule.filePath}`)
        }
    }

    return lines.join("\n")
}

// Tool paths are matched against the resolver's canonical repository root (`/private/var/...`, not `/var/...`), so
// they're canonicalized too: the nearest existing ancestor through realpath, the rest appended. A leading `@` is part
// of the name, as in pi's file tools (`@types/global.d.ts`).
function resolveToolPath(rawPath: string, cwd: string): string {
    const cleaned = rawPath.trim()
    const absolute = !cleaned
        ? path.resolve(cwd)
        : path.isAbsolute(cleaned)
          ? path.resolve(cleaned)
          : path.resolve(cwd, cleaned)
    return canonicalPath(absolute)
}

function canonicalPath(absolute: string): string {
    let existing = absolute
    const rest: string[] = []
    while (!fs.existsSync(existing)) {
        const parent = path.dirname(existing)
        if (parent === existing) return absolute
        rest.unshift(path.basename(existing))
        existing = parent
    }
    try {
        return path.join(fs.realpathSync(existing), ...rest)
    } catch {
        return absolute
    }
}

function appendTextContent(content: unknown, text: string): ContentPart[] {
    const parts: ContentPart[] = Array.isArray(content)
        ? content.map((part: unknown) => ({ ...(part as ContentPart) }))
        : []

    for (let i = parts.length - 1; i >= 0; i--) {
        const part = parts[i]
        if (part.type !== "text") continue
        parts[i] = { ...part, text: `${part.text}\n\n${text}` }
        return parts
    }

    parts.push({ type: "text", text })
    return parts
}
