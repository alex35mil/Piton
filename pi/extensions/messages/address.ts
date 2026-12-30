// An agent's address as the tools write and read it: `list_agents` prints it, `send_message`, `read_conversation`, and
// `search_conversation` take it.

import type { AgentAddress } from "../__lib/agent.js"

/** An agent's address as the tools write it: `project`, `chat:<id>`, `session:<key>`. */
export function agentText(address: AgentAddress): string {
    switch (address.kind) {
        case "project":
            return "project"
        case "chat":
            return `chat:${address.chat}`
        case "session":
            return `session:${address.session}`
    }
}

/** The address `text` writes; none for anything else. */
export function parseAgent(text: string): AgentAddress | undefined {
    const trimmed = text.trim()
    if (trimmed === "project") return { kind: "project" }
    const match = /^(chat|session):(\d+)$/.exec(trimmed)
    if (!match) return undefined
    const id = Number(match[2])
    return match[1] === "chat" ? { kind: "chat", chat: id } : { kind: "session", session: id }
}
