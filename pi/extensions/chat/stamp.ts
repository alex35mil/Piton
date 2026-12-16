// The stamp on a chat's user message: the date, the local time with its offset, and the gap since the last message, so
// the agent tells "just now" from "yesterday". It goes on the message (an `input` transform), never in the system
// prompt, so the cached prompt stays the same from turn to turn (docs/pi-findings.md, "Prompt sections"). pi keeps it
// in the message; the daemon takes it out wherever it shows or matches what the user typed (`cli/src/chat/stamp.rs`).
// Both read the format from the cases in `pi/tests/fixtures/chat-stamps.json`: change it in all three together.

/** What an `input` event carries that decides whether it's stamped. */
export interface StampInput {
    text: string
    source: "interactive" | "rpc" | "extension"
    streamingBehavior?: "steer" | "followUp"
}

export const STAMP = String.raw`\[\d{4}-\d{2}-\d{2} \d{2}:\d{2} [+-]\d{2}:\d{2}, [^\]\n]*\]`
const LEADING = new RegExp(`^${STAMP}\\n`)
const TRAILING = new RegExp(`\\n${STAMP}$`)

/**
 * Whether an input gets a stamp. The queue extension takes what pi would queue (a steer or a follow-up from anyone but
 * an extension) and hands it over later as an extension's message: that one is stamped then, when it's delivered, not
 * now. A message stamped already isn't stamped again.
 */
export function stamps(input: StampInput): boolean {
    if (LEADING.test(input.text) || TRAILING.test(input.text)) return false
    switch (input.source) {
        case "extension":
            return true
        case "interactive":
        case "rpc":
            return input.streamingBehavior === undefined
    }
}

/**
 * `text` with its stamp: sent at `now`, after a last message at `last` (none: the first message), both Unix ms. The
 * stamp leads the message, except on a slash command (`/skill:name`, a prompt template), which pi expands after the
 * `input` handlers by its leading `/`: there it's the last line, so it lands in the command's arguments.
 */
export function stamped(text: string, now: Date, last: number | undefined): string {
    const line = stamp(now, last)
    return text.startsWith("/") ? `${text}\n${line}` : `${line}\n${text}`
}

/** The stamp itself: `[2026-12-14 15:20 +03:00, 2 h since the last message]`. */
export function stamp(now: Date, last: number | undefined): string {
    const gap = last === undefined ? "first message" : `${gapText(now.getTime() - last)} since the last message`
    return `[${localTime(now)}, ${gap}]`
}

/** `YYYY-MM-DD HH:MM ±HH:MM`, in this process's time zone. */
export function localTime(at: Date): string {
    const pad = (n: number) => String(n).padStart(2, "0")
    const offset = -at.getTimezoneOffset()
    const sign = offset >= 0 ? "+" : "-"
    const zone = `${sign}${pad(Math.floor(Math.abs(offset) / 60))}:${pad(Math.abs(offset) % 60)}`
    return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())} ${zone}`
}

const MINUTE = 60_000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

/** A gap in words: "<1 min" under a minute, then minutes, hours (one decimal under 10 h), or days. */
export function gapText(ms: number): string {
    if (ms < MINUTE) return "<1 min"
    if (ms < HOUR) return `${Math.floor(ms / MINUTE)} min`
    if (ms < 10 * HOUR) return `${trim((ms / HOUR).toFixed(1))} h`
    if (ms < DAY) return `${Math.round(ms / HOUR)} h`
    const days = ms / DAY
    return days < 10 ? `${trim(days.toFixed(1))} d` : `${Math.round(days)} d`
}

function trim(fixed: string): string {
    return fixed.endsWith(".0") ? fixed.slice(0, -2) : fixed
}
