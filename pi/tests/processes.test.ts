import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { SessionChannel } from "../extensions/__lib/agent.ts"
import processes, { registerStopProcessTool, STOP_PROCESS_TOOL } from "../extensions/processes/index.ts"

// The daemon's side: cli/src/processes/registry.rs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

function collector(): { pi: ExtensionAPI; tools: ToolDefinition[] } {
    const tools: ToolDefinition[] = []
    return { pi: { registerTool: (t: ToolDefinition) => void tools.push(t) } as unknown as ExtensionAPI, tools }
}

describe("stop_process", () => {
    it("names what it stopped, and fails with the daemon's reason", async () => {
        const { pi, tools } = collector()
        registerStopProcessTool(pi, session, async (_session, pid) =>
            pid === 48701
                ? { kind: "stopped", stopped: "swift-test (pid 48700), swiftpm-testing-helper (pid 48701)" }
                : { kind: "refused", message: `no process ${pid} left` },
        )
        const stop = (pid: number) => tools[0]!.execute("c", { pid } as never, undefined, undefined, {} as never)
        assert.match(((await stop(48701)).content[0] as { text: string }).text, /swiftpm-testing-helper/)
        await assert.rejects(stop(7), /no process 7 left/)
    })

    it("is there only in a sandboxed session piton's daemon launched", async () => {
        const env = { PITON_AGENT_SOCKET: "/nowhere", PITON_AGENT_TOKEN: "t" }
        const registered = async (env: NodeJS.ProcessEnv, runtime: "sandbox" | "host") => {
            const { pi, tools } = collector()
            await processes(pi, env, async () => runtime)
            return tools.map((t) => t.name)
        }
        assert.deepEqual(await registered(env, "sandbox"), [STOP_PROCESS_TOOL])
        assert.deepEqual(await registered(env, "host"), [])
        assert.deepEqual(await registered({}, "sandbox"), [])
    })
})
