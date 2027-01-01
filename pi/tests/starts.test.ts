import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import { type ExtensionAPI, type ToolDefinition } from "@earendil-works/pi-coding-agent"

import { type FactOwner } from "../extensions/__lib/agent.ts"
import starts, { registerStartTools, START_TOOLS, type StartApi } from "../extensions/starts/index.ts"

const SESSION = { kind: "session", socket: "/nowhere", token: "t" } as const

const refusing: StartApi = {
    start: async () => ({ kind: "notDone", reason: "unused" }),
    permission: async () => ({ kind: "notDone", reason: "unused" }),
    retry: async () => ({ kind: "refused", refusal: { kind: "unused" }, message: "unused" }),
}

/** The tools registered for a session whose owner is `owner`. */
function registered(owner: FactOwner, api: StartApi = refusing): ToolDefinition[] {
    const tools: ToolDefinition[] = []
    const pi = { registerTool: (t: ToolDefinition) => tools.push(t) } as unknown as ExtensionAPI
    registerStartTools(pi, SESSION, owner, api)
    return tools
}

describe("starts extension", () => {
    it("gives every session the start tools but the Assistant", () => {
        const owners: FactOwner[] = [
            { kind: "standalone" },
            { kind: "thread", chat: 1, source: "/p" },
            { kind: "chat", chat: 1, subject: { kind: "project", source: "/p" } },
            {
                kind: "chat",
                chat: 2,
                subject: { kind: "parent", source: "/p", item: { id: "github:o/r#1", title: "E" } },
            },
        ]
        for (const owner of owners)
            assert.deepEqual(
                registered(owner)
                    .map((t) => t.name)
                    .sort(),
                [...START_TOOLS].sort(),
                owner.kind,
            )
        assert.deepEqual(
            registered({ kind: "chat", chat: 3, subject: { kind: "app" } }),
            [],
            "the Assistant has no project",
        )
    })

    it("sends start_session's input as the daemon's request and says what started", async () => {
        const sent: unknown[] = []
        const tools = registered(
            { kind: "standalone" },
            {
                start: async (_session, request) => {
                    sent.push(request)
                    return { kind: "done", value: { kind: "session", session: { key: 4, title: "Fix login" } } }
                },
                permission: async () => ({ kind: "notDone", reason: "the user denied it" }),
                retry: refusing.retry,
            },
        )
        const input = { work: { kind: "item", item: "#12" }, settings: { gates: { plan: true } } }
        const start = tools.find((t) => t.name === "start_session")!
        const out = await start.execute("c", input as never, undefined, undefined, {} as never)
        assert.deepEqual(sent, [input])
        assert.match((out.content[0] as { text: string }).text, /session 4/)
        const permission = tools.find((t) => t.name === "request_start_permission")!
        const denied = await permission.execute(
            "p",
            { reason: "drive #427" } as never,
            undefined,
            undefined,
            {} as never,
        )
        assert.match((denied.content[0] as { text: string }).text, /^Not done/)
    })

    it("retries the session a notice names, and says why when it can't", async () => {
        const asked: number[] = []
        const tools = registered(
            { kind: "standalone" },
            {
                ...refusing,
                retry: async (_session, failed) => {
                    asked.push(failed)
                    return asked.length === 1
                        ? { kind: "retried" }
                        : { kind: "refused", refusal: { kind: "retried_already", session: failed }, message: "used up" }
                },
            },
        )
        const retry = tools.find((t) => t.name === "retry_session")!
        const call = async () => {
            const out = await retry.execute("r", { session: 7 } as never, undefined, undefined, {} as never)
            return (out.content[0] as { text: string }).text
        }
        assert.match(await call(), /session 7/i)
        assert.match(await call(), /retried_already.*used up/)
        assert.deepEqual(asked, [7, 7])
    })

    it("registers nothing outside a Piton session", async () => {
        const tools: ToolDefinition[] = []
        await starts({ registerTool: (t: ToolDefinition) => tools.push(t) } as unknown as ExtensionAPI)
        assert.deepEqual(tools, [])
    })
})
