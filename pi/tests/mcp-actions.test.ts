import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"
import { setTimeout as delay } from "node:timers/promises"

import type { McpServerReport } from "../extensions/__lib/agent.ts"
import { MCP_ACTION_COMMAND, mcpCommandContext, startMcpAction } from "../extensions/mcp/actions.ts"
import type { McpServer } from "../extensions/mcp/recovery.ts"
import { nativeMcpFixture } from "./native-mcp-fixture.ts"

const server = { name: "chat", config: { url: "https://example.com/mcp" } }
/** A schedule no test waits for: what's reported comes from the actions. */
const NEVER = 60_000
const states = (reports: McpServerReport[][]) => reports.map((report) => report.map(({ state }) => state.kind).join())

describe("MCP actions from the apps", () => {
    it("turns a server off for the session and on again, keeping its registration", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server],
            recovery: { delaysMs: [NEVER], report: (servers) => reports.push(servers) },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.catalog().size === 1)
            await h.command(MCP_ACTION_COMMAND, "turn_off chat")
            await h.waitFor(() => reports.length === 1)
            assert.deepEqual(states(reports), ["disabled"])
            assert.equal(h.registrations.size, 0)
            await h.command(MCP_ACTION_COMMAND, "turn_on chat")
            assert.deepEqual(h.registrations.get("chat")?.config, server.config)
        } finally {
            await h.cleanup()
        }
    })

    it("returns while a reconnect is pending, and reports it opening and then connected", async () => {
        let open = () => {}
        let opening = Promise.resolve()
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server],
            opening: () => opening,
            recovery: { delaysMs: [NEVER], report: (servers) => reports.push(servers) },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.catalog().size === 1)
            opening = new Promise((resolve) => (open = resolve))
            // Resolves although the server doesn't answer: pi holds the user's messages until it does.
            await h.command(MCP_ACTION_COMMAND, "reconnect chat")
            await h.waitFor(() => reports.length === 1)
            assert.deepEqual(states(reports), ["opening"])
            open()
            await h.waitFor(() => reports.length === 2)
            assert.deepEqual(states(reports), ["opening", "connected"])
            assert.equal(h.connects(), 2)
        } finally {
            open()
            await h.cleanup()
        }
    })

    it("reports an action's effect while a check waits for a server that doesn't answer", async () => {
        let open = () => {}
        const opening = new Promise<void>((resolve) => (open = resolve))
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server, { name: "notes", config: { command: "notes" } }],
            refuses: (attempt) => attempt <= 2,
            opening: () => opening,
            recovery: { delaysMs: [NEVER], report: (servers) => reports.push(servers) },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.connects() === 2)
            await h.emit("before_agent_start", { systemPromptOptions: { sections: {} } })
            await h.waitFor(() => h.connects() === 4)
            await h.command(MCP_ACTION_COMMAND, "turn_off notes")
            await h.waitFor(() => reports.length >= 1)
            assert.deepEqual(states(reports.slice(-1)), ["opening,disabled"])
        } finally {
            open()
            await h.cleanup()
        }
    })

    it("starts the schedule over for a server that fails after Piton gave up on another", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server, { name: "notes", config: { command: "notes" } }],
            refuses: () => true,
            recovery: { delaysMs: [200], report: (servers) => reports.push(servers) },
        })
        const retries = () => reports.at(-1)?.map(({ state }) => (state.kind === "failed" ? state.retry : state.kind))
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => reports.length === 1)
            assert.deepEqual(retries(), ["on_prompt", "by_hand"])
            await h.command(MCP_ACTION_COMMAND, "turn_off notes")
            await h.waitFor(() => reports.length === 2)
            assert.deepEqual(retries(), ["on_prompt", "disabled"], "the action is no reason to retry the other")
            await h.command(MCP_ACTION_COMMAND, "turn_on notes")
            await h.emit("mcp_servers_change")
            await h.waitFor(() => retries()?.[1] === "background")
            const tried = h.connects()
            await h.waitFor(() => h.connects() > tried)
        } finally {
            await h.cleanup()
        }
    })

    it("hears the user's own /mcp at once", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server],
            recovery: { delaysMs: [NEVER], report: (servers) => reports.push(servers) },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.catalog().size === 1)
            await h.command("mcp", "reconnect chat")
            await h.waitFor(() => reports.length === 1)
            assert.deepEqual(states(reports), ["connected"])
        } finally {
            await h.cleanup()
        }
    })

    it("keeps why a sign-in failed, and ignores what it doesn't know", async () => {
        const chat: McpServer = { place: "remote", registration: { kind: "on" } }
        const ran: string[] = []
        let changes = 0
        const options = {
            pi: {} as never,
            servers: new Map([["chat", chat]]),
            runCommand: async (args: string) => {
                ran.push(args)
                return "Sign-in failed: listen EPERM"
            },
            changed: () => void changes++,
        }
        startMcpAction("sign_in chat", options)
        await delay(5)
        assert.deepEqual(ran, ["login chat"])
        assert.equal(chat.signInError, "listen EPERM")
        assert.equal(changes, 2)
        for (const args of ["sign_in other", "remove chat", ""]) startMcpAction(args, options)
        await delay(5)
        assert.equal(ran.length, 1)
    })

    for (const typed of ["login chat", "login"])
        it(`returns from a typed /mcp ${typed} while its sign-in goes on`, async (t) => {
            const h = nativeMcpFixture({ servers: [server], recovery: { delaysMs: [NEVER], report: () => {} } })
            // pi's own sign-in, held at its first request: the page it's for never answers.
            let requests = 0
            let fail: () => void = () => {}
            const offline = new Promise<never>((_resolve, reject) => (fail = () => reject(new Error("offline"))))
            offline.catch(() => {})
            t.mock.method(globalThis, "fetch", () => {
                requests++
                return offline
            })
            try {
                await h.install()
                await h.start()
                await h.waitFor(() => h.catalog().size === 1)
                await h.command("mcp", typed)
                await h.waitFor(() => requests > 0)
                assert.equal(
                    h.notifications.some((text) => text.startsWith("Sign-in failed")),
                    false,
                    "it returned while the sign-in goes on",
                )
                fail()
                await h.waitFor(() => h.notifications.some((text) => text.startsWith("Sign-in failed")))
            } finally {
                // pi waits for a running sign-in when the session ends.
                fail()
                await h.cleanup()
            }
        })

    it("ends a waiting sign-in when the server is turned off or signed in to again", async () => {
        const chat: McpServer = { place: "remote", registration: { kind: "on" } }
        const signals: AbortSignal[] = []
        const options = {
            pi: {
                getMcpServers: () => [{ ...server, extensionPath: "x" }],
                unregisterMcpServer() {},
                registerMcpServer() {},
            },
            servers: new Map([["chat", chat]]),
            runCommand: (_args: string, cancel?: AbortSignal) => {
                signals.push(cancel!)
                return new Promise<string>((resolve) =>
                    cancel!.addEventListener("abort", () => resolve("Sign-in failed: cancelled")),
                )
            },
            changed: () => {},
        }
        startMcpAction("sign_in chat", options)
        startMcpAction("sign_in chat", options)
        await delay(5)
        assert.deepEqual(
            signals.map((signal) => signal.aborted),
            [true, false],
        )
        assert.equal(chat.signInError, undefined, "the first one's end says nothing about the second")
        startMcpAction("turn_off chat", options)
        await delay(5)
        assert.equal(signals[1].aborted, true)
        assert.equal(chat.signInError, undefined)
    })

    it("asks for the redirected address with the page's own, and says when pi dropped the question", async () => {
        const asked: string[] = []
        const notices: string[] = []
        const closed: string[] = []
        const named: string[] = []
        const questions = {
            asking: (title: string) => void named.push(title),
            closed: (title: string) => void closed.push(title),
        }
        let answer: (value: string | undefined) => void = () => {}
        const context = {
            mode: "tui",
            ui: {
                notify() {},
                input: (title: string) => {
                    asked.push(title)
                    return new Promise<string | undefined>((resolve) => (answer = resolve))
                },
            },
        }
        const wrapped = mcpCommandContext(
            context as never,
            (text) => void notices.push(text),
            questions,
        ) as unknown as typeof context & {
            ui: { notify(text: string): void; input(title: string, hint: string, o: object): Promise<unknown> }
        }
        assert.equal(wrapped.mode, "rpc")
        wrapped.ui.notify("Sign in in your browser:\nhttps://auth.example/start?state=1")
        const abort = new AbortController()
        const pending = wrapped.ui.input("Waiting", "", { signal: abort.signal })
        assert.deepEqual(asked, ["Waiting\nhttps://auth.example/start?state=1"])
        abort.abort()
        answer(undefined)
        await pending
        assert.deepEqual(closed, asked)
        assert.equal(notices.length, 1)

        // Answered by the user: the daemon already closed it.
        const second = wrapped.ui.input("Waiting", "", { signal: new AbortController().signal })
        answer("http://127.0.0.1/callback")
        await second
        assert.equal(closed.length, 1)

        // Ended by the user's next action, not by pi.
        const cancel = new AbortController()
        const ended = mcpCommandContext(
            context as never,
            () => {},
            questions,
            cancel.signal,
        ) as unknown as typeof wrapped
        const third = ended.ui.input("Waiting", "", {})
        cancel.abort()
        answer(undefined)
        await third
        assert.equal(closed.length, 2)
        assert.deepEqual(named, asked, "each is named before it's asked")
    })
})
