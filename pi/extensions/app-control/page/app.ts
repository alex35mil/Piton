/**
 * A web page, as the tools control it. It's given the browser's context and knows nothing of who started the browser, so the
 * Mac app's own can bring a page to the same tools later.
 */

import * as fs from "node:fs/promises"
import * as path from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

import type { BrowserContext, ElementHandle, Frame, Page, Request } from "playwright-core"

import type { ControlledApp, Direction, Output, Picture, Shown } from "../app.js"
import { AppLines } from "../lines.js"
import type { Point } from "../target.js"
import { type Address, isThisMac } from "./address.js"
import { readPage } from "./elements.js"
import { difference } from "./picture.js"

export const PAGE = "page"

/** How long a page may take to be there, and then to load the rest, in milliseconds. */
const THERE = 30_000
const LOADED = 10_000
/** How long a page that goes elsewhere may take until it can be read. */
const READ = 10_000
/** The full-size pictures kept for the agent to read. */
const PICTURES = 20

export interface Size {
    width: number
    height: number
}

const cut = (text: string, limit = 200) => (text.length > limit ? `${text.slice(0, limit - 1)}…` : text)

/** Rejects once `signal` aborts; what it waited for goes on, as a browser can't be told to stop. */
function orAborted<T>(waited: Promise<T>, signal?: AbortSignal): Promise<T> {
    if (!signal) return waited
    signal.throwIfAborted()
    return new Promise((resolve, reject) => {
        const abort = () => reject(signal.reason)
        signal.addEventListener("abort", abort, { once: true })
        waited.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort))
    })
}

/** What Playwright said, without its own call log. */
const saying = (error: unknown) => (error instanceof Error ? error.message : String(error)).split("\n")[0]!

/** What became of going to an address. */
export interface Arrival {
    /** Said to the agent before what the page shows. */
    note?: string
}

export class PageApp implements ControlledApp {
    readonly name = PAGE
    readonly on = "page"
    private readonly printed = new AppLines()
    /** The open pages, the newest last: a popup is over the page that opened it. */
    private readonly pages: Page[] = []
    private readonly crashed = new WeakSet<Page>()
    /** When each page's certificates are decided about here. */
    private readonly checking = new WeakMap<Page, Promise<void>>()
    /** The addresses refused for their certificate, which Chromium says only as given up. */
    private readonly untrusted = new Set<string>()
    /** What a file's page asked for that a mockup in the Review Panel doesn't get, while it opens. */
    private beyond: Set<string> | undefined
    private heading = ""
    private taken = 0

    /** `folder` is where its pictures go. `gated`: a filtered network's gate is between it and the web. */
    constructor(
        private readonly context: BrowserContext,
        private readonly folder: string,
        private size: Size,
        private readonly gated: boolean,
        private readonly closing: () => Promise<void>,
    ) {
        context.on("page", (page) => this.follow(page))
        for (const page of context.pages()) this.follow(page)
        context.on("request", (request) => this.asked(request))
    }

    get title(): string {
        return `${this.heading || "A page"} (${this.size.width}×${this.size.height})`
    }

    private get page(): Page {
        const page = this.pages.at(-1)
        if (!page) throw new Error("The page is closed: open one with open_page")
        return page
    }

    private asked(request: Request): void {
        const url = request.url()
        if (this.beyond && !request.isNavigationRequest() && !/^(data|blob|about):/.test(url)) this.beyond.add(url)
    }

    /** Takes a page in, and what it says from now on. */
    private follow(page: Page): void {
        if (this.pages.length > 0) this.printed.add(`[page] opened another page, which is the one shown now`)
        this.pages.push(page)
        this.checking.set(page, this.checkCertificates(page))
        page.on("close", () => {
            const at = this.pages.indexOf(page)
            if (at >= 0) this.pages.splice(at, 1)
            if (this.pages.length > 0) this.printed.add("[page] it closed: the one before is shown again")
        })
        page.on("crash", () => {
            this.crashed.add(page)
            this.printed.add("[page] the page crashed")
        })
        page.on("console", (message) => {
            // Chromium's own word for what's told below, with why.
            if (message.type() === "error" && message.text().startsWith("Failed to load resource:")) return
            const { url, lineNumber } = message.location()
            const from = url ? ` (${cut(url)}:${lineNumber + 1})` : ""
            this.printed.add(`[${message.type()}] ${message.text()}${from}`)
        })
        page.on("pageerror", (error) => this.printed.add(`[uncaught] ${error.stack ?? error.message}`))
        page.on("requestfailed", (request) => {
            const why = request.failure()?.errorText ?? "failed"
            // The page itself gave it up, by going elsewhere or stopping it.
            if (why === "net::ERR_ABORTED") return
            const gate =
                this.gated && why === "net::ERR_TUNNEL_CONNECTION_FAILED" ? " (this session's network refused it)" : ""
            this.printed.add(`[network] ${request.method()} ${cut(request.url())}: ${why}${gate}`)
        })
        page.on("response", (response) => {
            if (response.status() >= 400)
                this.printed.add(
                    `[network] ${response.request().method()} ${cut(response.url())}: ${response.status()}`,
                )
        })
        page.on("dialog", (dialog) => {
            // Leaving is what the agent asked for; anything else gets the answer that changes nothing.
            const leaving = dialog.type() === "beforeunload"
            if (!leaving) this.printed.add(`[dialog] ${dialog.type()} "${cut(dialog.message())}": Piton dismissed it`)
            void (leaving ? dialog.accept() : dialog.dismiss()).catch(() => {})
        })
        page.on("download", (download) => {
            this.printed.add(`[download] ${cut(download.suggestedFilename())}: Piton canceled it`)
            void download.cancel().catch(() => {})
        })
        page.on("filechooser", () => this.printed.add("[page] it asked for a file, which can't be chosen here"))
    }

    /** Goes to `address`, in the page that's shown; in a new one when that crashed or none is open. */
    async goTo(address: Address, signal?: AbortSignal): Promise<Arrival> {
        const last = this.pages.at(-1)
        const page = last && !this.crashed.has(last) ? last : await orAborted(this.context.newPage(), signal)
        if (last && last !== page) await last.close().catch(() => {})
        this.beyond = address.kind === "file" ? new Set() : undefined
        await this.checking.get(page)
        this.untrusted.clear()
        let status: number | undefined
        try {
            const opened = page.goto(address.url, { waitUntil: "domcontentloaded", timeout: THERE })
            status = (await orAborted(opened, signal))?.status()
        } catch (error) {
            signal?.throwIfAborted()
            const why = this.untrusted.has(address.url)
                ? "its certificate isn't trusted"
                : saying(error).replace(/^page\.goto: /, "")
            throw new Error(`${address.url} doesn't open: ${why}`)
        }
        const loaded = await this.loaded(signal)
        const beyond = [...(this.beyond ?? [])]
        this.beyond = undefined
        const notes = [
            status !== undefined && status >= 400 ? `The server answered ${status}.` : "",
            loaded ? "" : "It's still loading.",
            beyond.length > 0
                ? `It loads what isn't in the file (${beyond
                      .slice(0, 3)
                      .map((url) => cut(url, 100))
                      .join(
                          ", ",
                      )}${beyond.length > 3 ? `, and ${beyond.length - 3} more` : ""}): the Review Panel shows a mockup without any of that.`
                : "",
        ].filter(Boolean)
        return notes.length > 0 ? { note: notes.join(" ") } : {}
    }

    /** Takes any certificate for a server on this Mac, and only for that: a dev server signs its own. */
    private async checkCertificates(page: Page): Promise<void> {
        try {
            const session = await this.context.newCDPSession(page)
            session.on("Security.certificateError", ({ eventId, errorType, requestURL }) => {
                const trusted = isThisMac(requestURL)
                if (!trusted) {
                    this.untrusted.add(requestURL)
                    this.printed.add(`[network] ${cut(requestURL)}: its certificate isn't trusted (${errorType})`)
                }
                const action = trusted ? "continue" : "cancel"
                void session.send("Security.handleCertificateError", { eventId, action }).catch(() => {})
            })
            await session.send("Security.enable")
            await session.send("Security.setOverrideCertificateErrors", { override: true })
        } catch {
            // The page is gone; or Chromium decides by itself, which trusts less.
        }
    }

    /** Waits until everything the page asked for is there; false when that takes long. */
    private loaded(signal?: AbortSignal): Promise<boolean> {
        const loaded = this.page.waitForLoadState("load", { timeout: LOADED })
        return orAborted(
            loaded.then(
                () => true,
                () => false,
            ),
            signal,
        )
    }

    async navigate(go: "back" | "forward" | "reload", signal?: AbortSignal): Promise<void> {
        const { page } = this
        const options = { waitUntil: "domcontentloaded", timeout: THERE } as const
        const before = page.url()
        const none = () => new Error(`There's no page to go ${go} to`)
        switch (go) {
            case "back":
                await orAborted(page.goBack(options), signal)
                // A new page starts empty, before the first address.
                if (page.url() === "about:blank") {
                    await orAborted(page.goForward(options), signal)
                    throw none()
                }
                break
            case "forward":
                await orAborted(page.goForward(options), signal)
                break
            case "reload":
                await orAborted(page.reload(options), signal)
        }
        if (go !== "reload" && page.url() === before) throw none()
        await this.loaded(signal)
    }

    async resize(size: Size, signal?: AbortSignal): Promise<void> {
        await orAborted(this.page.setViewportSize(size), signal)
        this.size = size
    }

    async shown(signal?: AbortSignal): Promise<Shown> {
        for (const end = Date.now() + READ; ; await sleep(100, undefined, { signal })) {
            const { page } = this
            if (this.crashed.has(page))
                return {
                    screen: this.size,
                    origin: { x: 0, y: 0 },
                    listing: { kind: "unavailable", why: "the page crashed" },
                }
            try {
                const shown = await orAborted(readPage(page), signal)
                const title = cut((await page.title()).replace(/\s+/g, " ").trim(), 80)
                this.heading = title ? `"${title.replaceAll('"', "'")}" at ${cut(page.url())}` : cut(page.url())
                return shown
            } catch (error) {
                signal?.throwIfAborted()
                // It goes elsewhere just now: the next page is read.
                if (Date.now() > end) throw new Error(`The page can't be read: ${saying(error)}`)
            }
        }
    }

    async picture(signal?: AbortSignal): Promise<Picture> {
        const { page } = this
        if (this.crashed.has(page)) throw new Error("The page crashed: open it again with open_page")
        await fs.mkdir(this.folder, { recursive: true })
        const file = (number: number) => path.join(this.folder, `${number}.png`)
        await fs.rm(file(++this.taken - PICTURES), { force: true })
        const to = file(this.taken)
        const [small] = await orAborted(
            Promise.all([page.screenshot({ scale: "css" }), page.screenshot({ scale: "device", path: to })]),
            signal,
        )
        return { data: small.toString("base64"), file: to }
    }

    async difference(before: Picture, after: Picture): Promise<number> {
        return difference(Buffer.from(before.data, "base64"), Buffer.from(after.data, "base64"))
    }

    async press(at: Point, { times, hold }: { times: number; hold: number }, signal?: AbortSignal): Promise<void> {
        await orAborted(this.page.mouse.click(at.x, at.y, { clickCount: times, delay: hold * 1000 }), signal)
    }

    async drag(from: Point, to: Point, hold: number, signal?: AbortSignal): Promise<void> {
        const { mouse } = this.page
        await orAborted(mouse.move(from.x, from.y), signal)
        await mouse.down()
        try {
            await sleep(hold * 1000, undefined, { signal })
            const steps = Math.max(Math.round(Math.hypot(to.x - from.x, to.y - from.y) / 10), 5)
            await orAborted(mouse.move(to.x, to.y, { steps }), signal)
        } finally {
            await mouse.up()
        }
    }

    async scroll(at: Point, direction: Direction, distance: number, signal?: AbortSignal): Promise<void> {
        const { mouse } = this.page
        await orAborted(mouse.move(at.x, at.y), signal)
        const [x, y] = { up: [0, -1], down: [0, 1], left: [-1, 0], right: [1, 0] }[direction] as [number, number]
        await orAborted(mouse.wheel(x * distance, y * distance), signal)
    }

    async type(text: string, signal?: AbortSignal): Promise<void> {
        const dropdown = await orAborted(this.dropdown(), signal)
        if (!dropdown) return orAborted(this.page.keyboard.type(text.replaceAll(/\r\n?/g, "\n")), signal)
        // Its list is the system's own, which a browser with no window doesn't draw: the option is chosen by its name.
        const chosen = dropdown.selectOption({ label: text.trim() }, { timeout: 1000 })
        await orAborted(chosen, signal).catch(() => {
            signal?.throwIfAborted()
            throw new Error(`The dropdown has no option ${JSON.stringify(text.trim())}: its value lists them`)
        })
    }

    /** The dropdown that has the focus, in whichever frame. */
    private async dropdown(): Promise<ElementHandle | undefined> {
        for (let frame: Frame | null = this.page.mainFrame(); frame; ) {
            const focused = (await frame.evaluateHandle("document.activeElement")).asElement() as ElementHandle | null
            const tag = await focused?.evaluate((element) => element.nodeName)
            if (tag === "SELECT") return focused!
            frame = tag === "IFRAME" ? await focused!.contentFrame() : null
        }
        return undefined
    }

    state(): "running" | "ended" {
        const page = this.pages.at(-1)
        return page && !this.crashed.has(page) ? "running" : "ended"
    }

    output(which: "new" | "all"): Output {
        return this.printed.take(which)
    }

    close(): Promise<void> {
        return this.closing()
    }
}
