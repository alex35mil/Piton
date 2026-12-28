/** The daemon's browser, as a connection Playwright drives. */

import type { BrowserContext, BrowserContextOptions, ConnectOverCDPTransport } from "playwright-core"

import { type BrowserConnection, type BrowserProgress, type Channel, openBrowser } from "../../__lib/agent.js"

/** What a session's browser is driven through; a test gives its own. */
export interface RunningBrowser {
    /** A new, empty profile. */
    context(options: BrowserContextOptions): Promise<BrowserContext>
    /** Whether a filtered network's gate is between it and the web. */
    gated: boolean
    close(): Promise<void>
    /** Why it ended by itself; undefined when it was closed. */
    ended: Promise<string | undefined>
}

export type StartBrowser = (
    onProgress: (progress: BrowserProgress) => void,
    signal?: AbortSignal,
) => Promise<RunningBrowser>

/** How long the browser may take to answer first, in milliseconds. */
const ANSWERS = 30_000

/** What's never sent to the gate, which refuses this Mac's own addresses: the session's port rules decide about them. */
const THIS_MAC = "localhost,*.localhost,127.0.0.1,[::1]"

function transport(connection: BrowserConnection): ConnectOverCDPTransport {
    const transport: ConnectOverCDPTransport = {
        send: (message) => connection.send(JSON.stringify(message)),
        close: () => connection.close(),
    }
    connection.listen((message) => transport.onmessage?.(JSON.parse(message) as object))
    void connection.ended.then((why) => transport.onclose?.(why))
    return transport
}

/** Starts the browser of the session `channel` is of. */
export function starting(channel: Channel): StartBrowser {
    return async (onProgress, signal) => {
        switch (channel.kind) {
            case "noSession":
                throw new Error("Web pages need Piton's daemon, which has the browser: this pi wasn't started by it")
            case "session":
                break
        }
        const connection = await openBrowser(channel, onProgress, signal)
        try {
            const { chromium } = await import("playwright-core")
            const why = connection.ended.then((why) => Promise.reject(new Error(why ?? "it was closed")))
            why.catch(() => {})
            const connected = chromium.connectOverCDP(transport(connection), { timeout: ANSWERS })
            connected.catch(() => {})
            const browser = await Promise.race([connected, why])
            const { proxy } = connection
            return {
                context: (options) =>
                    browser.newContext({ ...options, ...(proxy ? { proxy: { ...proxy, bypass: THIS_MAC } } : {}) }),
                gated: proxy !== undefined,
                close: async () => connection.close(),
                ended: connection.ended,
            }
        } catch (error) {
            connection.close()
            signal?.throwIfAborted()
            throw new Error(`The browser doesn't start: ${error instanceof Error ? error.message : String(error)}`)
        }
    }
}
