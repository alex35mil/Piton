/** The lines an app wrote, kept until they're read, whatever kind of app it is. */

import type { Output } from "./app.js"

/** The lines kept, and the longest one. */
const KEPT = 5000
const LINE_LIMIT = 1000

export class AppLines {
    private lines: string[] = []
    private dropped = 0
    private read = 0

    add(line: string): void {
        const text = line.trimEnd()
        if (text === "") return
        this.lines.push(text.length > LINE_LIMIT ? `${text.slice(0, LINE_LIMIT)}…` : text)
        const over = this.lines.length - KEPT
        if (over > 0) {
            this.lines.splice(0, over)
            this.dropped += over
            this.read = Math.max(this.read - over, 0)
        }
    }

    take(which: "new" | "all"): Output {
        const lines = this.lines.slice(which === "new" ? this.read : 0)
        const dropped = which === "all" || this.read === 0 ? this.dropped : 0
        this.read = this.lines.length
        return { lines, dropped }
    }
}
