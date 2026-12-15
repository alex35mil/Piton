/**
 * Chat Extension
 *
 * A chat's side in pi (#727): active only in a chat's internal session, whose facts name the chat. It stamps each user
 * message with the date, time, and gap; brings a rotated session the previous one's last exchanges; loads the chat's
 * essential memory with `remember` and `forget`; gives rotating chats `history_search` and `history_read`; gives
 * project and parent chats `start_session` and `request_start_permission`; and cuts a long tool run at `turn_end`. Settings come from the daemon (`chat_state`, `[chats]`); in any other session nothing is
 * registered. See the README and "Chats" in docs/design.md.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import {
    channel,
    chatState,
    sessionFacts,
    type ChatScope,
    type ChatSettings,
    type SessionChannel,
} from "../__lib/agent.js"
import { contributeToPitonContext } from "../__lib/piton-context.js"
import { CARRY_OVER_TYPE, carryOver, conversationStarted, lastMessageAt, PreviousSession } from "./carry-over.js"
import { earlierWorkContribution, registerHistoryTools } from "./history.js"
import { MemoryCache, memoryContribution, registerMemoryTools } from "./memory.js"
import { cut } from "./safety-net.js"
import { stamped, stamps } from "./stamp.js"
import { registerStartTools } from "./starts.js"

export default async function chat(pi: ExtensionAPI): Promise<void> {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            break
    }
    let owner
    try {
        owner = (await sessionFacts(session)).owner
    } catch {
        // The facts are every extension's; the permissions extension reports a failed read.
        return
    }
    switch (owner.kind) {
        case "standalone":
            return
        case "chat":
            break
    }
    let settings: ChatSettings
    try {
        settings = (await chatState(session)).settings
    } catch (error) {
        const reason = error instanceof Error ? error.message : String(error)
        pi.on("session_start", (_event, ctx) => {
            if (ctx.hasUI) ctx.ui.notify(`The chat's stamps, memory, and history are off: ${reason}`, "warning")
        })
        return
    }
    registerChat(pi, session, owner.scope, settings)
}

/**
 * Registers what a chat with `settings` has: every chat stamps and keeps memory, a project's or parent's is pointed at
 * its tracker and forge for earlier work, and a rotating one does the rest.
 */
export function registerChat(
    pi: ExtensionAPI,
    session: SessionChannel,
    scope: ChatScope,
    settings: ChatSettings,
): void {
    const memory = new MemoryCache(session)
    contributeToPitonContext(pi, () => memoryContribution(memory.memory))
    const earlierWork = earlierWorkContribution(scope)
    contributeToPitonContext(pi, () => earlierWork)
    registerMemoryTools(pi, memory, settings.memory.write_mode)
    registerStartTools(pi, session, scope)
    pi.on("session_start", () => memory.refresh())

    const previous = (() => {
        switch (settings.kind) {
            case "rotating":
                return new PreviousSession(session)
            case "parent":
                return undefined
        }
    })()

    pi.on("input", async (event, ctx) => {
        if (!stamps(event)) return { action: "continue" }
        await memory.refresh()
        if (!settings.stamps) return { action: "continue" }
        const branch = ctx.sessionManager.getBranch()
        const last = lastMessageAt(branch) ?? (await previous?.conversation())?.last
        return { action: "transform", text: stamped(event.text, new Date(), last) }
    })

    switch (settings.kind) {
        case "parent":
            return
        case "rotating":
            break
    }
    const rotating = settings

    pi.on("before_agent_start", async (_event, ctx) => {
        if (!previous || conversationStarted(ctx.sessionManager.getBranch())) return
        const conversation = await previous.conversation()
        const carried = conversation && carryOver(conversation, rotating.carry_over, new Date())
        if (!carried) return
        // The text is the agent's; the details are what the apps show (the exchanges, folded under the divider).
        return {
            message: { customType: CARRY_OVER_TYPE, content: carried.text, display: true, details: carried.details },
        }
    })

    switch (rotating.history_search.state) {
        case "on":
            registerHistoryTools(pi, session)
            break
        case "off":
            break
    }

    pi.on("turn_end", (event, ctx) => {
        if (event.outcome !== "completed" || event.toolResults.length === 0) return
        const draft = cut({
            contextTokens: ctx.getContextUsage()?.tokens,
            budget: rotating.token_budget,
            context: ctx.sessionManager.buildContextEntries(),
            keep: event.messageEntryId,
            limits: rotating.carry_over,
            now: new Date(),
        })
        if (!draft) return
        return { entries: [...event.entries, draft] }
    })
}
