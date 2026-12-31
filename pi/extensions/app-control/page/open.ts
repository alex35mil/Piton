/** The tools only pages have: opening one, going back and forward in it, and its size. */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { type Static, Type } from "typebox"

import type { BrowserProgress } from "../../__lib/agent.js"
import type { OpenApps } from "../app.js"
import { look } from "../tools.js"
import { addressOf } from "./address.js"
import { PAGE, PageApp, type Size } from "./app.js"
import type { SessionBrowser } from "./browser.js"

export const PAGE_TOOLS = ["open_page", "navigate_page", "resize_page"] as const

/** The Review Panel's own (`PreviewSize` in PitonKit), so a page is seen here as the user sees it there. */
const SIZES = {
    wide: { width: 1440, height: 900 },
    tablet: { width: 820, height: 1180 },
    mobile: { width: 390, height: 844 },
} satisfies Record<string, Size>

const side = () => Type.Integer({ minimum: 200, maximum: 4000 })
const size = (description: string) =>
    Type.Union(
        [Type.Enum(["wide", "tablet", "mobile"], { type: "string" }), Type.Object({ width: side(), height: side() })],
        { description },
    )

type SizeParameter = Static<ReturnType<typeof size>>

const sizeOf = (size: SizeParameter): Size => (typeof size === "string" ? SIZES[size] : size)

const megabytes = (bytes: number) => Math.round(bytes / 1_000_000)

export function progressText(progress: BrowserProgress): string {
    switch (progress.kind) {
        case "looking":
            return "Looking for the browser's current version"
        case "downloading":
            return `Downloading the browser, once for this Mac: ${megabytes(progress.received)} of ${megabytes(progress.total)} MB`
        case "unpacking":
            return "Unpacking the browser"
    }
}

export function registerPageTools(
    pi: Pick<ExtensionAPI, "registerTool">,
    apps: OpenApps,
    browser: SessionBrowser,
): void {
    /** The open page, once what's done to it is over. */
    const onPage = (action: (page: PageApp) => Promise<void>, signal: AbortSignal | undefined) => {
        const open = apps.get(PAGE)
        return open.inTurn(async () => {
            if (!(open.app instanceof PageApp)) throw new Error("No page is open")
            await action(open.app)
            return look(open, signal)
        })
    }

    pi.registerTool({
        name: "open_page",
        label: "open page",
        description:
            "Open a web page in a browser of your own, in the background, to see it, control it, and read its console and network errors with the screen tools (view_screen and the others). For what you build: a dev server's address, or an HTML file, such as a mockup before you show it. With a page open it goes to the new one. The browser starts empty, without the user's logins, and closes when your run ends; cookies and storage last for the session. The first time on a Mac it's downloaded.",
        parameters: Type.Object({
            page: Type.String({
                minLength: 1,
                description: "An address with its http:// or https://, or an HTML file's path",
            }),
            size: Type.Optional(
                size(
                    "The window's size: wide (1440×900, the default), tablet (820×1180), mobile (390×844), or your own",
                ),
            ),
        }),
        async execute(_id, params, signal, onUpdate, ctx) {
            const address = await addressOf(params.page, ctx.cwd)
            const wanted = params.size === undefined ? undefined : sizeOf(params.size)
            const { app, fresh } = await browser.page(
                wanted ?? SIZES.wide,
                (progress) =>
                    onUpdate?.({ content: [{ type: "text", text: progressText(progress) }], details: undefined }),
                signal,
            )
            const open = fresh ? apps.opened(app) : apps.get(PAGE)
            return open.inTurn(async () => {
                const { note } = await app.goTo(address, signal)
                if (wanted && !fresh) await app.resize(wanted, signal)
                return look(open, signal, note)
            })
        },
    })

    pi.registerTool({
        name: "navigate_page",
        label: "navigate page",
        description: "Go back or forward in the open page's history, or load it again.",
        parameters: Type.Object({
            go: Type.Enum(["back", "forward", "reload"], { type: "string" }),
        }),
        execute: (_id, params, signal) => onPage((page) => page.navigate(params.go, signal), signal),
    })

    pi.registerTool({
        name: "resize_page",
        label: "resize page",
        description: "Change the open page's window size, as for another device.",
        parameters: Type.Object({
            size: size("wide (1440×900), tablet (820×1180), mobile (390×844), or your own"),
        }),
        execute: (_id, params, signal) => onPage((page) => page.resize(sizeOf(params.size), signal), signal),
    })
}
