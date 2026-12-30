/**
 * The native helpers (`native/`): built with the Mac's own Xcode when a session first needs them, so they always match it,
 * and talked to a line at a time. What they do is said in their sources.
 */

import * as cp from "node:child_process"
import * as path from "node:path"
import * as readline from "node:readline"
import { promisify } from "node:util"

const execFile = promisify(cp.execFile)
const SOURCES = path.join(import.meta.dirname, "native")

export interface RunOptions {
    signal?: AbortSignal
    env?: NodeJS.ProcessEnv
    input?: string
}

/** Runs a command for its output; throws what it printed when it fails. */
export async function run(command: string, args: string[], options: RunOptions = {}): Promise<string> {
    const running = execFile(command, args, {
        encoding: "utf-8",
        maxBuffer: 64 * 1024 * 1024,
        signal: options.signal,
        env: options.env,
    })
    if (options.input !== undefined) running.child.stdin?.end(options.input)
    try {
        return (await running).stdout
    } catch (error) {
        options.signal?.throwIfAborted()
        const failure = error as { stderr?: string; stdout?: string; message: string }
        throw new Error((failure.stderr?.trim() || failure.stdout?.trim() || failure.message).slice(0, 2000))
    }
}

/** The files the helpers are built into, in one folder. */
export interface Helpers {
    host: string
    guest: string
    contain: string
}

export async function buildHelpers(folder: string, signal?: AbortSignal): Promise<Helpers> {
    const built: Helpers = {
        host: path.join(folder, "host"),
        guest: path.join(folder, "guest"),
        contain: path.join(folder, "contain.dylib"),
    }
    const common = ["-fobjc-arc", "-O1", "-framework", "Foundation"]
    const inside = ["--sdk", "iphonesimulator", "clang", "-mios-simulator-version-min=16.0", ...common]
    // An app may be built for either kind of Mac; the library is loaded into it.
    const both = ["-arch", "arm64", "-arch", "x86_64"]
    const build = (name: string, args: string[]) =>
        run("/usr/bin/xcrun", args, { signal }).catch((error: Error) => {
            signal?.throwIfAborted()
            throw new Error(`Piton's ${name} for the Simulator doesn't build with this Xcode: ${error.message}`)
        })
    await Promise.all([
        build("helper", [
            ...["--sdk", "macosx", "clang", ...common, "-framework", "AppKit", "-framework", "ImageIO"],
            ...["-o", built.host, path.join(SOURCES, "host.m")],
        ]),
        build("keyboard", [...inside, "-o", built.guest, path.join(SOURCES, "guest.m")]),
        build("containment", [...inside, ...both, "-dynamiclib", "-o", built.contain, path.join(SOURCES, "contain.m")]),
    ])
    return built
}

/** A helper that's asked and answers a line at a time. */
export class LineProcess {
    private readonly child: cp.ChildProcessWithoutNullStreams
    private readonly lines: string[] = []
    private readonly waiting: { resolve: (line: string) => void; reject: (error: Error) => void }[] = []
    private over: Error | undefined
    /** Settles once it has ended, however it did. */
    readonly ended: Promise<void>

    constructor(name: string, command: string, args: string[]) {
        this.child = cp.spawn(command, args, { stdio: "pipe" })
        let errors = ""
        this.child.stderr.on("data", (data) => (errors = (errors + String(data)).slice(-2000)))
        // A write to one that has just ended: its end says so.
        this.child.stdin.on("error", () => {})
        readline.createInterface({ input: this.child.stdout }).on("line", (line) => {
            const next = this.waiting.shift()
            if (next) next.resolve(line)
            else this.lines.push(line)
        })
        this.ended = new Promise((resolve) => {
            const end = (why: string) => {
                this.over ??= new Error(`${name} ended${why ? `: ${why}` : ""}`)
                for (const { reject } of this.waiting.splice(0)) reject(this.over)
                resolve()
            }
            this.child.on("error", (error) => end(error.message))
            this.child.on("close", () => end(errors.trim()))
        })
    }

    /** Its next line. */
    next(): Promise<string> {
        const line = this.lines.shift()
        if (line !== undefined) return Promise.resolve(line)
        if (this.over) return Promise.reject(this.over)
        return new Promise((resolve, reject) => this.waiting.push({ resolve, reject }))
    }

    /** Sends a line. Its answer is the next line, so one asks at a time. */
    ask(line: string): Promise<string> {
        this.child.stdin.write(`${line}\n`)
        return this.next()
    }

    /** Ends its input: each helper ends itself then. */
    end(): void {
        this.child.stdin.end()
    }
}

/** An element as `host.m` lists it. */
export interface HostElement {
    role: string
    label?: string
    value?: string
    identifier?: string
    frame: [number, number, number, number]
    pid: number
    enabled: boolean
    selected: boolean
    focused: boolean
}

/** `host.m`'s requests, each with its answer. */
interface HostRequests {
    compile: { ask: { source: string; parameters: Record<string, string>; to: string }; answer: object }
    /** Why each private part doesn't work with this Xcode; null when it does. */
    attach: { ask: { udid: string }; answer: { elements: string | null; touch: string | null } }
    /** `front`: null while no app is in front. */
    elements: {
        ask: object
        answer: { front: { screen: { width: number; height: number }; elements: HostElement[] } | null }
    }
    /** `path`: x and y from 0 to 1, and the milliseconds to stay there. */
    touch: { ask: { path: [number, number, number][] }; answer: object }
    scale: { ask: { from: string; to: string; width: number }; answer: object }
    difference: { ask: { a: string; b: string; top: number }; answer: { perMille: number } }
}

/** The running `host.m`, which owns the session's folder for as long as it runs. */
export class Host {
    private last: Promise<unknown> = Promise.resolve()

    private constructor(private readonly lines: LineProcess) {}

    static async start(
        binary: string,
        folder: string,
        developer: string,
    ): Promise<{ host: Host; service: "open" | "closed" }> {
        const lines = new LineProcess("Piton's helper for the Simulator", binary, [folder, developer])
        const { service } = JSON.parse(await lines.next()) as { service: "open" | "closed" }
        return { host: new Host(lines), service }
    }

    ask<Op extends keyof HostRequests>(op: Op, ask: HostRequests[Op]["ask"]): Promise<HostRequests[Op]["answer"]> {
        const turn = this.last.then(async () => {
            const answer = JSON.parse(await this.lines.ask(JSON.stringify({ op, ...ask }))) as
                | { ok: HostRequests[Op]["answer"] }
                | { error: string }
            if ("error" in answer) throw new Error(answer.error)
            return answer.ok
        })
        this.last = turn.catch(() => undefined)
        return turn
    }

    get ended(): Promise<void> {
        return this.lines.ended
    }

    /** Has it delete the Simulator and the folder, and end. */
    end(): Promise<void> {
        this.lines.end()
        return this.lines.ended
    }
}
