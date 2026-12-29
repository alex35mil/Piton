/**
 * Skill Commands Extension
 *
 * `/skill:<name> <text>` and `/<name> <text>` reach the agent as the text and "Use the <name> skill.", with the message's
 * images (`__lib/skill-commands.ts`). See the README.
 */

import type { ExtensionAPI, InputEvent } from "@earendil-works/pi-coding-agent"

import { channel, type Channel } from "../__lib/agent.js"
import { skillRequest } from "../__lib/skill-commands.js"

export default function skillCommands(pi: ExtensionAPI): void {
    const session = channel().kind
    pi.on("input", (event) => {
        if (queued(event, session)) return { action: "continue" }
        const text = skillRequest(event.text, pi.getCommands())
        return text === undefined ? { action: "continue" } : { action: "transform", text }
    })
}

/**
 * Whether the queue extension takes this message for the daemon to hold: it stays as the user typed it, in the queue the
 * apps show and edit, and comes back here when it's handed over (from an extension).
 */
export function queued(event: Pick<InputEvent, "source" | "streamingBehavior">, session: Channel["kind"]): boolean {
    switch (session) {
        case "noSession":
            return false
        case "session":
            return event.streamingBehavior !== undefined && event.source !== "extension"
    }
}
