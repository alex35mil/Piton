import "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as net from "node:net"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { type BrowserProgress, openBrowser, type SessionChannel } from "../../extensions/__lib/agent.ts"

describe("the connection to the daemon's browser", () => {
    /** A daemon that hands its side of the connection to `serve`, with the first line it got. */
    async function daemon(serve: (sock: net.Socket, request: object) => void) {
        const folder = fs.mkdtempSync(path.join(os.tmpdir(), "piton-browser-"))
        const socket = path.join(folder, "agent.sock")
        const server = net.createServer((sock) => {
            sock.on("error", () => {})
            sock.once("data", (data) => serve(sock, JSON.parse(String(data)) as object))
        })
        await new Promise<void>((resolve) => server.listen(socket, resolve))
        const session: SessionChannel = { kind: "session", socket, token: "t" }
        const close = async () => {
            await new Promise((resolve) => server.close(resolve))
            fs.rmSync(folder, { recursive: true, force: true })
        }
        return { session, close }
    }
    const line = (sock: net.Socket, value: object) => void sock.write(`${JSON.stringify(value)}\n`)

    it("tells the download, then carries messages, in pieces or together, until it's closed", async () => {
        const asked: object[] = []
        const { session, close } = await daemon((sock, request) => {
            asked.push(request)
            line(sock, { type: "browser_looking" })
            line(sock, { type: "browser_downloading", received: 1, total: 2 })
            line(sock, { type: "browser_ready", version: "159.0.0.1" })
            sock.write('{"method":"early"}\n{"method":"cut')
            sock.on("data", (data) => sock.write(` here"}\n${data}`))
        })
        const told: BrowserProgress[] = []
        const connection = await openBrowser(session, (progress) => told.push(progress))
        assert.deepEqual(asked, [{ token: "t", request: { type: "browser_open" } }])
        assert.deepEqual(told, [{ kind: "looking" }, { kind: "downloading", received: 1, total: 2 }])
        assert.equal(connection.version, "159.0.0.1")
        const heard: string[] = []
        await new Promise<void>((resolve) => {
            connection.listen((message) => {
                heard.push(message)
                if (heard.length === 3) resolve()
            })
            connection.send('{"id":1}')
        })
        assert.deepEqual(heard, ['{"method":"early"}', '{"method":"cut here"}', '{"id":1}'])
        connection.close()
        assert.equal(await connection.ended, undefined)
        await close()
    })

    it("says why there's no browser, and why one ended", async () => {
        const failed = await daemon((sock) => line(sock, { type: "browser_failed", message: "no space" }))
        await assert.rejects(
            openBrowser(failed.session, () => {}),
            /no space/,
        )
        await failed.close()
        const ending = await daemon((sock) => {
            line(sock, { type: "browser_ready", version: "159.0.0.1" })
            line(sock, { type: "browser_ended", message: "Permission denied (1100)" })
        })
        const connection = await openBrowser(ending.session, () => {})
        assert.equal(await connection.ended, "Permission denied (1100)")
        await ending.close()
    })

    it("stops waiting when it's aborted, but a running browser outlives the call that started it", async () => {
        const abort = new AbortController()
        const waiting = await daemon((sock) => line(sock, { type: "browser_looking" }))
        const opening = openBrowser(waiting.session, () => abort.abort(new Error("stopped")), abort.signal)
        await assert.rejects(opening, /stopped/)
        await waiting.close()
        const later = new AbortController()
        const running = await daemon((sock) => {
            line(sock, { type: "browser_ready", version: "159.0.0.1" })
            sock.on("data", (data) => sock.write(data))
        })
        const connection = await openBrowser(running.session, () => {}, later.signal)
        later.abort()
        const answer = new Promise<string>((resolve) => connection.listen(resolve))
        connection.send('{"id":1}')
        assert.equal(await answer, '{"id":1}')
        connection.close()
        await running.close()
    })
})
