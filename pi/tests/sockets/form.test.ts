import "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as net from "node:net"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import type { SessionChannel } from "../../extensions/__lib/agent.ts"
import { askForm, type Form } from "../../extensions/__lib/form.ts"

/** A fake daemon: answers a form with `line`, or holds it, and says when its connection closed. */
async function fakeDaemon(line?: object) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "piton-form-"))
    const socket = path.join(dir, "agent.sock")
    const requests: unknown[] = []
    let asked = () => {}
    let closed = () => {}
    const events = {
        asked: new Promise<void>((resolve) => (asked = resolve)),
        closed: new Promise<void>((resolve) => (closed = resolve)),
    }
    const server = net.createServer((connection) => {
        let buf = ""
        connection.setEncoding("utf-8")
        connection.on("data", (chunk: string) => {
            buf += chunk
            if (!buf.includes("\n")) return
            requests.push(JSON.parse(buf).request)
            asked()
            if (line) connection.end(`${JSON.stringify(line)}\n`)
        })
        connection.on("close", closed)
    })
    await new Promise<void>((resolve) => server.listen(socket, resolve))
    const session: SessionChannel = { kind: "session", socket, token: "pi-token" }
    return {
        session,
        requests,
        ...events,
        async close() {
            await new Promise<void>((resolve) => server.close(() => resolve()))
            fs.rmSync(dir, { recursive: true, force: true })
        },
    }
}

const form: Form = { title: "Which?", asker: "extension", fields: [{ id: "name", kind: "text" }] }

describe("a form over the daemon's channel", () => {
    it("comes back as the typed outcome, or as why it can't be asked", async () => {
        for (const [line, outcome] of [
            [
                { type: "answered", fields: { name: "x" } },
                { kind: "answered", fields: { name: "x" } },
            ],
            [{ type: "skipped" }, { kind: "skipped" }],
            [{ type: "closed" }, { kind: "closed" }],
        ]) {
            const daemon = await fakeDaemon(line)
            try {
                assert.deepEqual(await askForm(daemon.session, "command", form), outcome)
                assert.deepEqual(daemon.requests, [{ type: "form", owner: "command", form }])
            } finally {
                await daemon.close()
            }
        }
        const daemon = await fakeDaemon({ type: "form_refused", message: "no title" })
        try {
            await assert.rejects(askForm(daemon.session, "run", form), /no title/)
        } finally {
            await daemon.close()
        }
    })

    it("is withdrawn when its signal aborts", async () => {
        const daemon = await fakeDaemon()
        try {
            const abort = new AbortController()
            const asking = askForm(daemon.session, "run", form, abort.signal)
            await daemon.asked
            abort.abort(new Error("cancelled"))
            await assert.rejects(asking, /cancelled/)
            await daemon.closed
        } finally {
            await daemon.close()
        }
    })
})
