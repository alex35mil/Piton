// A chat's subscriptions to its children's events (`cli/src/agent/messages.rs`): beyond Done, Canceled, and failures,
// which always reach it, a chat hears In Progress or In Review only once its agent subscribes. A parent driving its
// Tasks subscribes to In Review, so a Task that stopped working wakes it (`pi/workflows/references/driving.md`). Only an Epic's or a parent
// Task's chat hears its children's events; a project's chat and a thread are no one's parent.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import {
    CHILD_EVENTS,
    changeChildSubscriptions,
    type ChatAgent,
    type ChildEvent,
    type SessionChannel,
    type SubscriptionsOutcome,
} from "../__lib/agent.js"

export const SUBSCRIPTION_TOOLS = ["subscribe_to_child_events", "unsubscribe_from_child_events"] as const

/** The chat's subscriptions as last known: read at session start, then from each tool's answer. */
export class Subscriptions {
    events: ChildEvent[] | undefined

    constructor(private readonly read: () => Promise<ChildEvent[]>) {}

    async refresh(): Promise<void> {
        try {
            this.events = await this.read()
        } catch {
            // The note leaves them out until a read succeeds.
        }
    }
}

/** What the agent reads about its subscriptions in the messages note; nothing until they're known. */
export function subscriptionsLine(events: ChildEvent[] | undefined): string | undefined {
    if (!events) return undefined
    const heard = ["Done", "Canceled", "failures", ...events.map(eventName)].join(", ")
    return `This chat hears its children's ${heard}. A parent driving its Tasks subscribes to In Review with subscribe_to_child_events.`
}

function eventName(event: ChildEvent): string {
    switch (event) {
        case "in_progress":
            return "In Progress"
        case "in_review":
            return "In Review"
    }
}

type Text = { content: Array<{ type: "text"; text: string }>; details: unknown }

/** The tool's result: what the agent reads, with the typed outcome in `details`. */
export function describeSubscriptions(outcome: SubscriptionsOutcome): Text {
    switch (outcome.kind) {
        case "subscriptions": {
            const extra = outcome.events.map(eventName)
            const text = `This chat now hears its children's Done, Canceled, and failures${extra.length > 0 ? `, and ${extra.join(" and ")}` : ""}.`
            return { content: [{ type: "text", text }], details: outcome }
        }
        case "refused":
            return {
                content: [{ type: "text", text: `Not changed (${outcome.refusal.kind}): ${outcome.message}` }],
                details: outcome,
            }
    }
}

/** Registers both tools in an Epic's or a parent Task's chat. */
export function registerSubscriptionTools(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    agent: ChatAgent,
    subscriptions: Subscriptions,
    change: typeof changeChildSubscriptions = changeChildSubscriptions,
): void {
    switch (agent.kind) {
        case "app":
        case "project":
        case "thread":
            return
        case "parent":
            break
    }
    const events = Type.Array(Type.Enum([...CHILD_EVENTS], { type: "string" }), {
        minItems: 1,
        description: "in_progress: a child started; in_review: a child's work is up for review (its slot is free)",
    })
    const run = async (kind: "subscribe" | "unsubscribe", params: unknown, signal: AbortSignal | undefined) => {
        const outcome = await change(session, kind, (params as { events: ChildEvent[] }).events, signal)
        if (outcome.kind === "subscriptions") subscriptions.events = outcome.events
        return describeSubscriptions(outcome)
    }
    pi.registerTool({
        name: "subscribe_to_child_events",
        label: "subscribe to child events",
        description:
            "Hear these events of this chat's children too, from now on, each as a notice that wakes the chat. Done, Canceled, and failures always reach it. Subscribe only to what you act on, such as In Review while you drive a parent's Tasks.",
        parameters: Type.Object({ events }),
        execute: (_id, params, signal) => run("subscribe", params, signal),
    })
    pi.registerTool({
        name: "unsubscribe_from_child_events",
        label: "unsubscribe from child events",
        description:
            "Stop hearing these events of this chat's children, such as In Review once you no longer drive a parent's Tasks. Done, Canceled, and failures always reach the chat.",
        parameters: Type.Object({ events }),
        execute: (_id, params, signal) => run("unsubscribe", params, signal),
    })
}
