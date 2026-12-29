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
        quoted += `${text.slice(end, paste.start)} "\n${text.slice(paste.start, paste.end).replaceAll('"', '\\"')}\n"`
        end = paste.end
    }
    const rest = text.slice(end)
    return quoted + (/^\S/.test(rest) ? ` ${rest}` : rest)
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
