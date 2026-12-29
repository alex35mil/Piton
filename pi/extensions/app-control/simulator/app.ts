/** An app in the session's Simulator, as the tools control it. */

import * as fs from "node:fs/promises"
import { setTimeout as sleep } from "node:timers/promises"

import {
    type ControlledApp,
    type Direction,
    type Output,
    type Picture,
    type Shown,
    type ShownElement,
    visiblePart,
} from "../app.js"
import type { Bounds, ElementTarget, Point } from "../target.js"
import type { Device } from "./device.js"
import { type HostElement, LineProcess } from "./helper.js"
import type { AppOutput } from "./output.js"

export const SIMULATOR = "simulator"

/** The status bar's height at most, in points: its clock changes by itself. */
const STATUS_BAR = 60
/** Room at a scroll's ends, so it doesn't start or end on the system's edges. */
const EDGE = 90
/** How long an app may take to be in front, in milliseconds. */
const START = 8000
/** Its targets are measured from its screen's corner. */
const ORIGIN: Point = { x: 0, y: 0 }
/** A finger's moves, in milliseconds apart. */
const MOVE = 8

/** Roles whose elements an agent acts on, so they're listed without words too. */
const CONTROLS = new Set(["button", "check box", "radio button", "link", "slider", "text area", "text field", "switch"])

/** `TextField` as words. */
const words = (role: string) => role.replace(/(?<=[a-z])(?=[A-Z])/g, " ").toLowerCase()

/** What `host.m` listed, as the tools list it: without the status bar, and without what has no words and no use. */
export function shownOf(screen: Shown["screen"], elements: HostElement[]): Shown {
    const front = elements[0]?.pid
    const shown = elements.flatMap((element): ShownElement[] => {
        const [x, y, width, height] = element.frame
        const bounds: Bounds = { x, y, width, height }
        if (element.role === "Application" || width <= 0 || height <= 0) return []
        if (element.pid !== front && y + height <= STATUS_BAR) return []
        const role = words(element.role) || "element"
        if (!element.label && !element.value && (!element.identifier || role === "group") && !CONTROLS.has(role))
            return []
        const target: ElementTarget = {
            kind: "element",
            on: "simulator",
            role: role === "generic element" ? "element" : role,
            ...(element.label ? { name: element.label } : {}),
            ...(element.value && element.value !== element.label ? { value: element.value } : {}),
            ...(element.identifier ? { test_id: element.identifier } : {}),
            bounds,
        }
        const { focused, selected, enabled } = element
        return [{ target, visible: visiblePart(bounds, screen), focused, selected, enabled }]
    })
    return { screen, origin: ORIGIN, listing: { kind: "listed", elements: shown } }
}

/** The fingers' drags that scroll `distance` toward `direction`, around `at`, each within the screen. */
export function scrollDrags(
    screen: Shown["screen"],
    at: Point,
    direction: Direction,
    distance: number,
): { from: Point; to: Point }[] {
    const vertical = direction === "up" || direction === "down"
    const length = vertical ? screen.height : screen.width
    const edge = Math.min(EDGE, length / 5)
    const middle = Math.min(Math.max(vertical ? at.y : at.x, edge), length - edge)
    const longest = length - 2 * edge
    // The finger goes the other way than what's looked for.
    const sign = direction === "down" || direction === "right" ? -1 : 1
    const drags: { from: Point; to: Point }[] = []
    for (let left = distance; left > 0; left -= longest) {
        const part = Math.min(left, longest)
        const low = Math.min(Math.max(middle - part / 2, edge), length - edge - part)
        const [start, end] = sign < 0 ? [low + part, low] : [low, low + part]
        const place = (along: number) => (vertical ? { x: at.x, y: along } : { x: along, y: at.y })
        drags.push({ from: place(start), to: place(end) })
    }
    return drags
}

/** How `text` goes in, line by line: a US keyboard's characters are typed, a line with others is pasted. */
export function strokes(text: string): ({ kind: "type" | "paste"; text: string } | { kind: "return" })[] {
    return text
        .split(/\r\n|\r|\n/)
        .flatMap((line, index) => [
            ...(index > 0 ? [{ kind: "return" as const }] : []),
            ...(line === ""
                ? []
                : [{ kind: /^[ -~]+$/.test(line) ? ("type" as const) : ("paste" as const), text: line }]),
        ])
}

const brokenText = (what: string, why: string) =>
    `${what} doesn't work with this Xcode (${why}): Piton uses parts of it that Apple changes, and needs an update`

export class SimulatorApp implements ControlledApp {
    readonly name = SIMULATOR
    readonly on = "simulator"
    /** As its elements last said it; the model's until then. */
    private screen: Shown["screen"]

    constructor(
        readonly title: string,
        private readonly device: Device,
        private readonly printed: AppOutput,
        private readonly running: () => boolean,
        private readonly shutDown: () => Promise<void>,
    ) {
        this.screen = device.model.screen
    }

    async shown(signal?: AbortSignal): Promise<Shown> {
        const { elements: broken } = this.device.working
        if (broken !== null)
            return {
                screen: this.screen,
                origin: ORIGIN,
                listing: { kind: "unavailable", why: brokenText("Listing them", broken) },
            }
        const { screen, elements } = await this.listed(signal)
        this.screen = screen
        return shownOf(screen, elements)
    }

    /** What the helper lists, once something is in front: between two apps nothing is, or something with no size. */
    private async listed(signal?: AbortSignal) {
        for (const end = Date.now() + START; ; await sleep(200, undefined, { signal })) {
            signal?.throwIfAborted()
            const { front } = await this.device.host.ask("elements", {})
            if (front && front.screen.width > 0) return front
            if (Date.now() > end) throw new Error("Nothing is on the Simulator's screen")
        }
    }

    /** Waits until `pid` is in front; something of the system's may stay there, such as a question. */
    async inFront(pid: number, signal?: AbortSignal): Promise<void> {
        if (this.device.working.elements !== null) return
        for (
            const end = Date.now() + START;
            Date.now() < end && this.running();
            await sleep(200, undefined, { signal })
        )
            if ((await this.listed(signal)).elements[0]?.pid === pid) return
    }

    async picture(signal?: AbortSignal): Promise<Picture> {
        const file = await this.device.nextPicture()
        await this.device.simctl(["io", this.device.udid, "screenshot", file], { signal })
        const small = this.device.shownPicture
        const width = Math.round(this.screen.width)
        await this.device.host.ask("scale", { from: file, to: small, width })
        return { data: await fs.readFile(small, "base64"), file }
    }

    async difference(before: Picture, after: Picture): Promise<number> {
        const top = STATUS_BAR / this.screen.height
        return (await this.device.host.ask("difference", { a: before.file, b: after.file, top })).perMille
    }

    /** One finger along `places`, each with the milliseconds to stay there. */
    private async touch(places: { at: Point; stay: number }[], signal?: AbortSignal): Promise<void> {
        signal?.throwIfAborted()
        const { touch: broken } = this.device.working
        if (broken !== null) throw new Error(brokenText("Touching the screen", broken))
        const { width, height } = this.screen
        if (width > height)
            throw new Error("The screen is in landscape, where Piton can't touch yet: turn the app to portrait")
        await this.device.host.ask("touch", {
            path: places.map(({ at, stay }) => [at.x / width, at.y / height, stay]),
        })
    }

    async press(at: Point, { times, hold }: { times: number; hold: number }, signal?: AbortSignal): Promise<void> {
        for (let press = 0; press < times; press++) {
            if (press > 0) await sleep(80, undefined, { signal })
            await this.touch([{ at, stay: Math.max(hold * 1000, 60) }], signal)
        }
    }

    async drag(from: Point, to: Point, hold: number, signal?: AbortSignal): Promise<void> {
        const steps = Math.max(Math.round(Math.hypot(to.x - from.x, to.y - from.y) / 6), 10)
        const along = Array.from({ length: steps }, (_, step) => {
            const part = (step + 1) / steps
            return { at: { x: from.x + (to.x - from.x) * part, y: from.y + (to.y - from.y) * part }, stay: MOVE }
        })
        // It rests at the end, so what it moved doesn't go on by itself.
        along.at(-1)!.stay = 200
        await this.touch([{ at: from, stay: Math.max(hold * 1000, 50) }, ...along], signal)
    }

    async scroll(at: Point, direction: Direction, distance: number, signal?: AbortSignal): Promise<void> {
        for (const { from, to } of scrollDrags(this.screen, at, direction, distance))
            await this.drag(from, to, 0, signal)
    }

    async type(text: string, signal?: AbortSignal): Promise<void> {
        signal?.throwIfAborted()
        const { device } = this
        // Its keyboard is there only while it types: while one is, iOS hides the on-screen one.
        const keyboard = new LineProcess(
            "Piton's keyboard for the Simulator",
            ...device.command(["spawn", device.udid, device.keyboard]),
        )
        const stop = () => keyboard.end()
        signal?.addEventListener("abort", stop)
        try {
            const ready = await keyboard.next()
            if (ready !== "ready") throw new Error(brokenText("Typing", "the Simulator takes no keyboard"))
            const send = async (line: string) => {
                signal?.throwIfAborted()
                if ((await keyboard.ask(line)) !== "ok") throw new Error(brokenText("Typing", "a key wasn't taken"))
            }
            for (const stroke of strokes(text)) {
                switch (stroke.kind) {
                    case "type":
                        await send(`type ${stroke.text}`)
                        break
                    case "return":
                        await send("return")
                        break
                    case "paste":
                        await device.simctl(["pbcopy", device.udid], { signal, input: stroke.text })
                        await send("paste")
                        // The field takes it before the next line's replaces it.
                        await sleep(500, undefined, { signal })
                }
            }
        } finally {
            signal?.removeEventListener("abort", stop)
            keyboard.end()
            await keyboard.ended
        }
    }

    output(which: "new" | "all"): Output {
        return this.printed.take(which)
    }

    state(): "running" | "ended" {
        return this.running() ? "running" : "ended"
    }

    async close(): Promise<void> {
        this.printed.end()
        await this.shutDown()
    }
}
