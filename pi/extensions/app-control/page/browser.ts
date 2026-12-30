/**
 * The session's own browser. It starts when a page is opened and closes when the agent's run ends. Its profile is empty at
 * first and the session's alone; what its pages keep (cookies and storage) stays in this process's memory for the session's
 * next browser, and goes with it.
 */

import * as fs from "node:fs/promises"
import * as os from "node:os"
import * as path from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

import type { BrowserContext, BrowserContextOptions } from "playwright-core"

import type { BrowserProgress } from "../../__lib/agent.js"
import { PageApp, type Size } from "./app.js"
import type { RunningBrowser, StartBrowser } from "./connection.js"

type Kept = Exclude<BrowserContextOptions["storageState"], string | undefined>

interface Running {
    browser: RunningBrowser
    context: BrowserContext
    app: PageApp
}

type Life = { kind: "closed" } | { kind: "running"; running: Running }

/** How long reading what the pages keep may hold up the browser's end, in milliseconds. */
const KEEPING = 3000

export class SessionBrowser {
    private life: Life = { kind: "closed" }
    private last: Promise<unknown> = Promise.resolve()
    private kept: Kept | undefined
    private folder: string | undefined

    /** `lost` hears that the browser ended without being asked to, and why. */
    constructor(
        private readonly start: StartBrowser,
        private readonly lost: (why: string) => void = () => {},
    ) {}

    /** One change of its life at a time. */
    private inTurn<T>(change: () => Promise<T>): Promise<T> {
        const turn = this.last.then(change, change)
        this.last = turn.catch(() => undefined)
        return turn
    }

    /** The page there is, or a new browser's, at `size`. */
    page(
        size: Size,
        onProgress: (progress: BrowserProgress) => void,
        signal?: AbortSignal,
    ): Promise<{ app: PageApp; fresh: boolean }> {
        return this.inTurn(async () => {
            const life = this.life
            switch (life.kind) {
                case "running":
                    return { app: life.running.app, fresh: false }
                case "closed":
                    break
            }
            const browser = await this.start(onProgress, signal)
            try {
                const context = await browser.context({
                    viewport: size,
                    deviceScaleFactor: 2,
                    ...(this.kept ? { storageState: this.kept } : {}),
                })
                this.folder ??= await fs.mkdtemp(path.join(await fs.realpath(os.tmpdir()), "piton-pages-"))
                const app = new PageApp(context, this.folder, size, browser.gated, () => this.close())
                const running: Running = { browser, context, app }
                this.life = { kind: "running", running }
                void browser.ended.then((why) => {
                    if (this.life.kind !== "running" || this.life.running !== running) return
                    this.life = { kind: "closed" }
                    this.lost(why ?? "it was closed")
                })
                return { app, fresh: true }
            } catch (error) {
                await browser.close()
                throw error
            }
        })
    }

    /** Closes it; what its pages keep stays for the next one. */
    close(): Promise<void> {
        return this.inTurn(async () => {
            const life = this.life
            switch (life.kind) {
                case "closed":
                    return
                case "running":
                    break
            }
            this.life = { kind: "closed" }
            const { browser, context } = life.running
            const late = sleep(KEEPING, undefined, { ref: false })
            const kept = context.storageState({ indexedDB: true }).catch(() => undefined)
            this.kept = (await Promise.race([kept, late])) ?? this.kept
            await browser.close()
        })
    }

    /** Closes it for good, with what it kept and its pictures. */
    async delete(): Promise<void> {
        await this.close()
        this.kept = undefined
        if (this.folder) await fs.rm(this.folder, { recursive: true, force: true })
        this.folder = undefined
    }
}
