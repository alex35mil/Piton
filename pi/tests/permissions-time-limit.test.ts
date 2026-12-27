import { TEST_CONFIG_HOME, writeConfig } from "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { after, describe, it } from "node:test"

import type { ExtensionAPI, ExtensionToolContext, ToolDefinition } from "@earendil-works/pi-coding-agent"

import { classifyScriptCall, FAILED_CALL_ERROR_CHARS } from "../extensions/permissions/codemode.ts"
import { registerBash } from "../extensions/permissions/sandbox.ts"
import { callLimit, defaultLimitLine } from "../extensions/permissions/time-limit.ts"

const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "piton-time-limit-")))
const ctx = {
    cwd: dir,
    sessionManager: { getSessionId: () => "s", getSessionFile: () => undefined },
} as unknown as ExtensionToolContext

after(() => fs.rmSync(dir, { recursive: true, force: true }))

/** The bash tool of a host session, whose commands pi runs itself. */
async function hostBash(): Promise<ToolDefinition> {
    let bash: ToolDefinition | undefined
    const pi = { registerTool: (tool: ToolDefinition) => (bash = tool) } as unknown as ExtensionAPI
    await registerBash(pi, { PITON_AGENT_SOCKET: "/s", PITON_AGENT_TOKEN: "t" }, async () => "host")
    return bash!
}

const failure = (bash: ToolDefinition, input: object) =>
    bash.execute("c", input, undefined, undefined, ctx).then(
        () => assert.fail("it finished"),
        (error: Error) => error.message,
    )

describe("a bash call's time limit", () => {
    it("is 10 minutes, the nearest file's, or the agent's own", async () => {
        assert.deepEqual(await callLimit(dir, undefined), { kind: "default", seconds: 600, text: "10m" })
        writeConfig("global", { "tools.bash.timeout": "20m" })
        assert.deepEqual(await callLimit(dir, undefined), { kind: "default", seconds: 1200, text: "20m" })
        writeConfig(dir, { "tools.bash.timeout": "never" })
        assert.deepEqual(await callLimit(dir, undefined), { kind: "none" })
        for (const seconds of [5, 86_400])
            assert.deepEqual(await callLimit(dir, seconds), { kind: "agent", seconds }, "shorter or longer")
        assert.ok(fs.existsSync(path.join(TEST_CONFIG_HOME, "config.toml")))
    })

    it("ends a command in a host session and says it was the default; the agent's own says only pi's message", async () => {
        writeConfig(dir, { "tools.bash.timeout": "300ms" })
        const bash = await hostBash()
        const byDefault = await failure(bash, { command: "echo partial; sleep 20" })
        assert.match(byDefault, /partial[\s\S]*timed out after 0\.3 seconds/)
        assert.ok(byDefault.endsWith(defaultLimitLine("300ms")), byDefault)
        const byAgent = await failure(bash, { command: "sleep 20", timeout: 0.2 })
        assert.match(byAgent, /timed out after 0\.2 seconds$/)
        const longer = await bash.execute(
            "c",
            { command: "sleep 0.5; echo done", timeout: 20 },
            undefined,
            undefined,
            ctx,
        )
        assert.match(JSON.stringify(longer.content), /done/, "the agent's longer limit wins")
    })

    it("leaves a command's own failure alone", async () => {
        writeConfig(dir, { "tools.bash.timeout": "20s" })
        const bash = await hostBash()
        const failed = await bash.execute("c", { command: "exit 3" }, undefined, undefined, ctx)
        assert.doesNotMatch(JSON.stringify(failed.content), /time limit/)
    })

    it("reaches the agent when a script drops the error, whatever the command printed", () => {
        const line = defaultLimitLine("10m")
        const text = `${"output\n".repeat(500)}\n\nCommand timed out after 600 seconds\n\n${line}`
        const outcome = { isError: true, result: { content: [{ type: "text", text }], details: undefined } }
        const call = classifyScriptCall("bash", outcome as never, [], false)
        assert.ok(call.kind === "rejected")
        assert.equal(call.error.length, FAILED_CALL_ERROR_CHARS)
        assert.ok(call.error.endsWith(`timed out after 600 seconds\n\n${line}`), call.error)
    })
})
