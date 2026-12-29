/**
 * Template Pastes Extension
 *
 * A pasted block in a message for a prompt template reaches the agent whole: it's quoted, so pi takes it as one argument
 * instead of splitting it into words. See the README.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

export default function templatePastes(pi: ExtensionAPI): void {
    pi.on("input", (event) => {
        const templates = pi
            .getCommands()
            .filter((command) => command.source === "prompt")
            .map((command) => command.name)
        const text = quotedPastes(event.text, templates)
        return text === undefined ? { action: "continue" } : { action: "transform", text }
    })
}

/** `text` with its pasted blocks quoted, when it's for one of `templates`; undefined when there's nothing to quote. */
export function quotedPastes(text: string, templates: readonly string[]): string | undefined {
    const name = /^\/(\S+)\s/.exec(text)?.[1]
    if (name === undefined || !templates.includes(name)) return undefined
    const pastes = pastedBlocks(text)
    if (pastes.length === 0) return undefined
    let quoted = ""
    let end = 0
    for (const paste of pastes) {
        // pi puts one space between arguments: the block's own line breaks go inside the quotes.
        quoted += `${withoutOpenQuotes(text.slice(end, paste.start))} "\n${text.slice(paste.start, paste.end).replaceAll('"', '\\"')}\n"`
        end = paste.end
    }
    const rest = text.slice(end)
    return quoted + (/^\S/.test(rest) ? ` ${rest}` : rest)
}

/**
 * Typed `text` with no quote left open at its end, which pi would close inside the paste after it: `'em`. pi opens one only at
 * a word's start. The word goes in the other quotes, which pi takes off again.
 */
function withoutOpenQuotes(text: string): string {
    let result = ""
    let at = 0
    while (at < text.length) {
        // The spaces before a word, and where the word ends: past its quotes, spaces and all.
        const start = at + /^\s*/.exec(text.slice(at))![0].length
        const quote = /["']/.test(text.charAt(start)) ? text.charAt(start) : undefined
        const closed = quote === undefined ? start : closing(text, start)
        const word = /^\S*/.exec(text.slice(closed ?? start))![0]
        const end = (closed ?? start) + word.length
        result += text.slice(at, start)
        result += quote !== undefined && closed === undefined ? requoted(word, quote) : text.slice(start, end)
        at = end
    }
    return result
}

/** Where the quote at `start` closes, as pi reads it: a backslash before that quote keeps it as text. */
function closing(text: string, start: number): number | undefined {
    const quote = text.charAt(start)
    for (let at = start + 1; at < text.length; at++) {
        if (text[at] === "\\" && text[at + 1] === quote) at++
        else if (text[at] === quote) return at
    }
    return undefined
}

/** `word`, which starts with `quote`, in the other quotes. */
function requoted(word: string, quote: string): string {
    const other = quote === '"' ? "'" : '"'
    // Before the closing quote a backslash would keep it as text: those at the end stay outside.
    const inside = word.replace(/\\+$/, "")
    return other + inside.replaceAll(other, `\\${other}`) + other + word.slice(inside.length)
}

/**
 * The blocks the daemon wrote for pasted texts, in order. Their form is `cli/src/session/message_text.rs`'s; both sides check
 * the cases in `pi/tests/fixtures/pasted-blocks.json`.
 */
export function pastedBlocks(text: string): { start: number; end: number }[] {
    const opening = /(?<=^|[\n ])(`{3,})(?:[a-z]+ )?pasted\n/g
    const found: { start: number; end: number }[] = []
    for (let match = opening.exec(text); match; match = opening.exec(text)) {
        const closing = new RegExp(`\\n${match[1]}(?=[^\\S\\n]*(?:\\n|$))`, "g")
        closing.lastIndex = opening.lastIndex
        if (!closing.exec(text)) continue
        found.push({ start: match.index, end: closing.lastIndex })
        opening.lastIndex = closing.lastIndex
    }
    return found
}
