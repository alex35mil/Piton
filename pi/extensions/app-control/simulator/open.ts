/** `open_ios_app`: the agent opens an iOS app in the session's own Simulator. */

import * as fs from "node:fs/promises"
import * as path from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import type { OpenApps } from "../app.js"
import { look } from "../tools.js"
import { SimulatorApp } from "./app.js"
import type { Device, SessionSimulator } from "./device.js"
import { run } from "./helper.js"
import { AppOutput } from "./output.js"

export const OPEN_IOS_APP_TOOL = "open_ios_app"

/** The variables that load Piton's containment: an app opened with others would run without it. */
const LOADER = /^DYLD_/

/** An app's `Info.plist`, as far as it's read. */
interface AppInfo {
    CFBundleIdentifier?: string
    CFBundleExecutable?: string
    CFBundleDisplayName?: string
    CFBundleName?: string
    CFBundleSupportedPlatforms?: string[]
}

async function infoOf(
    app: string,
    signal?: AbortSignal,
): Promise<Required<Pick<AppInfo, "CFBundleIdentifier" | "CFBundleExecutable">> & AppInfo> {
    const plist = path.join(app, "Info.plist")
    const info = await run("/usr/bin/plutil", ["-convert", "json", "-o", "-", plist], { signal }).then(
        (json) => JSON.parse(json) as AppInfo,
        () => {
            signal?.throwIfAborted()
            throw new Error(`${app} isn't an iOS app: it has no Info.plist that can be read`)
        },
    )
    const { CFBundleIdentifier, CFBundleExecutable } = info
    if (!CFBundleIdentifier || !CFBundleExecutable)
        throw new Error(`${app} has no bundle ID or executable in its Info.plist`)
    return { ...info, CFBundleIdentifier, CFBundleExecutable }
}

/** The bundle ID of what the agent named, installed on `device`. */
async function installed(device: Device, app: string, cwd: string, signal?: AbortSignal) {
    if (!app.includes("/") && !app.endsWith(".app")) {
        const container = await device.simctl(["get_app_container", device.udid, app, "app"], { signal }).catch(() => {
            signal?.throwIfAborted()
            throw new Error(`The Simulator has no app ${app}: give the path of the .app to install`)
        })
        return infoOf(container.trim(), signal)
    }
    const file = path.resolve(cwd, app)
    const info = await infoOf(file, signal)
    if (!info.CFBundleSupportedPlatforms?.includes("iPhoneSimulator"))
        throw new Error(
            `${app} isn't built for the iOS Simulator: build it with \`-destination 'generic/platform=iOS Simulator'\``,
        )
    await device.simctl(["install", device.udid, file], { signal })
    return info
}

/** The app's process, once it has started. */
async function processOf(device: Device, id: string, signal?: AbortSignal): Promise<number | undefined> {
    const jobs = await device.simctl(["spawn", device.udid, "launchctl", "list"], { signal })
    const job = jobs.split("\n").find((job) => /^\d/.test(job) && job.includes(`UIKitApplication:${id}[`))
    return job === undefined ? undefined : Number.parseInt(job, 10)
}

interface Opening {
    app: string
    arguments?: string[]
    environment?: Record<string, string>
    url?: string
}

/** Starts the app, again when it runs, and follows what it prints and logs. */
async function start(
    device: Device,
    opening: Opening,
    cwd: string,
    simulator: SessionSimulator,
    output: AppOutput,
    signal?: AbortSignal,
): Promise<SimulatorApp> {
    const info = await installed(device, opening.app, cwd, signal)
    const id = info.CFBundleIdentifier
    try {
        // `log` runs in no sandbox, the apps' either.
        const uncontained = { ...process.env, SIMCTL_CHILD_DYLD_INSERT_LIBRARIES: "" }
        const log = ["log", "stream", "--style", "compact", "--level", "debug"]
        await new Promise<void>((resolve) => {
            // It says what it filters by once it follows.
            const following = output.follow(
                device.command([
                    "spawn",
                    device.udid,
                    ...log,
                    "--predicate",
                    AppOutput.logged(info.CFBundleExecutable),
                ]),
                uncontained,
                (line) => {
                    if (line.startsWith("Timestamp")) resolve()
                    return true
                },
            )
            following.on("close", () => resolve())
            setTimeout(resolve, 3000).unref()
        })
        const environment = Object.entries(opening.environment ?? {}).map(([name, value]) => [
            `SIMCTL_CHILD_${name}`,
            value,
        ])
        // It fails when the app isn't running.
        await device.simctl(["terminate", device.udid, id], { signal }).catch(() => signal?.throwIfAborted())
        let running = true
        // It stays as long as the app runs, and doesn't say when that has begun.
        output
            .follow(
                device.command(["launch", "--console-pty", device.udid, id, ...(opening.arguments ?? [])]),
                { ...process.env, ...Object.fromEntries(environment) },
                // simctl's own, once the app has ended.
                (line) => !line.startsWith(`${id}: `),
            )
            .on("close", () => (running = false))
        const endedAtOnce = () => {
            const said = output.take("all").lines.join("\n")
            return new Error(`${id} ended as it started${said ? `:\n${said}` : ""}`)
        }
        let pid: number | undefined
        while ((pid = await processOf(device, id, signal)) === undefined) {
            if (!running) throw endedAtOnce()
            await sleep(100, undefined, { signal })
        }
        const name = info.CFBundleDisplayName || info.CFBundleName || id
        const title = `${name} on ${device.model.name}`
        const app = new SimulatorApp(
            title,
            device,
            output,
            () => running,
            () => simulator.shutDown(),
        )
        await app.inFront(pid, signal)
        if (!running) throw endedAtOnce()
        if (opening.url) await device.simctl(["openurl", device.udid, opening.url], { signal })
        return app
    } catch (error) {
        output.end()
        throw error
    }
}

export function registerOpenIosAppTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    apps: OpenApps,
    simulator: SessionSimulator,
): void {
    let last: Promise<unknown> = Promise.resolve()
    let output = new AppOutput()
    pi.registerTool({
        name: OPEN_IOS_APP_TOOL,
        label: "open iOS app",
        description:
            "Open an iOS app in a Simulator of your own, to see it, control it, and read its output with the screen tools (view_screen and the others). Use this instead of scripts with simctl, and never the user's Simulators. The first time takes half a minute; opening again starts the app over, with its data. The Simulator shuts down when your run ends. The app can't read the Mac's files: bundle what it needs.",
        parameters: Type.Object({
            app: Type.String({
                minLength: 1,
                description:
                    "Path of an .app built for the Simulator, installed first, or the bundle ID of one that's there (com.apple.Preferences)",
            }),
            arguments: Type.Optional(Type.Array(Type.String(), { description: "Its launch arguments" })),
            environment: Type.Optional(
                Type.Record(Type.String(), Type.String(), { description: "Its environment variables" }),
            ),
            url: Type.Optional(Type.String({ description: "A link to open in it once it runs" })),
            device: Type.Optional(
                Type.String({ description: "A model, like iPad Pro 11-inch (M5). Default: the newest iPhone Pro" }),
            ),
        }),
        execute(_id, params, signal, _onUpdate, ctx) {
            const opening = async () => {
                for (const name of Object.keys(params.environment ?? {}))
                    if (LOADER.test(name)) throw new Error(`${name} can't be set: Piton's own keeps the app contained`)
                if (/[/]|\.app$/.test(params.app))
                    await fs.access(path.resolve(ctx.cwd, params.app)).catch(() => {
                        throw new Error(`There's no ${params.app}: build the app for the Simulator first`)
                    })
                const device = await simulator.boot(params.device, signal)
                output.end()
                output = new AppOutput()
                const open = apps.opened(await start(device, params, ctx.cwd, simulator, output, signal))
                return await open.inTurn(() => look(open, signal))
            }
            const turn = last.then(opening, opening)
            last = turn.catch(() => undefined)
            return turn
        },
    })
}
