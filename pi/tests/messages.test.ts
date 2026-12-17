import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type {
    ChatScope,
    ChildEvent,
    MessageAddress,
    MessageOutcome,
    SessionChannel,
    SubscriptionsOutcome,
} from "../extensions/__lib/agent.ts"
import messages, {
    address,
    describeOutcome,
    MESSAGE_TOOLS,
    messagesNote,
    registerMessageTools,
} from "../extensions/messages/index.ts"
import {
    registerSubscriptionTools,
    SUBSCRIPTION_TOOLS,
    Subscriptions,
    subscriptionsLine,
} from "../extensions/messages/subscriptions.ts"

// The daemon's side: cli/src/daemon/messages.rs and cli/tests/e2e/chats.mjs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

function tools(answer: MessageOutcome) {
    const registered: ToolDefinition[] = []
    const calls: unknown[] = []
    registerMessageTools(
        { registerTool: (t: ToolDefinition) => void registered.push(t) } as unknown as ExtensionAPI,
        session,
        {
            send: async (_s, to: MessageAddress, text, expectsReply) => {
                calls.push({ send: { to, text, expectsReply } })
                return answer
            },
            reply: async (_s, question, text) => {
                calls.push({ reply: { question, text } })
                return answer
            },
        },
    )
    const run = (name: string, params: unknown) =>
        registered.find((t) => t.name === name)!.execute("call", params as never, undefined, undefined, {} as never)
    return { registered, calls, run }
}

const sent: MessageOutcome = { kind: "sent", id: 7, recipient: "Epic: Chats", held: false }

describe("messages extension", () => {
    it("registers nothing outside a Piton session", () => {
        const saved = { socket: process.env.PITON_AGENT_SOCKET, token: process.env.PITON_AGENT_TOKEN }
        delete process.env.PITON_AGENT_SOCKET
        delete process.env.PITON_AGENT_TOKEN
        try {
            const names: string[] = []
            messages({ registerTool: (t: ToolDefinition) => void names.push(t.name) } as unknown as ExtensionAPI)
            assert.deepEqual(names, [])
        } finally {
            if (saved.socket !== undefined) process.env.PITON_AGENT_SOCKET = saved.socket
            if (saved.token !== undefined) process.env.PITON_AGENT_TOKEN = saved.token
        }
    })

    it("registers one tool per operation", () => {
        assert.deepEqual(
            tools(sent).registered.map((t) => t.name),
            [...MESSAGE_TOOLS],
        )
    })

    it("sends to the parent, and to a child by item or session key", async () => {
        const t = tools(sent)
        await t.run("send_message", { to: "parent", text: "all done" })
        await t.run("send_message", { to: "child", child: "#12", text: "which file?", expects_reply: true })
        await t.run("send_message", { to: "child", child: " 42 ", text: "stop" })
        assert.deepEqual(t.calls, [
            { send: { to: { kind: "parent" }, text: "all done", expectsReply: false } },
            {
                send: {
                    to: { kind: "child", child: { kind: "item", item: "#12" } },
                    text: "which file?",
                    expectsReply: true,
                },
            },
            {
                send: {
                    to: { kind: "child", child: { kind: "session", session: 42 } },
                    text: "stop",
                    expectsReply: false,
                },
            },
        ])
    })

    it("refuses a child with no name, or a name with to=parent, without asking the daemon", async () => {
        assert.equal(typeof address("child", undefined), "string")
        assert.equal(typeof address("child", "  "), "string")
        assert.equal(typeof address("parent", "#12"), "string")
        const t = tools(sent)
        const result = await t.run("send_message", { to: "child", text: "x" })
        assert.deepEqual(t.calls, [])
        assert.match((result.content[0] as { text: string }).text, /^Not sent/)
    })

    it("answers a question by its id", async () => {
        const t = tools(sent)
        await t.run("reply_to_message", { id: 41, text: "auth.rs" })
        assert.deepEqual(t.calls, [{ reply: { question: 41, text: "auth.rs" } }])
    })

    it("tells the agent what came of it", () => {
        const say = (outcome: MessageOutcome) => (describeOutcome(outcome).content[0] as { text: string }).text
        assert.match(say(sent), /Epic: Chats/)
        assert.match(say({ ...sent, held: true }), /held/)
        assert.match(say({ kind: "refused", refusal: { kind: "no_parent" }, message: "no parent" }), /no_parent/)
    })
})

describe("child event subscriptions", () => {
    function chat(scope: ChatScope, answer: SubscriptionsOutcome) {
        const registered: ToolDefinition[] = []
        const calls: unknown[] = []
        const subscriptions = new Subscriptions(async () => [])
        registerSubscriptionTools(
            { registerTool: (t: ToolDefinition) => void registered.push(t) } as unknown as ExtensionAPI,
            session,
            scope,
            subscriptions,
            async (_s, change, events: ChildEvent[]) => {
                calls.push({ [change]: events })
                return answer
            },
        )
        const run = (name: string, params: unknown) =>
            registered.find((t) => t.name === name)!.execute("call", params as never, undefined, undefined, {} as never)
        return { registered, calls, run, subscriptions }
    }
    const review: SubscriptionsOutcome = { kind: "subscriptions", events: ["in_review"] }

    const parent = { kind: "parent", source: "/p", item: { id: "github:o/r#1", title: "E" } } as const

    it("gives an Epic's or parent Task's chat both tools, a project's and the app's none", () => {
        assert.deepEqual(
            chat(parent, review).registered.map((t) => t.name),
            [...SUBSCRIPTION_TOOLS],
        )
        assert.deepEqual(chat({ kind: "project", source: "/p" }, review).registered, [])
        assert.deepEqual(chat({ kind: "app" }, review).registered, [])
    })

    it("subscribes and unsubscribes, and keeps what the daemon answers for the note", async () => {
        const c = chat(parent, review)
        const result = await c.run("subscribe_to_child_events", { events: ["in_review"] })
        await c.run("unsubscribe_from_child_events", { events: ["in_progress"] })
        assert.deepEqual(c.calls, [{ subscribe: ["in_review"] }, { unsubscribe: ["in_progress"] }])
        assert.match((result.content[0] as { text: string }).text, /In Review/)
        assert.deepEqual(c.subscriptions.events, ["in_review"])
        const refused = chat(parent, {
            kind: "refused",
            refusal: { kind: "not_a_parent" },
            message: "no children",
        })
        const said = await refused.run("subscribe_to_child_events", { events: ["in_review"] })
        assert.match((said.content[0] as { text: string }).text, /not_a_parent/)
        assert.equal(refused.subscriptions.events, undefined, "a refusal changes nothing")
    })

    it("names a chat's subscriptions in its note once known", () => {
        assert.equal(subscriptionsLine(undefined), undefined)
        assert.match(subscriptionsLine(["in_review"])!, /In Review/)
        assert.doesNotMatch(subscriptionsLine([])!, /In Review,/)
        const note = (c: ReturnType<typeof messagesNote>) => (c.content as { text: string }).text
        assert.ok(note(messagesNote("X-line")).endsWith("X-line"))
        assert.ok(!note(messagesNote()).includes("X-line"))
    })
})
