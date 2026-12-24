import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"
import { setTimeout as delay } from "node:timers/promises"

import type { McpServerReport } from "../extensions/__lib/agent.ts"
import { LIFT_GRANTED_EVENT } from "../extensions/__lib/lift.ts"
import { nativeMcpFixture } from "./native-mcp-fixture.ts"

// pi's real MCP extension runs here, so these also pin the text recovery reads from its `/mcp`: `failed`, `connecting`.
const url = "https://example.com/mcp"
const server = { name: "chat-tools", config: { url } }
/** Long enough that a test only passes when something else starts the check. */
const NEVER = 60_000
const recovered = (notifications: string[]) => notifications.filter((text) => text.startsWith("Reconnected"))
const failures = (notifications: string[]) => notifications.filter((text) => text.includes("failed"))

/** Registers the stdio servers again, as a sandbox lift does; pi reports each change of the registrations. */
function lift(h: ReturnType<typeof nativeMcpFixture>) {
    const { registerMcpServer, unregisterMcpServer } = h.pi
    h.pi.registerMcpServer = (name, config) => {
        registerMcpServer(name, config)
        void h.emit("mcp_servers_change")
    }
    h.pi.unregisterMcpServer = (name) => {
        unregisterMcpServer(name)
        void h.emit("mcp_servers_change")
    }
    h.events.emit(LIFT_GRANTED_EVENT, { lift: { kind: "write", path: "/x" }, forChild: true })
}

describe("MCP connection recovery", () => {
    for (const exposure of ["codemode", "deferred", "direct"] as const) {
        it(`connects a ${exposure} server whose first connections failed, then stops`, async () => {
            const h = nativeMcpFixture({
                servers: [{ name: "chat-tools", config: { url, exposure } }],
                refuses: (attempt) => attempt <= 3,
                recovery: { delaysMs: [10, 10, 10] },
            })
            try {
                await h.install()
                await h.start()
                await h.waitFor(() => recovered(h.notifications).length === 1)
                assert.equal(h.catalog().size, 1)
                assert.equal((await h.run([...h.catalog().keys()][0], {})).isError, false)
                await delay(60)
                assert.equal(h.connects(), 4)
                // The failure is reported once, by pi at startup; the retries are silent.
                assert.equal(failures(h.notifications).length, 1)
                assert.equal(recovered(h.notifications).length, 1)
            } finally {
                await h.cleanup()
            }
        })
    }

    it("recovers a stdio server and leaves a connected one alone", async () => {
        const h = nativeMcpFixture({
            servers: [server, { name: "local", config: { command: "tool" } }],
            refuses: (attempt) => attempt === 2,
            recovery: { delaysMs: [10] },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.catalog().size === 2)
            await delay(60)
            assert.equal(h.connects(), 3)
            assert.equal(h.closes(), 0)
        } finally {
            await h.cleanup()
        }
    })

    it("tries at once when a prompt starts, and a script's call can wait for it", async () => {
        let open = () => {}
        const opening = new Promise<void>((resolve) => (open = resolve))
        const h = nativeMcpFixture({
            servers: [server],
            refuses: (attempt) => attempt === 1,
            opening: () => opening,
            recovery: { delaysMs: [NEVER] },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => failures(h.notifications).length === 1)
            assert.equal(h.pi.getPendingNamespaces().length, 0)
            await h.emit("before_agent_start", { systemPromptOptions: { sections: {} } })
            // A codemode script's call waits for a pending namespace.
            await h.waitFor(() => h.pi.getPendingNamespaces().length === 1)
            open()
            await h.waitFor(() => h.catalog().size === 1)
            assert.equal(h.connects(), 2)
        } finally {
            open()
            await h.cleanup()
        }
    })

    for (const exposure of ["codemode", "hidden"] as const) {
        it(`never reconnects a ${exposure} server that connected`, async () => {
            const h = nativeMcpFixture({
                servers: [{ name: "chat-tools", config: { url, exposure } }],
                recovery: { delaysMs: [10] },
            })
            try {
                await h.install()
                await h.start()
                await h.waitFor(() => h.tools.size === 1)
                await h.emit("before_agent_start", { systemPromptOptions: { sections: {} } })
                await delay(60)
                assert.equal(h.connects(), 1)
                assert.equal(recovered(h.notifications).length, 0)
            } finally {
                await h.cleanup()
            }
        })
    }

    it("opens a slow server once, at startup and when a sandbox lift registers it again", async () => {
        let open = () => {}
        let opening = Promise.resolve()
        const hold = () => {
            opening = new Promise((resolve) => (open = resolve))
        }
        const h = nativeMcpFixture({
            servers: [{ name: "local", config: { command: "tool" } }],
            opening: () => opening,
            recovery: { delaysMs: [10] },
        })
        const promptWhileOpening = async () => {
            await delay(40)
            await h.emit("before_agent_start", { systemPromptOptions: { sections: {} } })
            await delay(40)
            open()
            await h.waitFor(() => h.catalog().size === 1)
            await delay(60)
        }
        try {
            hold()
            await h.install()
            await h.start()
            await promptWhileOpening()
            assert.equal(h.connects(), 1)

            hold()
            lift(h)
            assert.equal(h.catalog().size, 0)
            await promptWhileOpening()
            assert.equal(h.connects(), 2)
        } finally {
            open()
            await h.cleanup()
        }
    })

    it("keeps checking a server that is still opening, and recovers it when it then fails", async () => {
        let drop = () => {}
        let opening = Promise.resolve()
        const h = nativeMcpFixture({
            servers: [{ name: "local", config: { command: "tool" } }],
            opening: () => opening,
            recovery: { delaysMs: [10] },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.catalog().size === 1)
            opening = new Promise((_resolve, reject) => (drop = () => reject(new Error("dropped"))))
            lift(h)
            await h.waitFor(() => h.connects() === 2)
            // Several checks find it still opening.
            await delay(60)
            opening = Promise.resolve()
            drop()
            await h.waitFor(() => h.catalog().size === 1)
            assert.equal(h.connects(), 3)
            assert.equal(recovered(h.notifications).length, 1)
        } finally {
            drop()
            await h.cleanup()
        }
    })

    it("ends its own attempts, then lets a prompt try remote servers only, not too often", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server, { name: "local", config: { command: "tool" } }],
            refuses: () => true,
            recovery: { delaysMs: [10, 10], promptIntervalMs: 100, report: (servers) => reports.push(servers) },
        })
        const retries = () => reports.at(-1)!.map(({ state }) => (state.kind === "failed" ? state.retry : state.kind))
        const prompt = () => h.emit("before_agent_start", { systemPromptOptions: { sections: {} } })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => reports.length === 2)
            // The startup attempt and two checks, for both servers.
            assert.equal(h.connects(), 6)
            assert.deepEqual(
                reports[0].map(({ name, state }) => [name, state]),
                ["chat-tools", "local"].map((name) => [
                    name,
                    { kind: "failed", error: "fixture: unreachable", retry: "background" },
                ]),
            )
            assert.deepEqual(retries(), ["on_prompt", "by_hand"])
            await prompt()
            await delay(120)
            assert.equal(h.connects(), 6)
            await prompt()
            await h.waitFor(() => h.connects() === 7)
            await delay(30)
            assert.equal(h.connects(), 7)
            assert.equal(reports.length, 2, "nothing changed")
        } finally {
            await h.cleanup()
        }
    })

    it("sees a server reconnected by hand on the next prompt, however soon", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [{ name: "local", config: { command: "tool" } }],
            refuses: (attempt) => attempt <= 2,
            recovery: { delaysMs: [10], promptIntervalMs: NEVER, report: (servers) => reports.push(servers) },
        })
        const prompt = () => h.emit("before_agent_start", { systemPromptOptions: { sections: {} } })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => reports.length === 1)
            await prompt()
            await h.command("mcp", "reconnect local")
            await prompt()
            await h.waitFor(() => reports.length === 2)
            const [{ name, file, state }] = reports[1]
            assert.deepEqual([name, state], ["local", { kind: "connected", tools: 1 }])
            assert.match(file ?? "", /mcp\.json$/)
            assert.equal(h.connects(), 3)
        } finally {
            await h.cleanup()
        }
    })

    it("reports that no server is left", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({ recovery: { delaysMs: [10], report: (servers) => reports.push(servers) } })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => reports.length === 1)
            assert.deepEqual(reports, [[]])
        } finally {
            await h.cleanup()
        }
    })

    it("reports a server that connected after it failed", async () => {
        const reports: McpServerReport[][] = []
        const h = nativeMcpFixture({
            servers: [server],
            refuses: (attempt) => attempt <= 2,
            recovery: { delaysMs: [10, 10], report: (servers) => reports.push(servers) },
        })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => reports.length === 2)
            assert.deepEqual(
                reports.map(([{ state }]) => state.kind),
                ["failed", "connected"],
            )
        } finally {
            await h.cleanup()
        }
    })

    it("tries nothing after the session ended", async () => {
        const h = nativeMcpFixture({ servers: [server], refuses: () => true, recovery: { delaysMs: [30, 30, 30, 30] } })
        try {
            await h.install()
            await h.start()
            await h.waitFor(() => h.connects() >= 2)
            await h.shutdown()
            const connects = h.connects()
            await delay(100)
            assert.equal(h.connects(), connects)
        } finally {
            await h.cleanup()
        }
    })
})
