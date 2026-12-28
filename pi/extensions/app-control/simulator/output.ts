/** What a Simulator's app prints and logs, a line at a time. */

import * as cp from "node:child_process"
import * as readline from "node:readline"

import type { Output } from "../app.js"

/** The lines kept, and the longest one. */
const KEPT = 5000
const LINE_LIMIT = 1000

/** What the tools print about themselves, and the system's own noise in every app. */
const NOISE = [
    /^getpwuid_r did not find a match/,
    /^Filtering the log data using/,
    /^Timestamp\s+Ty\s+Process/,
    /^objc\[\d+\]: Class \S+ is implemented in both /,
]

export class AppOutput {
    private lines: string[] = []
    private dropped = 0
    private read = 0
    private readonly children: cp.ChildProcess[] = []

    /**
     * What `log` is asked for: the app's own lines, and of Apple's in it only what's about the app. Its frameworks log errors
     * by the hundred in an app that's fine.
     */
    static logged(executable: string): string {
        const from = (...images: string[]) =>
            `(${images.map((image) => `senderImagePath ENDSWITH "/${image}"`).join(" OR ")})`
        const any = [
            "messageType == fault",
            // What Xcode shows as runtime issues, and constraints that can't be met.
            'subsystem == "com.apple.runtime-issues"',
            'category == "LayoutConstraints"',
            // Why UIKit or Swift ended the app.
            `(messageType == error AND NOT subsystem BEGINSWITH "com.apple." AND ${from("UIKitCore", "libswiftCore.dylib")})`,
            // The app's own: its loggers', and what its code logs without one. What NSLog writes is printed too.
            'senderImagePath CONTAINS ".app/"',
        ]
        return `process == ${JSON.stringify(executable)} AND eventType == logEvent AND (${any.join(" OR ")})`
    }

    add(line: string): void {
        const text = line.trimEnd()
        if (text === "" || NOISE.some((noise) => noise.test(text))) return
        this.lines.push(text.length > LINE_LIMIT ? `${text.slice(0, LINE_LIMIT)}…` : text)
        const over = this.lines.length - KEPT
        if (over > 0) {
            this.lines.splice(0, over)
            this.dropped += over
            this.read = Math.max(this.read - over, 0)
        }
    }

    /** Runs `command` and takes the lines it prints, but those `kept` says no to. */
    follow(
        [command, args]: [string, string[]],
        env: NodeJS.ProcessEnv,
        kept = (_line: string) => true,
    ): cp.ChildProcess {
        const child = cp.spawn(command, args, { stdio: ["ignore", "pipe", "pipe"], env })
        for (const stream of [child.stdout, child.stderr])
            readline.createInterface({ input: stream }).on("line", (line) => {
                if (kept(line)) this.add(line)
            })
        child.on("error", (error) => this.add(`piton: can't follow the app's output: ${error.message}`))
        this.children.push(child)
        return child
    }

    take(which: "new" | "all"): Output {
        const lines = this.lines.slice(which === "new" ? this.read : 0)
        const dropped = which === "all" || this.read === 0 ? this.dropped : 0
        this.read = this.lines.length
        return { lines, dropped }
    }

    end(): void {
        for (const child of this.children) child.kill()
    }
}
