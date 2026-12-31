import "./host-runtime.ts"

import assert from "node:assert/strict"
import { EventEmitter } from "node:events"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { after, describe, it } from "node:test"
import * as zlib from "node:zlib"

import type { ToolDefinition } from "@earendil-works/pi-coding-agent"

import { OpenApps } from "../extensions/app-control/app.ts"
import { addressOf, isThisMac } from "../extensions/app-control/page/address.ts"
import { SessionBrowser } from "../extensions/app-control/page/browser.ts"
import type { RunningBrowser } from "../extensions/app-control/page/connection.ts"
import { shownOf } from "../extensions/app-control/page/elements.ts"
import { progressText, registerPageTools } from "../extensions/app-control/page/open.ts"
import { difference } from "../extensions/app-control/page/picture.ts"
import { registerScreenTools } from "../extensions/app-control/tools.ts"
import { getMatchValue } from "../extensions/permissions/rules.ts"

// No test starts a browser: what Chromium does is checked by hand (docs/development.md).

const folder = fs.mkdtempSync(path.join(os.tmpdir(), "piton-page-test-"))
after(() => fs.rmSync(folder, { recursive: true, force: true }))

describe("what open_page opens", () => {
    it("takes web addresses and files, and nothing else", async () => {
        const file = path.join(folder, "a mockup.html")
        fs.writeFileSync(file, "<h1>Hi</h1>")
        assert.deepEqual(await addressOf("http://localhost:3000", folder), {
            kind: "web",
            url: "http://localhost:3000/",
        })
        const asFile = await addressOf("a mockup.html", folder)
        assert.equal(asFile.kind === "file" && asFile.path, file)
        assert.ok(asFile.url.endsWith("/a%20mockup.html"))
        assert.equal((await addressOf(`${asFile.url}#part`, "/")).url, `${asFile.url}#part`)
        for (const page of [
            "chrome://settings",
            "ftp://x/y",
            "javascript:alert(1)",
            "localhost:3000",
            "gone.html",
            ".",
        ])
            await assert.rejects(addressOf(page, folder), Error, page)
    })

    it("trusts a certificate only of this Mac's own servers", () => {
        for (const url of ["https://localhost:1", "https://app.localhost", "https://127.0.0.1", "https://[::1]:8"])
            assert.ok(isThisMac(url), url)
        for (const url of ["https://localhost.example.com", "https://127.0.0.1.example.com", "https://example.com"])
            assert.ok(!isThisMac(url), url)
    })

    it("is what a permission rule matches", () => {
        assert.equal(getMatchValue("open_page", { page: "https://example.com", size: "wide" }), "https://example.com")
    })
})

/** A PNG of one color, but for the points in `other`, each row with `filter`. */
function png(width: number, height: number, other: [number, number][] = [], filter = 0): Buffer {
    const part = (name: string, data: Buffer) => {
        const length = Buffer.alloc(4)
        length.writeUInt32BE(data.length)
        return Buffer.concat([length, Buffer.from(name, "latin1"), data, Buffer.alloc(4)])
    }
    const head = Buffer.alloc(13)
    head.writeUInt32BE(width, 0)
    head.writeUInt32BE(height, 4)
    head.set([8, 2], 8)
    const color = (x: number, y: number) => (other.some(([a, b]) => a === x && b === y) ? 0 : 200)
    const at = (x: number, y: number) => (x < 0 || y < 0 ? 0 : color(x, y))
    const rows = Array.from({ length: height }, (_, y) => {
        const row = Array.from({ length: width }, (_, x) => {
            const [left, up, corner] = [at(x - 1, y), at(x, y - 1), at(x - 1, y - 1)]
            const guess = left + up - corner
            const near = [left, up, corner].sort((a, b) => Math.abs(guess - a) - Math.abs(guess - b))[0]!
            const by = [0, left, up, (left + up) >> 1, near][filter]!
            return Array(3).fill((color(x, y) - by + 256) % 256)
        })
        return [filter, ...row.flat()]
    })
    const data = zlib.deflateSync(Buffer.from(rows.flat()))
    const mark = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
    return Buffer.concat([mark, part("IHDR", head), part("IDAT", data), part("IEND", Buffer.alloc(0))])
}

describe("comparing two pictures", () => {
    it("counts the points that differ, however each is written", () => {
        const plain = png(10, 10)
        for (const filter of [0, 1, 2, 3, 4]) {
            assert.equal(difference(plain, png(10, 10, [], filter)), 0, `filter ${filter}`)
            assert.equal(difference(plain, png(10, 10, [[3, 4], [0, 9]], filter)), 20, `filter ${filter}`) // prettier-ignore
        }
        assert.equal(difference(plain, png(10, 11)), 1000)
    })
})

describe("a page's elements", () => {
    it("are where they are in the page, and seen where the window shows them", () => {
        const read = {
            scroll: { x: 0, y: 0 },
            window: { width: 300, height: 100 },
            elements: [
                {
                    tag: "button",
                    selector: "#go",
                    role: "button",
                    name: "Go",
                    box: { x: 10, y: 20, width: 40, height: 20 },
                    visible: { x: 10, y: 20, width: 40, height: 20 },
                    focused: false,
                    selected: false,
                    enabled: true,
                },
            ],
        }
        // In a frame at 100, 580 of a window scrolled by 1000, whose lower edge cuts it.
        const at = { x: 100, y: 580, width: 300, height: 100 }
        const [go] = shownOf(read, at, { x: 0, y: 1000 }, { width: 800, height: 610 })
        assert.deepEqual(go!.target.bounds, { x: 110, y: 1600, width: 40, height: 20 })
        assert.deepEqual(go!.visible, { x: 110, y: 600, width: 40, height: 10 })
        const [gone] = shownOf(read, at, { x: 0, y: 1000 }, { width: 800, height: 600 })
        assert.equal(gone!.visible, undefined)
    })
})

/** Playwright's side as far as opening a page uses it. */
class FakePage extends EventEmitter {
    address = "about:blank"
    constructor(readonly context: FakeContext) {
        super()
    }
    url = () => this.address
    title = async () => "Shop"
    mainFrame = () => ({
        evaluate: async () => ({ scroll: { x: 0, y: 0 }, window: { width: 800, height: 600 }, elements: [] }),
    })
    frames = () => []
    goto = async (url: string) => {
        if (url.includes("down")) throw new Error("page.goto: net::ERR_CONNECTION_REFUSED at x\nCall log: y")
        this.address = url
        return { status: () => (url.includes("missing") ? 404 : 200) }
    }
    waitForLoadState = async () => {}
    screenshot = async () => png(4, 4)
    setViewportSize = async (size: object) => void this.context.sizes.push(size)
    close = async () => void this.emit("close")
}

class FakeContext extends EventEmitter {
    readonly sizes: object[] = []
    readonly open: FakePage[] = []
    constructor(readonly options: { storageState?: unknown }) {
        super()
    }
    pages = () => []
    newPage = async () => {
        const page = new FakePage(this)
        this.open.push(page)
        this.emit("page", page)
        return page
    }
    /** What was decided about each certificate, by its event. */
    readonly decided: Record<string, string> = {}
    readonly security = new EventEmitter()
    newCDPSession = async () => ({
        on: (event: string, listener: (value: object) => void) => this.security.on(event, listener),
        send: async (method: string, params: { eventId?: string; action?: string } = {}) => {
            if (method === "Security.handleCertificateError") this.decided[params.eventId!] = params.action!
        },
    })
    storageState = async () => ({ cookies: [{ name: "seen" }], origins: [] })
}

function session() {
    const contexts: FakeContext[] = []
    const ends: ((why: string | undefined) => void)[] = []
    const apps = new OpenApps()
    const browser = new SessionBrowser(
        async (onProgress) => {
            onProgress({ kind: "downloading", received: 43_000_000, total: 106_000_000 })
            let end!: (why: string | undefined) => void
            const ended = new Promise<string | undefined>((resolve) => (end = resolve))
            ends.push(end)
            const running: RunningBrowser = {
                context: async (options) => {
                    contexts.push(new FakeContext(options as object))
                    return contexts.at(-1) as never
                },
                gated: false,
                ended,
                close: async () => end(undefined),
            }
            return running
        },
        (why) => apps.clear(`the browser ended (${why})`, "page"),
    )
    const tools = new Map<string, ToolDefinition>()
    const pi = { registerTool: (tool: ToolDefinition) => void tools.set(tool.name, tool) } as never
    registerPageTools(pi, apps, browser)
    registerScreenTools(pi, apps)
    const said: string[] = []
    const call = async (name: string, params: object = {}, signal?: AbortSignal) => {
        const heard = (update: { content: unknown[] }) => said.push((update.content[0] as { text: string }).text)
        const result = await tools
            .get(name)!
            .execute("c", params as never, signal, heard as never, { cwd: folder } as never)
        return (result.content[0] as { text: string }).text
    }
    return { apps, browser, call, contexts, ends, said }
}

describe("the session's browser", () => {
    it("opens pages in one browser, saying how far its download is", async () => {
        const { call, contexts, said, browser } = session()
        assert.match(await call("open_page", { page: "http://localhost:1/a", size: "mobile" }), /"Shop"[^]*390×844/)
        assert.deepEqual(said, [progressText({ kind: "downloading", received: 43_000_000, total: 106_000_000 })])
        assert.match(said[0]!, /43 of 106 MB/)
        assert.match(await call("open_page", { page: "http://localhost:1/missing" }), /404/)
        await call("resize_page", { size: { width: 500, height: 400 } })
        assert.equal(contexts.length, 1)
        assert.equal(contexts[0]!.open.length, 1)
        assert.deepEqual(contexts[0]!.sizes, [{ width: 500, height: 400 }])
        await assert.rejects(
            call("open_page", { page: "http://localhost:1/down" }),
            /doesn't open: net::ERR_CONNECTION/,
        )
        await browser.delete()
    })

    it("keeps what its pages stored for the next one, and forgets it with the session", async () => {
        const { apps, call, contexts, browser } = session()
        await call("open_page", { page: "http://localhost:1/" })
        assert.equal(contexts[0]!.options.storageState, undefined)
        apps.clear("your last run ended")
        await browser.close()
        await assert.rejects(call("view_screen"), /You have nothing open: your last run ended/)
        await call("open_page", { page: "http://localhost:1/" })
        assert.deepEqual(contexts[1]!.options.storageState, { cookies: [{ name: "seen" }], origins: [] })
        await browser.delete()
        await call("open_page", { page: "http://localhost:1/" })
        assert.equal(contexts[2]!.options.storageState, undefined)
        await browser.delete()
    })

    it("says why it ended by itself, and starts again", async () => {
        const { call, contexts, ends, browser } = session()
        await call("open_page", { page: "http://localhost:1/" })
        ends[0]!("Permission denied (1100)")
        await new Promise((resolve) => setImmediate(resolve))
        await assert.rejects(call("view_screen"), /the browser ended \(Permission denied \(1100\)\)/)
        await call("open_page", { page: "http://localhost:1/" })
        assert.equal(contexts.length, 2)
        await browser.delete()
    })

    it("decides about each certificate by its own address, wherever the page came from", async () => {
        const { call, contexts, browser } = session()
        await call("open_page", { page: "https://localhost:1/" })
        const { security, decided } = contexts[0]!
        const failing = (eventId: string, requestURL: string) =>
            security.emit("Security.certificateError", {
                eventId,
                requestURL,
                errorType: "net::ERR_CERT_AUTHORITY_INVALID",
            })
        failing("own", "https://localhost:1/")
        failing("linked", "https://example.com/sign-in")
        assert.deepEqual(decided, { own: "continue", linked: "cancel" })
        assert.match(await call("read_screen_output"), /example\.com\/sign-in: its certificate/)
        await browser.delete()
    })

    it("shows a popup until it closes, and a crashed page as ended", async () => {
        const { call, contexts, browser } = session()
        await call("open_page", { page: "http://localhost:1/shop" })
        const context = contexts[0]!
        const popup = await context.newPage()
        popup.address = "http://localhost:1/signin"
        assert.match(await call("view_screen"), /signin/)
        popup.emit("close")
        assert.match(await call("view_screen"), /shop/)
        context.open[0]!.emit("pageerror", new Error("boom"))
        context.open[0]!.emit("crash")
        assert.match(await call("read_screen_output"), /It has ended[^]*boom[^]*crashed/)
        await call("open_page", { page: "http://localhost:1/again" })
        assert.match(await call("read_screen_output"), /It's running/)
        await browser.delete()
    })
})
