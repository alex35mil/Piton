/**
 * The session's own Simulator: one device in a device set of its own, which no other session's or the user's commands name.
 * It boots when an app is opened, shuts down when the agent's run ends, and is deleted with the session. Its helper
 * (`native/host.m`) deletes it when pi ends without saying so.
 */

import * as fs from "node:fs/promises"
import * as os from "node:os"
import * as path from "node:path"

import type { SandboxLimits } from "../../__lib/agent.js"
import { profile } from "./containment.js"
import { buildHelpers, type Helpers, Host, run, type RunOptions } from "./helper.js"

/** A model of device, with the iOS it runs. */
export interface Model {
    name: string
    identifier: string
    runtime: string
    /** Its screen upright, in points. */
    screen: { width: number; height: number }
}

/** `simctl list runtimes --json`'s, as far as it's read. */
export interface Runtime {
    identifier: string
    platform?: string
    version: string
    isAvailable: boolean
    supportedDeviceTypes: { name: string; identifier: string; bundlePath: string }[]
}

/** A model as the runtimes list it, with where its description is. */
type ListedModel = Omit<Model, "screen"> & { bundlePath: string }

const byVersion = (a: string, b: string) => a.localeCompare(b, "en", { numeric: true })

/** The model called `name`, or the newest iPhone Pro, on the newest iOS there is. */
export function chooseModel(runtimes: Runtime[], name: string | undefined): ListedModel {
    const newest = runtimes
        .filter((runtime) => runtime.isAvailable && runtime.identifier.includes(".iOS-"))
        .sort((a, b) => byVersion(a.version, b.version))
        .at(-1)
    if (!newest) {
        throw new Error(
            "Xcode has no iOS Simulator yet. The user can download one: `xcodebuild -downloadPlatform iOS` (several GB)",
        )
    }
    const types = newest.supportedDeviceTypes
    const type =
        name === undefined
            ? (types
                  .filter(({ name }) => /^iPhone \d+ Pro$/.test(name))
                  .sort((a, b) => byVersion(a.name, b.name))
                  .at(-1) ?? types[0])
            : types.find((type) => type.name.toLowerCase() === name.trim().toLowerCase())
    if (!type) {
        throw new Error(`No device model ${JSON.stringify(name)}. There's ${types.map(({ name }) => name).join(", ")}`)
    }
    return { ...type, runtime: newest.identifier }
}

/** What a session's Simulator is made and changed with: Xcode's tools and the helpers. A test gives its own. */
export interface SimulatorTools {
    /** The active Xcode's developer folder. Throws when there's none. */
    developer(signal?: AbortSignal): Promise<string>
    runtimes(signal?: AbortSignal): Promise<Runtime[]>
    screen(model: { bundlePath: string }, signal?: AbortSignal): Promise<Model["screen"]>
    build(folder: string, signal?: AbortSignal): Promise<Helpers>
    host(
        binary: string,
        folder: string,
        developer: string,
    ): Promise<{ host: SimulatorHost; service: "open" | "closed" }>
    simctl(devices: string, args: string[], options?: RunOptions): Promise<string>
}

/** The helper that owns the Simulator's folder. */
export type SimulatorHost = Pick<Host, "ask" | "ended" | "end">

const XCODE: SimulatorTools = {
    developer: xcode,
    async runtimes(signal) {
        const listed = await run("/usr/bin/xcrun", ["simctl", "list", "runtimes", "--json"], { signal })
        return (JSON.parse(listed) as { runtimes: Runtime[] }).runtimes
    },
    async screen({ bundlePath }, signal) {
        const file = path.join(bundlePath, "Contents/Resources/capabilities.plist")
        const read = JSON.parse(await run("/usr/bin/plutil", ["-convert", "json", "-o", "-", file], { signal })) as {
            capabilities?: object
        }
        const { displays } = (read.capabilities ?? read) as {
            displays: { width: number; height: number; scale: number }[]
        }
        const { width, height, scale } = displays[0]!
        return { width: width / scale, height: height / scale }
    },
    build: buildHelpers,
    host: Host.start,
    simctl,
}

/** What a session's Simulator is made with, once and for all its boots. */
interface Made {
    folder: string
    devices: string
    pictures: string
    /** How many pictures were taken. */
    taken: number
    helpers: Helpers
    host: SimulatorHost
    model: Model
    udid: string
}

/** What works with this Xcode: why not, or null. */
interface Working {
    elements: string | null
    touch: string | null
}

type Life = { kind: "none" } | { kind: "down"; made: Made } | { kind: "up"; made: Made; device: Device }

/** The booted Simulator. */
export class Device {
    constructor(
        private readonly made: Made,
        readonly working: Working,
        private readonly tools: SimulatorTools,
    ) {}

    get host(): SimulatorHost {
        return this.made.host
    }
    get model(): Model {
        return this.made.model
    }
    get udid(): string {
        return this.made.udid
    }
    /** A new picture's file, out of its apps' reach. The last twenty stay for the agent to read. */
    async nextPicture(): Promise<string> {
        const { made } = this
        const file = (number: number) => path.join(made.pictures, `${number}.png`)
        await fs.rm(file(++made.taken - 20), { force: true })
        return file(made.taken)
    }
    /** The file of the picture that's shown to the agent, which each new one replaces. */
    get shownPicture(): string {
        return path.join(this.made.pictures, "shown.png")
    }
    get keyboard(): string {
        return this.made.helpers.guest
    }

    simctl(args: string[], options?: RunOptions): Promise<string> {
        return this.tools.simctl(this.made.devices, args, options)
    }
    /** The command and arguments of a `simctl` that goes on running. */
    command(args: string[]): [string, string[]] {
        return ["/usr/bin/xcrun", ["simctl", "--set", this.made.devices, ...args]]
    }
}

function simctl(devices: string, args: string[], options?: RunOptions): Promise<string> {
    return run("/usr/bin/xcrun", ["simctl", "--set", devices, ...args], options)
}

export class SessionSimulator {
    private life: Life = { kind: "none" }
    private last: Promise<unknown> = Promise.resolve()

    /** `lost` hears that the Simulator went without being asked to: its helper ended. */
    constructor(
        private readonly limits: () => Promise<SandboxLimits>,
        private readonly lost: () => void = () => {},
        private readonly tools: SimulatorTools = XCODE,
    ) {}

    /** One change of its life at a time. */
    private inTurn<T>(change: () => Promise<T>): Promise<T> {
        const turn = this.last.then(change, change)
        this.last = turn.catch(() => undefined)
        return turn
    }

    /** The Simulator, booted, as the model called `model`; without a name, as it is or the default one. */
    boot(model: string | undefined, signal?: AbortSignal): Promise<Device> {
        return this.inTurn(async () => {
            const developer = await this.tools.developer(signal)
            const runtimes = await this.tools.runtimes(signal)
            const life = this.life
            switch (life.kind) {
                case "none":
                    return await this.start(await this.make(chooseModel(runtimes, model), developer, signal), signal)
                case "down":
                case "up": {
                    const wanted = model === undefined ? undefined : chooseModel(runtimes, model)
                    if (wanted === undefined || wanted.identifier === life.made.model.identifier)
                        return life.kind === "up" ? life.device : await this.start(life.made, signal)
                    await this.remove()
                    return await this.start(await this.make(wanted, developer, signal), signal)
                }
            }
        })
    }

    private async make(listed: ListedModel, developer: string, signal?: AbortSignal): Promise<Made> {
        const parent = path.join(await fs.realpath(os.tmpdir()), "piton-simulators")
        await fs.mkdir(parent, { recursive: true })
        const folder = await fs.mkdtemp(path.join(parent, "session-"))
        const [devices, tools, pictures] = ["devices", "tools", "pictures"].map((name) => path.join(folder, name)) as [
            string,
            string,
            string,
        ]
        let host: SimulatorHost | undefined
        try {
            const { name, identifier, runtime } = listed
            const model: Model = { name, identifier, runtime, screen: await this.tools.screen(listed, signal) }
            await Promise.all([devices, tools, pictures].map((path) => fs.mkdir(path)))
            const helpers = await this.tools.build(tools, signal)
            const started = await this.tools.host(helpers.host, folder, developer)
            host = started.host
            switch (started.service) {
                case "open":
                    break
                case "closed":
                    throw new Error(
                        'This session\'s sandbox closes the Simulator. The user can open it with `"com.apple.CoreSimulator.*" = "allow"` in `[sandbox.macos.services]`, for sessions started after that',
                    )
            }
            const source = profile(await this.limits())
            await host.ask("compile", { source, parameters: { DEVICES: devices }, to: path.join(tools, "app.profile") })
            const udid = await this.tools.simctl(devices, ["create", name, identifier, runtime], { signal })
            const made: Made = { folder, devices, pictures, taken: 0, helpers, host, model, udid: udid.trim() }
            this.life = { kind: "down", made }
            void host.ended.then(() => this.helperEnded(made))
            return made
        } catch (error) {
            if (host) await host.end()
            await fs.rm(folder, { recursive: true, force: true })
            throw error
        }
    }

    private async start(made: Made, signal?: AbortSignal): Promise<Device> {
        const { devices, udid, helpers, host } = made
        const { simctl } = this.tools
        try {
            await simctl(devices, ["boot", udid], { signal })
            await simctl(devices, ["bootstatus", udid], { signal })
            const inside = (args: string[]) => simctl(devices, ["spawn", udid, ...args], { signal })
            // The on-screen keyboard's first use otherwise shows a lesson in its place.
            const lesson = ["com.apple.keyboard.preferences", "DidShowContinuousPathIntroduction", "-bool", "true"]
            await inside(["defaults", "write", ...lesson])
            // For every app started from now on, by whatever starts it. Set for the boot itself, the Simulator hangs.
            await inside(["launchctl", "setenv", "DYLD_INSERT_LIBRARIES", helpers.contain])
            const device = new Device(made, await host.ask("attach", { udid }), this.tools)
            this.life = { kind: "up", made, device }
            return device
        } catch (error) {
            await simctl(devices, ["shutdown", udid]).catch(() => {})
            throw error
        }
    }

    /** Shuts it down; its app and data stay for the next boot. */
    shutDown(): Promise<void> {
        return this.inTurn(async () => {
            if (this.life.kind !== "up") return
            const { made, device } = this.life
            this.life = { kind: "down", made }
            // When it can't be, it's deleted: it never stays on.
            await device.simctl(["shutdown", made.udid]).catch(() => this.remove())
        })
    }

    /** Deletes it. */
    delete(): Promise<void> {
        return this.inTurn(() => this.remove())
    }

    private async remove(): Promise<void> {
        const life = this.life
        this.life = { kind: "none" }
        switch (life.kind) {
            case "none":
                return
            case "down":
            case "up":
                return life.made.host.end()
        }
    }

    private helperEnded(made: Made): void {
        const life = this.life
        if (life.kind === "none" || life.made !== made) return
        this.life = { kind: "none" }
        this.lost()
        // Another one finds the folder unowned at its start, and deletes what's in it.
        void this.inTurn(async () => {
            const parent = path.dirname(made.folder)
            const folder = await fs.mkdtemp(path.join(parent, "clearing-"))
            const { host } = await this.tools.host(made.helpers.host, folder, await this.tools.developer())
            await host.end()
        }).catch(() => {})
    }
}

/** The active Xcode's developer folder. Throws when there's none. */
async function xcode(signal?: AbortSignal): Promise<string> {
    try {
        const developer = (await run("/usr/bin/xcode-select", ["-p"], { signal })).trim()
        await run("/usr/bin/xcrun", ["--find", "simctl"], { signal })
        return developer
    } catch {
        signal?.throwIfAborted()
        throw new Error(
            "The iOS Simulator needs Xcode, and this Mac has none selected. The user installs it, then runs `sudo xcode-select -s /Applications/Xcode.app`",
        )
    }
}
