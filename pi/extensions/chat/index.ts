/**
 * Chat Extension
 *
 * A chat's side in pi (#727): active in a chat's internal session and in a thread (the user's session at the project's
 * source), whose facts name them. It stamps each chat's user message with the date, time, and gap; tells the agent its
 * role (the Assistant, the project's agent, a thread of it, or a parent's manager); brings a rotated session the
 * previous one's last exchanges; loads the essential memory (a thread shares its project chat's) with `remember` and
 * `forget`; gives rotating chats `history_search` and `history_read`; and cuts a long tool run at `turn_end`. Starting
 * sessions is the starts extension's, in every session but the Assistant. Settings come from the daemon
 * (`chat_state`, `[chats]`); in a session in a worker nothing is registered. See the README and "Chats" and "Threads" in
 * docs/design.md.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import {
    channel,
    chatAgentOf,
    chatState,
    sessionFacts,
    type ChatAgent,
    type ChatSettings,
    type SessionChannel,
} from "../__lib/agent.js"
import { contributeToPitonContext } from "../__lib/piton-context.js"
import { skillRequest } from "../__lib/skill-commands.js"
import { CARRY_OVER_TYPE, carryOver, conversationStarted, lastMessageAt, PreviousSession } from "./carry-over.js"
import { registerHistoryTools } from "./history.js"
import { MemoryCache, memoryContribution, registerMemoryTools } from "./memory.js"
import { RoleInstructionsCache, roleContribution, roleInstructionsContribution } from "./role.js"
import { cut } from "./safety-net.js"
import { stamped, stamps } from "./stamp.js"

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
    const agent = chatAgentOf(owner)
    if (!agent) return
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
    registerChat(pi, session, agent, settings)
}

/**
 * Registers what `agent` with `settings` has: every chat stamps, every agent keeps memory and is told its role, and a
 * rotating chat does the rest. A thread is a session: no stamps, no rotation.
 */
export function registerChat(
    pi: ExtensionAPI,
    session: SessionChannel,
    agent: ChatAgent,
    settings: ChatSettings,
): void {
    const memory = new MemoryCache(session)
    contributeToPitonContext(pi, () => memoryContribution(memory.memory))
    // The user's own instructions, as the memory: read without blocking at session start and before each prompt (an
    // edit applies to the next one), then rendered from what was read. A synchronous read while the prompt is built
    // would hold pi's process while `piton` asks the daemon.
    const own = new RoleInstructionsCache(agent)
    contributeToPitonContext(pi, () => roleContribution(agent, () => own.files))
    contributeToPitonContext(pi, () => roleInstructionsContribution(agent, () => own.files))
    registerMemoryTools(pi, memory, settings.memory.write_mode)
    pi.on("session_start", async (_event, ctx) => {
        await Promise.all([memory.refresh(), own.refresh(ctx.cwd)])
    })

    const previous = (() => {
        switch (settings.kind) {
            case "rotating":
                return new PreviousSession(session)
            case "parent":
            case "thread":
                return undefined
        }
    })()
    const stamping = (() => {
        switch (settings.kind) {
            case "rotating":
            case "parent":
                return settings.timestamps
            case "thread":
                return false
        }
    })()

    pi.on("input", async (event, ctx) => {
        if (!stamps(event)) return { action: "continue" }
        await Promise.all([memory.refresh(), own.refresh(ctx.cwd)])
        if (!stamping) return { action: "continue" }
        const branch = ctx.sessionManager.getBranch()
        const last = lastMessageAt(branch) ?? (await previous?.conversation())?.last
        // A skill's command first becomes the text the agent gets, whichever of the two extensions pi runs first.
        const text = skillRequest(event.text, pi.getCommands()) ?? event.text
        return { action: "transform", text: stamped(text, new Date(), last) }
    })

    switch (settings.kind) {
        case "parent":
        case "thread":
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

    // The long-run safety net, for a budget in tokens only: with the model's window as its budget, pi compacts.
    const budget = rotating.context_budget
    switch (budget.kind) {
        case "tokens":
            break
        case "window":
            return
    }
    pi.on("turn_end", (event, ctx) => {
        if (event.outcome !== "completed" || event.toolResults.length === 0) return
        const draft = cut({
            contextTokens: ctx.getContextUsage()?.tokens,
            budget: budget.tokens,
            context: ctx.sessionManager.buildContextEntries(),
            keep: event.messageEntryId,
            limits: rotating.carry_over,
            now: new Date(),
        })
        if (!draft) return
        return { entries: [...event.entries, draft] }
    })
}
