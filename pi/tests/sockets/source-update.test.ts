import "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as net from "node:net"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { SOCKET_ENV, TOKEN_ENV } from "../../extensions/__lib/agent.ts"
import { updateSourceBranch } from "../../workflows/extensions/deliverable/source-update.ts"

/** Runs `test` in a session of a fake daemon that answers every request with `line`; the requests it got. */
async function inSession(line: object, test: () => Promise<void>): Promise<unknown[]> {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "piton-source-"))
    const socket = path.join(dir, "agent.sock")
    const requests: unknown[] = []
    const server = net.createServer((connection) => {
        connection.setEncoding("utf-8")
        connection.once("data", (chunk: string) => {
            requests.push((JSON.parse(chunk) as { request: unknown }).request)
            connection.end(`${JSON.stringify(line)}\n`)
        })
    })
    await new Promise<void>((resolve) => server.listen(socket, resolve))
    const before = { socket: process.env[SOCKET_ENV], token: process.env[TOKEN_ENV] }
    process.env[SOCKET_ENV] = socket
    process.env[TOKEN_ENV] = "pi-token"
    try {
        await test()
        return requests
    } finally {
        for (const [key, value] of [
            [SOCKET_ENV, before.socket],
            [TOKEN_ENV, before.token],
        ] as const) {
            if (value === undefined) delete process.env[key]
            else process.env[key] = value
        }
        await new Promise<void>((resolve) => server.close(() => resolve()))
        fs.rmSync(dir, { recursive: true, force: true })
    }
}

describe("update_source_branch", () => {
    it("asks the daemon for the branch and passes its outcome on", async () => {
        const outcome = { kind: "left", reason: "main has uncommitted changes" }
        const requests = await inSession({ type: "source_update", outcome }, async () => {
            const result = await updateSourceBranch({ branch: "main" })
            assert.deepEqual(result.update, outcome)
        })
        assert.deepEqual(requests, [{ type: "source_update", branch: "main" }])
    })

    it("reports a failure as a result: the merge stands", async () => {
        await inSession({ type: "source_not_updated", reason: "origin didn't answer" }, async () => {
            const result = await updateSourceBranch({ branch: "main" })
            assert.deepEqual(result.update, { kind: "failed", reason: "origin didn't answer" })
            assert.match(result.next, /merge stands/)
        })
    })

    it("is skipped outside a session of the daemon's", async () => {
        const socket = process.env[SOCKET_ENV]
        delete process.env[SOCKET_ENV]
        try {
            assert.equal((await updateSourceBranch({ branch: "main" })).update.kind, "skipped")
        } finally {
            if (socket !== undefined) process.env[SOCKET_ENV] = socket
        }
    })
})
