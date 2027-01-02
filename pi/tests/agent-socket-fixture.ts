import * as fs from "node:fs"
import * as net from "node:net"
import * as os from "node:os"
import * as path from "node:path"

import type { SessionChannel } from "../extensions/__lib/agent.ts"

/** A fake daemon: answers a request with `line`, or what it says to that request, or holds it, and says when its connection closed. */
export async function fakeDaemon(line?: object | ((request: any) => object | undefined)) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "piton-agent-"))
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
            const { request } = JSON.parse(buf)
            requests.push(request)
            asked()
            const answer = typeof line === "function" ? line(request) : line
            if (answer) connection.end(`${JSON.stringify(answer)}\n`)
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
