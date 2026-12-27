/**
 * The calls the rules gate refused, kept so the agent needn't write them again: once it has the rules, it runs the ones
 * they don't change by number. A held call gets no special treatment when it runs: it goes through the rules gate and
 * the permissions like any other call.
 */

import { createHash } from "node:crypto"
import * as fs from "node:fs"

import type { AgentToolResult, ExtensionAPI, ToolCallEvent, ToolInfo } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import { readReview } from "../__lib/review-notes.js"
import { HELD_CALLS_TOOL } from "../__lib/rules.js"

type FileVersion = { kind: "absent" } | { kind: "content"; hash: string } | { kind: "unreadable" }

/** What has to be unchanged for a held call to run. */
type Precondition =
    | { kind: "none" }
    /** A `write` replaces the whole file, so it would silently drop a change made since. An `edit` matches its text. */
    | { kind: "sameFile"; path: string; version: FileVersion }

export interface HeldCall {
    id: number
    toolName: string
    input: Record<string, unknown>
    precondition: Precondition
}

/** What became of a call the gate refused. */
export type Refused =
    | { kind: "held"; id: number }
    /** `run_held_calls` made it: it stays held under the number it has. */
    | { kind: "stillHeld" }
    /** No tool can make this call, so only the agent can send it again. */
    | { kind: "notHeld" }

type Taken =
    | { kind: "taken"; calls: HeldCall[] }
    | { kind: "unknown"; ids: number[] }
    | { kind: "changed"; calls: HeldCall[] }

export class HeldCalls {
    private readonly calls = new Map<number, HeldCall>()
    private nextId = 1
    /** The `run_held_calls` calls in progress, by tool call id. */
    private readonly runs = new Set<string>()
    /** Held this turn from a script, which may have dropped the refusals that name their numbers. */
    private fromScripts: HeldCall[] = []

    /** `targetPath` is the file an `edit` or `write` changes. */
    refuse(event: ToolCallEvent, targetPath: string | undefined, tools: ToolInfo[]): Refused {
        if (event.parentToolCallId !== undefined && this.runs.has(event.parentToolCallId)) return { kind: "stillHeld" }
        if (!isCallable(event.toolName, tools)) return { kind: "notHeld" }
        const call: HeldCall = {
            id: this.nextId++,
            toolName: event.toolName,
            input: structuredClone(event.input) as Record<string, unknown>,
            precondition:
                event.toolName === "write" && targetPath !== undefined
                    ? { kind: "sameFile", path: targetPath, version: fileVersion(targetPath) }
                    : { kind: "none" },
        }
        this.calls.set(call.id, call)
        if (event.parentToolCallId !== undefined) this.fromScripts.push(call)
        return { kind: "held", id: call.id }
    }

    /** The calls held from scripts since the last time, for the agent to be told. */
    takeFromScripts(): HeldCall[] {
        const calls = this.fromScripts
        this.fromScripts = []
        return calls
    }

    clear(): void {
        this.calls.clear()
        this.fromScripts = []
    }

    /** Takes the calls out, so none runs twice; nothing is taken unless all can run. */
    private take(ids: number[]): Taken {
        const unique = [...new Set(ids)]
        const unknown = unique.filter((id) => !this.calls.has(id))
        if (unknown.length > 0) return { kind: "unknown", ids: unknown }
        const calls = unique.flatMap((id) => this.calls.get(id) ?? [])
        const changed = calls.filter((call) => !holds(call.precondition))
        if (changed.length > 0) return { kind: "changed", calls: changed }
        for (const call of calls) this.calls.delete(call.id)
        return { kind: "taken", calls }
    }

    /** Runs `run` with the calls taken out; those it doesn't report done are held again, also when it throws. */
    async using<T>(
        toolCallId: string,
        ids: number[],
        run: (calls: HeldCall[], done: (call: HeldCall) => void) => Promise<T>,
    ): Promise<T> {
        const taken = this.take(ids)
        switch (taken.kind) {
            case "unknown":
                throw new Error(
                    `Nothing ran. Not held: ${numbers(taken.ids)}. A call that ran, or was held before the session restarted, isn't held: send it again if it's still needed.`,
                )
            case "changed":
                throw new Error(
                    `Nothing ran. The file changed after the write was held: ${taken.calls.map(describeCall).join("; ")}. Read it and send a new write, and run the other calls without it.`,
                )
            case "taken":
                break
        }
        const left = new Map(taken.calls.map((call) => [call.id, call]))
        this.runs.add(toolCallId)
        try {
            return await run(taken.calls, (call) => left.delete(call.id))
        } finally {
            this.runs.delete(toolCallId)
            for (const [id, call] of left) this.calls.set(id, call)
        }
    }
}

export function registerHeldCallsTool(pi: Pick<ExtensionAPI, "registerTool">, held: HeldCalls): void {
    pi.registerTool({
        name: HELD_CALLS_TOOL,
        label: "run held calls",
        description:
            "Run calls that were held because an edit's path-scoped rules weren't loaded, exactly as you sent them. Use it once you have the rules, instead of sending the same content again; leave out a call the rules change, and send the changed one yourself. Runs them one at a time in the order given and stops at the first that fails; calls that didn't succeed stay held.",
        parameters: Type.Object({
            calls: Type.Array(Type.Integer({ minimum: 1 }), {
                minItems: 1,
                description: 'The numbers of the calls to run, in order ("Held as call 3" is 3)',
            }),
        }),
        exposure: "model-only",
        async execute(toolCallId, params, signal, onUpdate, ctx) {
            return held.using(toolCallId, params.calls, async (calls, done) => {
                const content: AgentToolResult<unknown>["content"] = []
                const result = (stopped: string | undefined, left: HeldCall[]) => {
                    const ending = [
                        ...(stopped === undefined ? [] : [stopped]),
                        ...(left.length > 0 ? [`Still held: ${numbers(left.map((call) => call.id))}.`] : []),
                    ].join(" ")
                    if (ending) content.push({ type: "text", text: ending })
                    return { content, details: { held: left.map((call) => call.id) } }
                }
                for (const [index, call] of calls.entries()) {
                    if (signal?.aborted) return { ...result("Stopped.", calls.slice(index)), isError: true }
                    // Again, now that it's this call's turn: the calls before it may have run or waited for long.
                    if (!holds(call.precondition)) {
                        const stopped = `Stopped: the file changed after the write was held: ${describeCall(call)}. Read it and send a new write.`
                        return { ...result(stopped, calls.slice(index)), isError: true }
                    }
                    content.push({ type: "text", text: `Call ${describeCall(call)}:` })
                    const outcome = await ctx.executeTool(call.toolName, structuredClone(call.input), {
                        signal,
                        onUpdate: (partial) =>
                            onUpdate?.({ content: [...content, ...partial.content], details: { held: [] } }),
                    })
                    content.push(...outcome.result.content)
                    if (outcome.isError)
                        return { ...result(`Stopped: call ${call.id} failed.`, calls.slice(index)), isError: true }
                    done(call)
                    // The user's notes come before any further work, as when a script's edit gets them.
                    if (readReview(call.toolName, outcome.result.details)?.notes.length)
                        return result("Stopped for the user's review notes.", calls.slice(index + 1))
                }
                return result(undefined, [])
            })
        },
    })
}

/** A held call in a line: its number, its tool, and what it's about. */
export function describeCall(call: HeldCall): string {
    const subject = [call.input.path, call.input.command].find((value) => typeof value === "string")
    if (typeof subject !== "string") return `${call.id} (${call.toolName})`
    const line = subject.split("\n", 1)[0]!
    const short = line.length < subject.length || line.length > 100 ? `${line.slice(0, 100)}…` : line
    return `${call.id} (${call.toolName} ${short})`
}

function numbers(ids: number[]): string {
    return `${ids.length === 1 ? "call" : "calls"} ${ids.join(", ")}`
}

/** Whether another tool can make this call (`ctx.executeTool`), going by its tool's exposure. */
function isCallable(toolName: string, tools: ToolInfo[]): boolean {
    const exposure = tools.find((tool) => tool.name === toolName)?.exposure
    switch (exposure) {
        case "direct":
        case "codemode":
        case "deferred":
            return true
        case "model-only":
        case "hidden":
        case undefined:
            return false
    }
}

function holds(precondition: Precondition): boolean {
    switch (precondition.kind) {
        case "none":
            return true
        case "sameFile":
            return sameVersion(precondition.version, fileVersion(precondition.path))
    }
}

function fileVersion(file: string): FileVersion {
    try {
        return { kind: "content", hash: createHash("sha256").update(fs.readFileSync(file)).digest("hex") }
    } catch (error) {
        const code = (error as NodeJS.ErrnoException).code
        return { kind: code === "ENOENT" || code === "ENOTDIR" ? "absent" : "unreadable" }
    }
}

function sameVersion(before: FileVersion, now: FileVersion): boolean {
    switch (before.kind) {
        case "content":
            return now.kind === "content" && now.hash === before.hash
        case "absent":
        case "unreadable":
            return now.kind === before.kind
    }
}
