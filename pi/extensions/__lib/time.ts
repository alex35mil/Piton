// Times as an agent reads and writes them: local to this process's time zone, with the offset.

/** `YYYY-MM-DD HH:MM ±HH:MM`. */
export function localTime(at: Date): string {
    return `${date(at)} ${pad(at.getHours())}:${pad(at.getMinutes())} ${offset(at)}`
}

/** `YYYY-MM-DDTHH:MM:SS.mmm±HH:MM`: a message's time in full, which `parseTime` reads back to the same moment. */
export function exactTime(at: Date): string {
    const seconds = `${pad(at.getSeconds())}.${String(at.getMilliseconds()).padStart(3, "0")}`
    return `${date(at)}T${pad(at.getHours())}:${pad(at.getMinutes())}:${seconds}${offset(at)}`
}

/** A date or time in Unix ms: undefined when absent, null when unreadable. A bare date is local midnight. */
export function parseTime(value: string | undefined): number | undefined | null {
    if (value === undefined || value.trim() === "") return undefined
    const text = value.trim()
    const parsed = /^\d{4}-\d{2}-\d{2}$/.test(text) ? Date.parse(`${text}T00:00`) : Date.parse(text)
    return Number.isNaN(parsed) ? null : parsed
}

function date(at: Date): string {
    return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())}`
}

function offset(at: Date): string {
    const minutes = -at.getTimezoneOffset()
    return `${minutes >= 0 ? "+" : "-"}${pad(Math.floor(Math.abs(minutes) / 60))}:${pad(Math.abs(minutes) % 60)}`
}

function pad(n: number): string {
    return String(n).padStart(2, "0")
}
