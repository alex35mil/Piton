/**
 * Recovers MCP servers whose connection failed. pi reconnects a dropped server on the next call to one of its tools,
 * but a server whose first connection failed never registered any, so nothing reaches it and pi doesn't try again.
 * This loop does: it reads each server's state from pi's `/mcp` and runs `/mcp reconnect` for the failed ones, for about
 * half an hour. After that only a prompt tries, and only remote servers: a local program that can't start won't fix
 * itself. pi still owns the connections; a server that is opening, connected, dropped, disabled, or needs a sign-in is
 * left alone. The states go to piton's daemon, which warns the user in the apps.
 */

import type { McpServerReport, McpServerRetry, McpServerState } from "../__lib/agent.js"

/** Where a server runs: a program pi starts, or an HTTP server. */
export type McpServerPlace = "local" | "remote"

export interface McpRecoveryOptions {
    /** Runs pi's `/mcp` command with `args` and returns what it reported. */
    runCommand: (args: string) => Promise<string>
    /** The servers to recover, by their configured names. */
    servers: () => ReadonlyMap<string, McpServerPlace>
    /** Called with every server's state when it differs from the last report. */
    report: (servers: McpServerReport[]) => void
    /** Called for each server that connected after it had failed. */
    onRecovered: (server: string) => void
    /** The delay before each background check; after the last one, only prompts try. */
    delaysMs?: readonly [number, ...number[]]
    /** After the last background check: how long after an attempt a prompt may start another. */
    promptIntervalMs?: number
}

export interface McpRecovery {
    /** Start the schedule over: servers were just registered, and pi is connecting them. */
    start(): void
    /** A prompt started: check now instead of waiting for the next check. */
    checkNow(): void
    /** End with the session: no check starts, and a running one starts no further reconnect. */
    stop(): void
}

type RecoveryState =
    | { kind: "stopped" }
    /** No server needs recovery. */
    | { kind: "idle" }
    /** `step`: the check's place in the schedule. */
    | { kind: "waiting"; step: number; timer: NodeJS.Timeout }
    | { kind: "checking" }
    /** The schedule ended with a server still failed: only prompts check. */
    | { kind: "givenUp" }

/** A server's state as pi's `/mcp` says it: what tries a failed one next is this loop's to say. */
type ReadState = Exclude<McpServerState, { kind: "failed" }> | { kind: "failed"; error: string }

const MINUTE = 60_000
/** About 30 minutes. */
const DELAYS_MS = [
    5_000,
    15_000,
    MINUTE,
    5 * MINUTE,
    5 * MINUTE,
    5 * MINUTE,
    5 * MINUTE,
    5 * MINUTE,
    5 * MINUTE,
] as const
const PROMPT_INTERVAL_MS = 5 * MINUTE

/** pi's word for a state, at the start of what follows the server's name; undefined for one this version doesn't know. */
function readState(word: string, error: string): ReadState | undefined {
    switch (word) {
        case "starting":
        case "connecting":
            return { kind: "opening" }
        case "connected":
            return { kind: "connected" }
        case "disconnected":
            return { kind: "dropped" }
        case "disabled":
            return { kind: "disabled" }
        case "needs":
            return { kind: "needs_sign_in" }
        case "failed":
            return { kind: "failed", error }
        default:
            return undefined
    }
}

/**
 * The servers' states in the text of pi's `/mcp`, the only place pi gives them to an extension: a line
 * `<server>: <state>…` each, with the lines of its error indented below it.
 */
function parseServerStates(status: string): Map<string, ReadState> {
    const states = new Map<string, ReadState>()
    for (const block of status.split(/\n(?! )/)) {
        const [head, ...rest] = block.split("\n")
        const match = /^([A-Za-z0-9_-]+): (\w+)/.exec(head)
        if (!match) continue
        const error = rest.map((line) => line.trim()).join("\n")
        const state = readState(match[2], error || "unknown error")
        if (state) states.set(match[1], state)
    }
    return states
}

export function createMcpRecovery(options: McpRecoveryOptions): McpRecovery {
    const delays = options.delaysMs ?? DELAYS_MS
    const promptInterval = options.promptIntervalMs ?? PROMPT_INTERVAL_MS
    let state: RecoveryState = { kind: "stopped" }
    let reported = ""
    /** When the last reconnect ended, for the prompts' interval. */
    let attemptedAt = 0

    const wait = (step: number) => {
        const timer = setTimeout(() => void check(step + 1, () => true), delays[Math.min(step, delays.length - 1)])
        // Recovery alone doesn't keep pi running.
        timer.unref()
        state = { kind: "waiting", step, timer }
    }

    const readStates = async () => {
        // Returns once the session's startup connections ended.
        const states = parseServerStates(await options.runCommand(""))
        return new Map([...states].filter(([server]) => options.servers().has(server)))
    }

    /** Reconnects the failed servers `tries` takes, and resolves to every server's state after it. */
    const reconnectFailed = async (tries: (place: McpServerPlace) => boolean, isCurrent: () => boolean) => {
        const before = await readStates()
        const failed = [...options.servers()].filter(
            ([server, place]) => before.get(server)?.kind === "failed" && tries(place),
        )
        if (!isCurrent() || failed.length === 0) return before
        await Promise.all(failed.map(([server]) => options.runCommand(`reconnect ${server}`)))
        attemptedAt = Date.now()
        const after = await readStates()
        if (isCurrent())
            for (const [server] of failed) if (after.get(server)?.kind === "connected") options.onRecovered(server)
        return after
    }

    const report = (states: Map<string, ReadState>, retry: (server: string) => McpServerRetry) => {
        const servers = [...states].map(([name, read]): McpServerReport => {
            const state = read.kind === "failed" ? { ...read, retry: retry(name) } : read
            return { name, state }
        })
        const text = JSON.stringify(servers)
        if (text === reported) return
        reported = text
        options.report(servers)
    }

    /** `next`: the schedule's step to wait for when a server is still not connected. */
    const check = async (next: number, tries: (place: McpServerPlace) => boolean) => {
        const checking: RecoveryState = { kind: "checking" }
        state = checking
        const isCurrent = () => state === checking
        // A command that throws reported nothing about the servers: check again later.
        const states = await reconnectFailed(tries, isCurrent).catch(() => undefined)
        if (!isCurrent()) return
        const kinds = new Set(states ? [...states.values()].map((read) => read.kind) : ["failed" as const])
        if (kinds.has("opening") || (kinds.has("failed") && next < delays.length)) {
            wait(next)
            if (states) report(states, () => "background")
            return
        }
        state = kinds.has("failed") ? { kind: "givenUp" } : { kind: "idle" }
        if (states) report(states, (server) => (options.servers().get(server) === "remote" ? "on_prompt" : "by_hand"))
    }

    return {
        start() {
            switch (state.kind) {
                case "waiting":
                    clearTimeout(state.timer)
                    wait(0)
                    return
                case "stopped":
                    reported = ""
                    wait(0)
                    return
                case "idle":
                case "givenUp":
                    wait(0)
                    return
                case "checking":
                    return
            }
        },
        checkNow() {
            switch (state.kind) {
                case "waiting":
                    clearTimeout(state.timer)
                    void check(state.step, () => true)
                    return
                case "idle":
                    void check(0, () => true)
                    return
                case "givenUp": {
                    // The states are read on every prompt: the user may have fixed a server by hand.
                    const due = Date.now() - attemptedAt >= promptInterval
                    void check(delays.length, (place) => due && place === "remote")
                    return
                }
                case "stopped":
                case "checking":
                    return
            }
        },
        stop() {
            if (state.kind === "waiting") clearTimeout(state.timer)
            state = { kind: "stopped" }
        },
    }
}
