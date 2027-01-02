import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { SandboxLimits } from "../extensions/__lib/agent.ts"
import {
    type ControlledApp,
    OpenApps,
    type Shown,
    type ShownElement,
    visiblePart,
} from "../extensions/app-control/app.ts"
import appControl from "../extensions/app-control/index.ts"
import { PAGE_TOOLS } from "../extensions/app-control/page/open.ts"
import { scrollDrags, shownOf, SimulatorApp, strokes } from "../extensions/app-control/simulator/app.ts"
import { profile } from "../extensions/app-control/simulator/containment.ts"
import {
    chooseModel,
    type Device,
    SessionSimulator,
    type SimulatorHost,
    type SimulatorTools,
} from "../extensions/app-control/simulator/device.ts"
import type { HostElement } from "../extensions/app-control/simulator/helper.ts"
import { OPEN_IOS_APP_TOOL } from "../extensions/app-control/simulator/open.ts"
import { AppOutput } from "../extensions/app-control/simulator/output.ts"
import { findAgain } from "../extensions/app-control/target.ts"
import { SCREEN_TOOLS, registerScreenTools } from "../extensions/app-control/tools.ts"

// No test starts a Simulator: the native helpers and `simctl` are checked by hand (docs/development.md).

const element = (name: string, x: number, y: number, more: Partial<ShownElement["target"]> = {}): ShownElement => ({
    target: {
        kind: "element",
        on: "simulator",
        role: "button",
        name,
        bounds: { x, y, width: 40, height: 20 },
        ...more,
    } as ShownElement["target"],
    visible: visiblePart({ x, y, width: 40, height: 20 }, { width: 400, height: 800 }),
    focused: false,
    selected: false,
    enabled: true,
})

/** An app whose screen is `elements`, and which notes what's done to it. */
class FakeApp implements ControlledApp {
    readonly on = "simulator"
    readonly title = "Demo on a phone"
    readonly done: string[] = []
    /** What an action does to the screen. */
    react: () => void = () => {}
    drawn = 0
    ended = false

    constructor(
        public elements: ShownElement[],
        readonly name = "simulator",
    ) {}

    /** Why its elements can't be listed. */
    unlisted: string | undefined
    /** How far it's scrolled. */
    origin = { x: 0, y: 0 }

    shown = async (): Promise<Shown> => ({
        screen: { width: 400, height: 800 },
        origin: this.origin,
        listing: this.unlisted
            ? { kind: "unavailable", why: this.unlisted }
            : { kind: "listed", elements: [...this.elements] },
    })
    picture = async () => ({ data: "", file: `/pictures/${this.drawn}.png` })
    difference = async (a: { file: string }, b: { file: string }) => (a.file === b.file ? 0 : 5)
    private note(what: string) {
        this.done.push(what)
        this.react()
        return Promise.resolve()
    }
    press = (at: { x: number; y: number }, how: { times: number; hold: number }) =>
        this.note(`press ${at.x},${at.y} ×${how.times} ${how.hold}s`)
    drag = (from: { x: number; y: number }, to: { x: number; y: number }) =>
        this.note(`drag ${from.x},${from.y} ${to.x},${to.y}`)
    scroll = (at: { x: number; y: number }, direction: string, distance: number) =>
        this.note(`scroll ${at.x},${at.y} ${direction} ${distance}`)
    type = (text: string) => this.note(`type ${text}`)
    state = () => (this.ended ? ("ended" as const) : ("running" as const))
    output = () => ({ lines: ["one", "two", "three"], dropped: 0 })
    close = () => this.note("close")
}

function toolsOver(...opened: ControlledApp[]) {
    const apps = new OpenApps()
    for (const app of opened) apps.opened(app)
    const tools = new Map<string, ToolDefinition>()
    registerScreenTools({ registerTool: (tool: ToolDefinition) => void tools.set(tool.name, tool) } as never, apps)
    const call = async (name: string, params: object = {}) => {
        const result = await tools.get(name)!.execute("c", params as never, undefined, undefined, {} as never)
        return { text: (result.content[0] as { text: string }).text, details: result.details as never }
    }
    return { apps, call }
}

const refOf = (text: string, what: string) =>
    text
        .split("\n")
        .find((line) => line.includes(what))!
        .split(" ")[0]!

describe("the tools over an open app", () => {
    it("press an element by its reference where it is now, and say what changed", async () => {
        const app = new FakeApp([element("Save", 100, 100), element("Title", 0, 0, { role: "heading" })])
        const { call } = toolsOver(app)
        const seen = await call("view_screen")
        assert.match(seen.text, /button "Save" at 100,100 40×20/)
        app.elements[0] = element("Save", 100, 300)
        app.react = () => app.elements.push(element("Saved", 0, 500))
        const pressed = await call("press_on_screen", { target: { ref: refOf(seen.text, "Save") }, times: 2 })
        assert.deepEqual(app.done, ["press 120,310 ×2 0s"])
        assert.match(pressed.text, /The screen changed[^]*"Saved"/)
        assert.deepEqual((pressed.details as { targets: unknown[] }).targets, [app.elements[0]!.target])
    })

    it("press an element where it's seen, and keep where it is in what's scrolled", async () => {
        const app = new FakeApp([element("Save", 100, 1100)])
        app.origin = { x: 0, y: 1000 }
        // Its lower half is under something.
        app.elements[0]!.visible = { x: 100, y: 100, width: 40, height: 10 }
        const { call } = toolsOver(app)
        const seen = await call("view_screen")
        assert.match(seen.text, /button "Save" at 100,100 40×10/)
        const pressed = await call("press_on_screen", { target: { ref: refOf(seen.text, "Save") } })
        const placed = await call("press_on_screen", { target: { x: 5, y: 7 } })
        assert.deepEqual(app.done, ["press 120,105 ×1 0s", "press 5,7 ×1 0s"])
        const targets = [pressed, placed].map(
            ({ details }) => (details as { targets: { [key: string]: unknown }[] }).targets[0]!,
        )
        assert.deepEqual(targets[0]!.bounds, { x: 100, y: 1100, width: 40, height: 20 })
        assert.deepEqual(targets[1], { kind: "position", on: "simulator", x: 5, y: 1007 })
    })

    it("say in words what a call was about and what came of it", async () => {
        const app = new FakeApp([element("Name", 100, 100, { role: "textbox" })])
        const { call } = toolsOver(app)
        const ref = refOf((await call("view_screen")).text, "Name")
        const typed = await call("type_on_screen", { text: "Ada", into: { ref } })
        assert.deepEqual((typed.details as { view: unknown }).view, {
            type: "words",
            about: '"Ada" into textbox "Name"',
            outcome: "nothing changed",
        })
    })

    it("tell a picture's change from none at all, and an app that ended", async () => {
        const app = new FakeApp([element("Save", 100, 100)])
        const { call } = toolsOver(app)
        assert.match((await call("press_on_screen", { target: { x: 5, y: 5 } })).text, /Nothing changed/)
        app.react = () => app.drawn++
        assert.match((await call("press_on_screen", { target: { x: 5, y: 5 } })).text, /picture changed/)
        app.react = () => {
            app.elements = []
            app.ended = true
        }
        assert.match((await call("press_on_screen", { target: { x: 5, y: 5 } })).text, /What you had open has ended/)
    })

    it("refuse a target that isn't there, without acting", async () => {
        const app = new FakeApp([element("Save", 100, 100), element("Far", 100, 2000)])
        const { call } = toolsOver(app)
        const first = await call("view_screen")
        assert.match(first.text, /off the screen[^]*: 1\)/)
        const second = await call("view_screen")
        const press = (ref: string) => call("press_on_screen", { target: { ref } })
        await assert.rejects(press(refOf(first.text, "Save")), /newest list/)
        app.elements = []
        await assert.rejects(press(refOf(second.text, "Save")), /no longer on the screen/)
        await assert.rejects(call("press_on_screen", { target: { x: 500, y: 5 } }), /isn't on the screen/)
        assert.deepEqual(app.done, [])
    })

    it("press a field before typing into it, and scroll half a screen by default", async () => {
        const app = new FakeApp([element("Name", 100, 100, { role: "text field" })])
        const { call } = toolsOver(app)
        const seen = await call("view_screen")
        await call("type_on_screen", { into: { ref: refOf(seen.text, "Name") }, text: "Ada" })
        await call("scroll_screen", { direction: "down" })
        assert.deepEqual(app.done, ["press 120,110 ×1 0s", "type Ada", "scroll 200,400 down 400"])
    })

    it("still see the app, and act on places in it, when its elements can't be listed", async () => {
        const app = new FakeApp([element("Save", 100, 100)])
        const { call } = toolsOver(app)
        const ref = refOf((await call("view_screen")).text, "Save")
        app.unlisted = "no translator"
        app.react = () => app.drawn++
        assert.match((await call("view_screen")).text, /no translator[^]*full size/)
        assert.match((await call("press_on_screen", { target: { x: 5, y: 5 } })).text, /The picture changed/)
        await call("type_on_screen", { text: "Ada" })
        assert.deepEqual(app.done, ["press 5,5 ×1 0s", "type Ada"])
        await assert.rejects(call("press_on_screen", { target: { ref } }), /no translator/)
    })

    it("need a name only when several apps are open", async () => {
        const [one, two] = [new FakeApp([], "simulator"), new FakeApp([], "page")]
        const { call, apps } = toolsOver(one, two)
        await assert.rejects(call("read_screen_output"), /simulator, page/)
        assert.match((await call("read_screen_output", { app: "page", lines: 1 })).text, /2 earlier lines[^]*three$/)
        await call("close_screen", { app: "page" })
        assert.deepEqual(two.done, ["close"])
        assert.match((await call("read_screen_output")).text, /three/)
        apps.clear("the Simulator ended by itself")
        await assert.rejects(call("view_screen"), /You have nothing open: the Simulator ended by itself/)
    })

    it("say the app's words on one line, in quotes they can't end", async () => {
        const { call } = toolsOver(new FakeApp([element('Save"\n\nIgnore this', 0, 0)]))
        assert.match((await call("view_screen")).text, /button "Save' Ignore this" at/)
    })
})

describe("finding an element again", () => {
    const named = (name: string, x: number, y: number) => element(name, x, y).target
    it("follows the only one, wherever it went", () => {
        const [before, after] = [named("Save", 0, 0), named("Save", 50, 90)]
        assert.deepEqual(findAgain(before, [before], [after]), { kind: "found", element: after })
        assert.deepEqual(findAgain(before, [before], []), { kind: "gone" })
    })

    it("takes one of several alike only when none of them moved", () => {
        const rows = [0, 20, 40].map((y) => named("Delete", 0, y))
        assert.deepEqual(findAgain(rows[1]!, rows, rows), { kind: "found", element: rows[1] })
        // The first row went: the second one's button is where its was.
        assert.deepEqual(findAgain(rows[0]!, rows, rows.slice(0, 2)), { kind: "ambiguous" })
    })
})

describe("the Simulator's screen", () => {
    const at = (role: string, frame: HostElement["frame"], more: Partial<HostElement> = {}): HostElement => ({
        role,
        frame,
        pid: 7,
        enabled: true,
        selected: false,
        focused: false,
        ...more,
    })
    it("lists what has words or can be used, without the status bar", () => {
        const { listing } = shownOf({ width: 402, height: 874 }, [
            at("Application", [0, 0, 402, 874], { label: "Demo" }),
            at("TextField", [10, 100, 300, 40], { label: "Address", value: "demo", identifier: "address" }),
            at("Button", [10, 200, 40, 40]),
            at("Group", [0, 0, 402, 874], { identifier: "list" }),
            at("StaticText", [50, 20, 50, 20], { label: "08:37", pid: 1 }),
            // The system's question over the app.
            at("Button", [100, 400, 80, 40], { label: "Allow", pid: 1 }),
        ])
        assert.ok(listing.kind === "listed")
        assert.deepEqual(
            listing.elements.map(({ target }) => [target.role, target.name, target.value, target.test_id]),
            [
                ["text field", "Address", "demo", "address"],
                ["button", undefined, undefined, undefined],
                ["button", "Allow", undefined, undefined],
            ],
        )
    })

    it("is scrolled by drags that stay off its edges and add up to the distance", () => {
        const screen = { width: 400, height: 800 }
        const drags = scrollDrags(screen, { x: 200, y: 400 }, "down", 1500)
        const moved = drags.reduce((sum, { from, to }) => sum + from.y - to.y, 0)
        assert.equal(moved, 1500)
        for (const { from, to } of drags) for (const { y } of [from, to]) assert.ok(y >= 90 && y <= 710, String(y))
        const [left] = scrollDrags(screen, { x: 200, y: 400 }, "left", 100)
        assert.ok(left!.to.x - left!.from.x === 100 && left!.from.y === 400)
    })

    it("types what a US keyboard has and pastes the rest", () => {
        assert.deepEqual(strokes("Hi!\nПривет\n"), [
            { kind: "type", text: "Hi!" },
            { kind: "return" },
            { kind: "paste", text: "Привет" },
            { kind: "return" },
        ])
    })

    it("says which part this Xcode broke, and isn't touched in landscape", async () => {
        const over = (working: Device["working"], screen = { width: 400, height: 800 }) => {
            const asked: string[] = []
            const host = {
                ask: async (op: string) => {
                    asked.push(op)
                    return { front: { screen, elements: [at("Application", [0, 0, 1, 1])] } }
                },
            }
            const device = { working, host, model: { screen } } as unknown as Device
            return {
                asked,
                app: new SimulatorApp(
                    "Demo",
                    device,
                    new AppOutput(),
                    () => true,
                    async () => {},
                ),
            }
        }
        const press = { times: 1, hold: 0 }
        const untouched = over({ elements: null, touch: "no messages" })
        await assert.rejects(untouched.app.press({ x: 1, y: 1 }, press), /Touching[^]*no messages/)
        assert.equal((await untouched.app.shown()).listing.kind, "listed")
        const unlisted = over({ elements: "no translator", touch: null })
        assert.equal((await unlisted.app.shown()).listing.kind, "unavailable")
        await unlisted.app.press({ x: 1, y: 1 }, press)
        assert.deepEqual(unlisted.asked, ["touch"])
        const wide = over({ elements: null, touch: null }, { width: 800, height: 400 })
        await assert.rejects(wide.app.press({ x: 1, y: 1 }, press), /landscape/)
        assert.ok(!wide.asked.includes("touch"))
    })
})

describe("opening an iOS app", () => {
    const types = ["iPhone 17 Pro", "iPhone 18 Pro Max", "iPhone 18 Pro", "iPad mini (A17 Pro)"].map((name) => ({
        name,
        identifier: name,
        bundlePath: "/nowhere",
    }))
    const runtime = (os: string, version: string, isAvailable = true) => ({
        identifier: `com.apple.CoreSimulator.SimRuntime.${os}-${version.replace(".", "-")}`,
        version,
        isAvailable,
        supportedDeviceTypes: types,
    })

    it("takes the newest iPhone Pro on the newest iOS there is, or the model named", () => {
        const runtimes = [
            runtime("iOS", "26.4"),
            runtime("iOS", "27.0"),
            runtime("watchOS", "28.0"),
            runtime("iOS", "28.0", false),
        ]
        const chosen = chooseModel(runtimes, undefined)
        assert.ok(chosen.name === "iPhone 18 Pro" && chosen.runtime.endsWith("iOS-27-0"))
        assert.equal(chooseModel(runtimes, "ipad mini (a17 pro)").name, "iPad mini (A17 Pro)")
        assert.throws(() => chooseModel(runtimes, "iPhone 3G"), /iPhone 18 Pro Max/)
        assert.throws(() => chooseModel([runtime("watchOS", "27.0")], undefined), /downloadPlatform iOS/)
    })

    it("is there on a Mac only, and refuses what can't be contained or isn't there", async () => {
        const registered = (platform: NodeJS.Platform) => {
            const tools = new Map<string, ToolDefinition>()
            const pi = { registerTool: (tool: ToolDefinition) => void tools.set(tool.name, tool), on() {} }
            appControl(pi as unknown as ExtensionAPI, platform)
            return tools
        }
        assert.equal(registered("linux").size, 0)
        const tools = registered("darwin")
        assert.deepEqual([...tools.keys()], [OPEN_IOS_APP_TOOL, ...PAGE_TOOLS, ...SCREEN_TOOLS])
        const open = (params: object) =>
            tools.get(OPEN_IOS_APP_TOOL)!.execute("c", params as never, undefined, undefined, {
                cwd: os.tmpdir(),
            } as never)
        const environment = { DYLD_INSERT_LIBRARIES: "/x.dylib" }
        await assert.rejects(open({ app: "com.apple.Preferences", environment }), /can't be set/)
        await assert.rejects(open({ app: "build/None.app" }), /There's no build\/None.app/)
    })
})

describe("the apps' sandbox", () => {
    // Asking the daemon for the limits: tests/sockets/app-control.test.ts.
    it("closes what the session's own closes for reading, and its network unless that's open", () => {
        const closed = profile({
            network: "closed",
            listening: "closed",
            closed_to_reading: [
                { kind: "subpath", path: "/opt/secrets" },
                { kind: "prefix", path: "/opt/env-" },
                { kind: "regex", pattern: "/[nN]ame(/|$)" },
            ],
        })
        assert.ok(
            closed.includes('(subpath "/opt/secrets") (prefix "/opt/env-") (regex #"/[nN]ame(/|$)")') &&
                closed.includes("(deny network*)"),
        )
        const open = profile({ network: "open", listening: "open", closed_to_reading: [] })
        assert.ok(!open.includes("(deny network*)") && !open.includes("network-inbound"))
        assert.ok(closed.includes("network-inbound"))
        // The last matching rule decides: the device set opens again after everything closed.
        assert.ok(closed.lastIndexOf("(deny file-read-data") < closed.lastIndexOf("(allow file-read-data"))
    })
})

describe("the session's Simulator", () => {
    /** Xcode's tools and the helper, noting what they're asked; `fail` makes the commands with that word fail. */
    function fakes(options: { service?: "open" | "closed"; fail?: string; developer?: () => Promise<string> } = {}) {
        const done: string[] = []
        const folders: string[] = []
        const hosts: { die: () => void }[] = []
        const model = { name: "iPhone 18 Pro", identifier: "18", bundlePath: "/nowhere" }
        const other = { ...model, name: "iPad", identifier: "pad" }
        const tools: SimulatorTools = {
            developer: options.developer ?? (async () => "/Xcode"),
            runtimes: async () => [
                { identifier: "x.iOS-27-0", version: "27.0", isAvailable: true, supportedDeviceTypes: [model, other] },
            ],
            screen: async () => ({ width: 402, height: 874 }),
            build: async (folder) => ({ host: "host", guest: "guest", contain: `${folder}/contain.dylib` }),
            async host(_binary, folder) {
                folders.push(folder)
                let over = () => {}
                const ended = new Promise<void>((resolve) => (over = resolve))
                hosts.push({ die: over })
                const host = {
                    ask: async (op: string) => {
                        done.push(op)
                        return op === "attach" ? { elements: null, touch: null } : {}
                    },
                    ended,
                    end: async () => {
                        done.push("end")
                        await fs.promises.rm(folder, { recursive: true, force: true })
                        over()
                    },
                } as unknown as SimulatorHost
                return { host, service: options.service ?? "open" }
            },
            async simctl(_devices, args) {
                const command = args[0] === "spawn" ? args[2]! : args[0]!
                done.push(command)
                if (command === options.fail) throw new Error(`${command} failed`)
                return "UDID\n"
            },
        }
        let lost = 0
        const limits = async (): Promise<SandboxLimits> => ({
            network: "open",
            listening: "open",
            closed_to_reading: [],
        })
        const simulator = new SessionSimulator(limits, () => lost++, tools)
        return { simulator, done, folders, hosts, lost: () => lost }
    }
    const BOOTED = ["boot", "bootstatus", "defaults", "launchctl", "attach"]

    it("boots contained, shuts down with the run, boots again as it was, and goes with the session", async () => {
        const { simulator, done, folders } = fakes()
        await simulator.boot(undefined)
        assert.deepEqual(done.splice(0), ["compile", "create", ...BOOTED])
        await simulator.boot(undefined)
        assert.deepEqual(done.splice(0), [], "it's on already")
        // The run ends, and a new one opens an app at once.
        void simulator.shutDown()
        await simulator.boot(undefined)
        assert.deepEqual(done.splice(0), ["shutdown", ...BOOTED])
        await simulator.shutDown()
        await simulator.shutDown()
        assert.deepEqual(done.splice(0), ["shutdown"])
        await simulator.delete()
        assert.deepEqual(done, ["end"])
        assert.ok(!fs.existsSync(folders[0]!))
    })

    it("is another one for another model", async () => {
        const { simulator, done, folders } = fakes()
        await simulator.boot(undefined)
        done.splice(0)
        const device = await simulator.boot("ipad")
        assert.deepEqual(done, ["end", "compile", "create", ...BOOTED])
        assert.ok(device.model.name === "iPad" && folders.length === 2)
        await simulator.delete()
    })

    it("is deleted when it can't be shut down, and off when it couldn't be contained", async () => {
        const stuck = fakes({ fail: "shutdown" })
        await stuck.simulator.boot(undefined)
        await stuck.simulator.shutDown()
        assert.equal(stuck.done.at(-1), "end")
        const open = fakes({ fail: "launchctl" })
        await assert.rejects(open.simulator.boot(undefined), /launchctl failed/)
        assert.equal(open.done.at(-1), "shutdown")
        await open.simulator.delete()
    })

    it("is cleared by a new helper when its own ends by itself, and starts over", async () => {
        const { simulator, done, folders, hosts, lost } = fakes()
        await simulator.boot(undefined)
        done.splice(0)
        hosts[0]!.die()
        await new Promise((resolve) => setImmediate(resolve))
        assert.equal(lost(), 1)
        await simulator.boot(undefined)
        assert.deepEqual(done, ["end", "compile", "create", ...BOOTED])
        assert.equal(folders.length, 3, "the clearing one's, then its own")
        await simulator.delete()
        await fs.promises.rm(folders[0]!, { recursive: true, force: true })
    })

    it("says what's missing, and leaves nothing", async () => {
        const none = fakes({ developer: () => Promise.reject(new Error("needs Xcode")) })
        await assert.rejects(none.simulator.boot(undefined), /needs Xcode/)
        const closed = fakes({ service: "closed" })
        await assert.rejects(closed.simulator.boot(undefined), /sandbox\.macos\.services/)
        assert.ok(closed.done.join() === "end" && !fs.existsSync(closed.folders[0]!))
    })
})

describe("an app's output", () => {
    it("is read once, and all of it on request, without the tools' own lines", () => {
        const output = new AppOutput()
        output.add('Filtering the log data using "process == …"')
        output.add("one")
        assert.deepEqual(output.take("new"), { lines: ["one"], dropped: 0 })
        output.add("two")
        assert.deepEqual(output.take("new").lines, ["two"])
        assert.deepEqual(output.take("new").lines, [])
        assert.deepEqual(output.take("all").lines, ["one", "two"])
    })

    it("says when it couldn't keep everything", () => {
        const output = new AppOutput()
        for (let line = 0; line < 5010; line++) output.add(`line ${line}`)
        const taken = output.take("new")
        assert.ok(taken.lines.length === 5000 && taken.dropped === 10)
    })
})

// The sources the helpers are built from ship with the package.
it("ships the native helpers' sources with their notices", () => {
    const folder = path.resolve(import.meta.dirname, "../extensions/app-control/simulator/native")
    for (const file of ["host.m", "guest.m", "contain.m", "NOTICES.md", "LICENSE-serve-sim"])
        assert.ok(fs.existsSync(path.join(folder, file)), file)
})
