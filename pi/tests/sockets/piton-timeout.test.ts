import "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as net from "node:net"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { clearFactsCache } from "../../extensions/__lib/agent.ts"
import { clearSettingsCache, resolveSettings } from "../../extensions/__lib/settings.ts"

// The deadlock behind every hung socket run: a test's fake daemon lives in the test's own process, and a synchronous
// `piton` call blocks that process, so the fake can never answer the binary's `facts` request. The binary gives up on a
// silent daemon (`cli/src/agent/client.rs`), so the call fails with a reason instead of hanging the suite.
describe("a synchronous piton call against a daemon that can't answer", () => {
    it("fails within the binary's limit instead of hanging", async () => {
        const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "piton-silent-")))
        const socket = path.join(dir, "agent.sock")
        // Accepts and reads, never answers: what a fake daemon is while its process is blocked.
        const server = net.createServer((connection) => connection.on("data", () => {}))
        await new Promise<void>((resolve) => server.listen(socket, resolve))
        const saved = { socket: process.env.PITON_AGENT_SOCKET, token: process.env.PITON_AGENT_TOKEN }
        process.env.PITON_AGENT_SOCKET = socket
        process.env.PITON_AGENT_TOKEN = "t"
        clearFactsCache()
        clearSettingsCache()
        const started = Date.now()
        try {
            assert.throws(() => resolveSettings(dir), /didn't answer within|didn't finish within/)
            assert.ok(Date.now() - started < 30_000, `took ${Date.now() - started} ms`)
        } finally {
            if (saved.socket === undefined) delete process.env.PITON_AGENT_SOCKET
            else process.env.PITON_AGENT_SOCKET = saved.socket
            if (saved.token === undefined) delete process.env.PITON_AGENT_TOKEN
            else process.env.PITON_AGENT_TOKEN = saved.token
            clearFactsCache()
            clearSettingsCache()
            server.close()
            fs.rmSync(dir, { recursive: true, force: true })
        }
    })
})
