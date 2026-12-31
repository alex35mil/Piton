import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { ProjectAppOp, ProjectAppOutcome, AppUpdate, SessionChannel } from "../extensions/__lib/agent.ts"
import projectApps, {
    PROJECT_APP_TOOLS,
    describeOutcome,
    registerProjectAppTools,
} from "../extensions/project-apps/index.ts"

// The daemon's side: cli/src/agent/project_apps.rs, end to end in cli/tests/e2e/project-apps.mjs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

function collector(): { pi: ExtensionAPI; tools: ToolDefinition[] } {
    const tools: ToolDefinition[] = []
    return { pi: { registerTool: (t: ToolDefinition) => void tools.push(t) } as unknown as ExtensionAPI, tools }
}

describe("project apps", () => {
    it("asks the daemon for a run by name, and returns its address", async () => {
        const { pi, tools } = collector()
        const asked: ProjectAppOp[] = []
        registerProjectAppTools(pi, session, async (_session, op) => {
            asked.push(op)
            return {
                kind: "run",
                run: { name: "web", state: { kind: "ready" }, host: false, address: "http://localhost:5173" },
            }
        })
        const call = async (name: string, params: object) => {
            const tool = tools.find((t) => t.name === name)!
            const result = await tool.execute("c", params as never, undefined, undefined, {} as never)
            return (result.content[0] as { text: string }).text
        }
        assert.match(await call("start_app", { name: "web", seed: "seeds/a.json" }), /http:\/\/localhost:5173/)
        await call("reset_app", { name: "web" })
        assert.deepEqual(asked, [
            { kind: "start", name: "web", seed: "seeds/a.json" },
            { kind: "reset", name: "web" },
        ])
    })

    it("fails the call with why, and what the run printed", () => {
        const failed: ProjectAppOutcome = {
            kind: "run",
            run: { name: "web", state: { kind: "failed", step: "seed", reason: "exit code 7" }, host: false },
            output: "no such table",
        }
        assert.throws(() => describeOutcome(failed), /seed[^]*exit code 7[^]*no such table/)
        assert.throws(() => describeOutcome({ kind: "refused", message: "held by x" }), /held by x/)
        assert.throws(() => describeOutcome({ kind: "notDone", reason: "denied" }), /denied/)
    })

    it("lists what the project describes and what runs", () => {
        const text = describeOutcome({
            kind: "list",
            described: [
                {
                    name: "dev",
                    prepare: null,
                    seed: null,
                    launch: { kind: "command", start: "mise run dev", reload: null },
                    reset: null,
                    stop: "mise run dev:stop",
                    needs_host: true,
                    once_per: "mac",
                },
            ],
            runs: [{ name: "dev", state: { kind: "seeding" }, host: true }],
        })
        for (const part of ["start: mise run dev", "host", "Mac", "dev is seeding"])
            assert.ok(text.includes(part), part)
        assert.ok(!text.includes("prepare"))
    })

    it("says what became of changed code", () => {
        const run = { name: "desk", state: { kind: "ready" as const }, host: true }
        const reload = (reloaded: AppUpdate) => describeOutcome({ kind: "run", run, reloaded })
        assert.match(reload({ kind: "reloaded", views: ["Card", "Row"] }), /Card, Row/)
        assert.match(reload({ kind: "relaunched", because: "A.swift is new" }), /opened again.*A\.swift is new/)
        const listed = describeOutcome({
            kind: "list",
            described: [
                {
                    name: "desk",
                    prepare: null,
                    seed: null,
                    launch: { kind: "xcode", project: "Desk.xcodeproj", scheme: "Desk", configuration: "Debug" },
                    reset: null,
                    stop: null,
                    needs_host: true,
                    once_per: "checkout",
                },
            ],
            runs: [{ ...run, update: { kind: "kept", because: "A.swift:1:1: error: x" } }],
        })
        assert.match(listed, /xcode: Desk from Desk\.xcodeproj/)
        assert.match(listed, /older code.*error: x/)
    })

    it("is there only in a session of a project that describes an app", async () => {
        const env = { PITON_AGENT_SOCKET: "/nowhere", PITON_AGENT_TOKEN: "t" }
        const registered = async (env: NodeJS.ProcessEnv, describes: boolean) => {
            const { pi, tools } = collector()
            await projectApps(pi, env, async () => describes)
            return tools.map((t) => t.name)
        }
        assert.deepEqual(await registered(env, true), [...PROJECT_APP_TOOLS])
        assert.deepEqual(await registered(env, false), [])
        assert.deepEqual(await registered({}, true), [])
    })
})
