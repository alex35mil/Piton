import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { MessageAddress, MessageOutcome, SessionChannel } from "../extensions/__lib/agent.ts"
import messages, {
    address,
    describeOutcome,
    MESSAGE_TOOLS,
    registerMessageTools,
} from "../extensions/messages/index.ts"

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
