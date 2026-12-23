import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import type { QueueHandover, SessionChannel } from "../extensions/__lib/agent.ts"
import queue, { endedBy, Handoff, MESSAGES_COMMAND } from "../extensions/queue/index.ts"

// The daemon's side, against real pi: cli/tests/e2e/view.mjs ("the queue") and attach.mjs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

type Sent = { content: unknown; options: unknown }

function harness(answers: { next?: QueueHandover; addFails?: boolean } = {}) {
    const calls: string[] = []
    const sent: Sent[] = []
    const custom: Sent[] = []
    let releaseAdd: () => void = () => {}
    const added = new Promise<void>((resolve) => (releaseAdd = resolve))
    const handoff = new Handoff(
        {
            sendUserMessage: (content, options) => void sent.push({ content, options }),
            sendMessage: (message, options) => void custom.push({ content: message, options }),
        },
        session,
        {
            add: async (_session, lane, text) => {
                calls.push(`add ${lane} ${text}`)
                await added
                if (answers.addFails) throw new Error("daemon gone")
            },
            next: async (_session, boundary, ended) => {
                calls.push(`next ${boundary} ${ended}`)
                return answers.next
            },
        },
    )
    return { handoff, calls, sent, custom, releaseAdd }
}

const working = { isIdle: () => false, signal: new AbortController().signal }
const idle = { isIdle: () => true, signal: undefined }

describe("queue extension", () => {
    it("registers nothing outside a Piton session", () => {
        const saved = { socket: process.env.PITON_AGENT_SOCKET, token: process.env.PITON_AGENT_TOKEN }
        delete process.env.PITON_AGENT_SOCKET
        delete process.env.PITON_AGENT_TOKEN
        try {
            const events: string[] = []
            queue({ on: (event: string) => void events.push(event) } as unknown as ExtensionAPI)
            assert.deepEqual(events, [])
        } finally {
            if (saved.socket !== undefined) process.env.PITON_AGENT_SOCKET = saved.socket
            if (saved.token !== undefined) process.env.PITON_AGENT_TOKEN = saved.token
        }
    })

    it("asks for a boundary's message only after the adds before it reached the daemon", async () => {
        const h = harness()
        h.handoff.add("steer", "s", [], working)
        const boundary = h.handoff.boundary("turn_end", "normally", working)
        await new Promise((resolve) => setTimeout(resolve, 10))
        assert.deepEqual(h.calls, ["add steer s"], "the boundary waits")
        h.releaseAdd()
        await boundary
        assert.deepEqual(h.calls, ["add steer s", "next turn_end normally"])
    })

    it("hands pi the daemon's message at the boundary, expanded as pi would, with its images", async () => {
        const image = { type: "image" as const, data: "AA", mimeType: "image/png" }
        const h = harness({ next: { kind: "user", deliver_as: "steer", text: "a\n\nb", images: [image] } })
        h.releaseAdd()
        await h.handoff.boundary("turn_end", "normally", working)
        assert.deepEqual(h.sent, [
            {
                content: [{ type: "text", text: "a\n\nb" }, image],
                options: { deliverAs: "steer", expandPromptTemplates: true },
            },
        ])
    })

    it("reports a turn as aborted when the user stopped the run during its tool", async () => {
        const h = harness()
        const run = new AbortController()
        h.handoff.add("steer", "s", [], working)
        // The turn's own message says `toolUse`; the stop may come while the boundary waits for an add.
        const boundary = h.handoff.boundary("turn_end", "normally", { isIdle: () => false, signal: run.signal })
        run.abort()
        h.releaseAdd()
        await boundary
        assert.deepEqual(h.calls, ["add steer s", "next turn_end aborted"])
    })

    it("starts a run with it once pi settled", async () => {
        const h = harness({ next: { kind: "user", deliver_as: "followUp", text: "later", images: [] } })
        h.releaseAdd()
        await h.handoff.boundary("settled", "normally", idle)
        assert.deepEqual(h.sent, [{ content: "later", options: { deliverAs: undefined, expandPromptTemplates: true } }])
    })

    it("asks at once for a message added after the run settled", async () => {
        const h = harness({ next: { kind: "user", deliver_as: "followUp", text: "f", images: [] } })
        h.handoff.add("follow_up", "f", [], idle)
        h.releaseAdd()
        await h.handoff.boundary("turn_end", "normally", working)
        assert.ok(h.calls.includes("next settled normally"), h.calls.join(", "))
    })

    it("gives pi the message back when the daemon can't take it", async () => {
        const h = harness({ addFails: true })
        h.handoff.add("follow_up", "f", [], working)
        h.releaseAdd()
        await h.handoff.boundary("agent_end", "normally", working)
        assert.deepEqual(h.sent[0], { content: "f", options: { deliverAs: "followUp", expandPromptTemplates: true } })
    })

    it("hands other agents' messages as Piton's custom message, never a user message", async () => {
        const details = {
            messages: [{ id: 4, kind: "question" as const, from: { name: "#12", session: 9 }, text: "/skill:x" }],
        }
        for (const [boundary, deliverAs] of [
            ["turn_end", "steer"],
            ["agent_end", "followUp"],
        ] as const) {
            const h = harness({
                next: {
                    kind: "messages",
                    deliver_as: deliverAs,
                    custom_type: "piton-message",
                    text: "framed",
                    details,
                },
            })
            h.releaseAdd()
            await h.handoff.boundary(boundary, "normally", working)
            assert.deepEqual(h.sent, [], "no user message")
            assert.deepEqual(h.custom, [
                {
                    content: { customType: "piton-message", content: "framed", display: true, details },
                    options: { deliverAs, triggerTurn: true },
                },
            ])
        }
    })

    it("registers the command that has an idle pi take its messages", async () => {
        const saved = { socket: process.env.PITON_AGENT_SOCKET, token: process.env.PITON_AGENT_TOKEN }
        process.env.PITON_AGENT_SOCKET = "/nowhere"
        process.env.PITON_AGENT_TOKEN = "t"
        try {
            const commands = new Map<string, { handler: (args: string, ctx: unknown) => Promise<void> }>()
            queue({
                on() {},
                registerCommand: (name: string, options: { handler: (args: string, ctx: unknown) => Promise<void> }) =>
                    void commands.set(name, options),
            } as unknown as ExtensionAPI)
            assert.ok(commands.has(MESSAGES_COMMAND))
            // While pi works it does nothing: the messages go at its boundaries. (It would reach the daemon otherwise.)
            await commands.get(MESSAGES_COMMAND)?.handler("", working)
        } finally {
            if (saved.socket !== undefined) process.env.PITON_AGENT_SOCKET = saved.socket
            else delete process.env.PITON_AGENT_SOCKET
            if (saved.token !== undefined) process.env.PITON_AGENT_TOKEN = saved.token
            else delete process.env.PITON_AGENT_TOKEN
        }
    })

    it("reads how a turn ended from its last message", () => {
        assert.equal(endedBy({ role: "assistant", stopReason: "stop" }), "normally")
        assert.equal(endedBy({ role: "assistant", stopReason: "toolUse" }), "normally")
        assert.equal(endedBy({ role: "assistant", stopReason: "aborted" }), "aborted")
        assert.equal(endedBy({ role: "assistant", stopReason: "error" }), "error")
        assert.equal(endedBy({ role: "assistant", stopReason: "length" }), "length")
        assert.equal(endedBy(undefined), "normally")
    })
})
