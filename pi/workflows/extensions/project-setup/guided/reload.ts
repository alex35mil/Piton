/**
 * The reload a new server needs: only a command can reload a session, and only between runs, so the tool asks for it here
 * and it happens once the run has settled. The session that comes back goes on with setup by itself, once, by the mark in
 * the kept answers.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import { setupRoot } from "../root.js"
import { takeReload } from "./progress.js"

/** Sent by setup itself, never typed. */
export const RELOAD_COMMAND = "piton-setup-reload"

/** Registers it; `next` is the message that goes on with setup. The result asks for the reload once this run ends. */
export function setupReload(
    pi: Pick<ExtensionAPI, "on" | "registerCommand" | "sendUserMessage">,
    next: string,
): () => void {
    let wanted = false
    pi.registerCommand(RELOAD_COMMAND, {
        description: "Piton: reload the session for a server project setup registered (setup sends it)",
        handler: async (_args, ctx) => ctx.reload(),
    })
    pi.on("agent_settled", () => {
        if (!wanted) return
        wanted = false
        pi.sendUserMessage(`/${RELOAD_COMMAND}`, { expandPromptTemplates: true })
    })
    pi.on("session_start", (event, ctx) => {
        if (event.reason === "reload" && reloaded(ctx.cwd)) pi.sendUserMessage(next)
    })
    return () => {
        wanted = true
    }
}

function reloaded(cwd: string): boolean {
    try {
        return takeReload(setupRoot(cwd))
    } catch {
        // Not a source checkout: setup never runs here.
        return false
    }
}
