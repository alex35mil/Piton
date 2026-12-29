/** What `open_page` may be given: a web address, or an HTML file. */

import * as fs from "node:fs/promises"
import * as path from "node:path"
import { fileURLToPath, pathToFileURL } from "node:url"

export type Address = { kind: "web"; url: string } | { kind: "file"; url: string; path: string }

/** Whether `host` is this Mac by its name: a dev server's certificate is its own there. */
export function isThisMac(url: string): boolean {
    const { hostname } = new URL(url)
    return (
        hostname === "localhost" ||
        hostname.endsWith(".localhost") ||
        hostname === "[::1]" ||
        /^127(\.\d+){3}$/.test(hostname)
    )
}

/** `page` as an address. Throws what's wrong with it. */
export async function addressOf(page: string, cwd: string): Promise<Address> {
    const url = /^[a-z][a-z0-9+.-]*:\/\//i.test(page) && URL.canParse(page) ? new URL(page) : undefined
    switch (url?.protocol) {
        case "http:":
        case "https:":
            return { kind: "web", url: url.href }
        case "file:":
        case undefined:
            break
        default:
            throw new Error(
                `${url!.protocol}// can't be opened: give an http, https, or file address, or a file's path`,
            )
    }
    const file = url ? fileURLToPath(url) : path.resolve(cwd, page)
    const stat = await fs.stat(file).catch(() => undefined)
    if (!stat?.isFile())
        throw new Error(
            url ? `There's no file ${file}` : `There's no file ${page}. A web address starts with http:// or https://`,
        )
    const there = pathToFileURL(file)
    if (url) {
        there.search = url.search
        there.hash = url.hash
    }
    return { kind: "file", url: there.href, path: file }
}
