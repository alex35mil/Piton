/**
 * The apps an agent has open and controls, whatever they run in: the Simulator, or a browser. A kind of app is a
 * {@link ControlledApp}; the tools (`tools.ts`) and what an action did (`outcome.ts`) know nothing else of it.
 */

import { type Bounds, center, type ElementTarget, findAgain, type On, type Point } from "./target.js"

/** An element on the screen, with what's not part of naming it. */
export interface ShownElement {
    target: ElementTarget
    /** Its part that's on the screen, in the screen's points; none while it's scrolled out of it. */
    visible: Bounds | undefined
    focused: boolean
    selected: boolean
    enabled: boolean
}

/** The elements in reading order, or why they can't be listed: the app can still be seen and used by places. */
export type Listing = { kind: "listed"; elements: ShownElement[] } | { kind: "unavailable"; why: string }

/** What's on the screen, and its size in the app's points. */
export interface Shown {
    screen: { width: number; height: number }
    /** Where the screen's top left corner is in what targets are measured in: a page's scroll, 0, 0 in the Simulator. */
    origin: Point
    listing: Listing
}

export interface Picture {
    /** A PNG with one pixel a point, in base64: a place in it is a place on the screen. */
    data: string
    /** Its full-size file. */
    file: string
}

export type Direction = "up" | "down" | "left" | "right"

export interface Output {
    lines: string[]
    /** How many earlier lines weren't kept. */
    dropped: number
}

export interface ControlledApp {
    /** Its name for the tools' `app`: one word, by its kind. */
    readonly name: string
    /** What its targets are on. */
    readonly on: On["on"]
    /** What it is, for the agent: "Settings on iPhone 18 Pro". */
    readonly title: string
    shown(signal?: AbortSignal): Promise<Shown>
    picture(signal?: AbortSignal): Promise<Picture>
    /** How much of the app's part of the screen differs between two pictures, in thousandths. */
    difference(before: Picture, after: Picture): Promise<number>
    press(at: Point, how: { times: number; hold: number }, signal?: AbortSignal): Promise<void>
    drag(from: Point, to: Point, hold: number, signal?: AbortSignal): Promise<void>
    scroll(at: Point, direction: Direction, distance: number, signal?: AbortSignal): Promise<void>
    type(text: string, signal?: AbortSignal): Promise<void>
    /** Whether it still runs: it may have crashed. */
    state(): "running" | "ended"
    output(which: "new" | "all"): Output
    close(): Promise<void>
}

/** What a tool's caller points at: an element by its reference in the newest list, or a point. */
export type Pointed = { ref: string } | Point

/** An open app, with the references of the list the agent last got of it. */
export class OpenApp {
    private listed = new Map<string, ShownElement>()
    private last: Promise<unknown> = Promise.resolve()

    constructor(
        readonly app: ControlledApp,
        private readonly nextRef: () => string,
    ) {}

    /** Runs `action` once every earlier one on this app is done: they share its one screen. */
    inTurn<T>(action: () => Promise<T>): Promise<T> {
        const turn = this.last.then(action, action)
        this.last = turn.catch(() => undefined)
        return turn
    }

    /** Gives `shown`'s elements their references. Those of an earlier list no longer work. */
    list(shown: Shown): Map<string, ShownElement> {
        switch (shown.listing.kind) {
            case "listed":
                this.listed = new Map(shown.listing.elements.map((element) => [this.nextRef(), element]))
                break
            case "unavailable":
                this.listed = new Map()
        }
        return this.listed
    }

    /** Where `pointed` is on the screen as it is `now`, with the element when it's one. Throws why it's nowhere. */
    locate(pointed: Pointed, now: Shown): { at: Point; element?: ElementTarget } {
        const { width, height } = now.screen
        const on = (at: Point) => at.x >= 0 && at.y >= 0 && at.x < width && at.y < height
        if (!("ref" in pointed)) {
            if (!on(pointed))
                throw new Error(`${pointed.x}, ${pointed.y} isn't on the screen, which is ${width}×${height}`)
            return { at: pointed }
        }
        switch (now.listing.kind) {
            case "unavailable":
                throw new Error(`${pointed.ref} can't be found: ${now.listing.why}. Point at a place in the picture`)
            case "listed":
                break
        }
        const wanted = this.listed.get(pointed.ref)
        if (!wanted)
            throw new Error(`${pointed.ref} isn't in the newest list of elements: use one from it, or view_screen`)
        const found = findAgain(
            wanted.target,
            [...this.listed.values()].map((element) => element.target),
            now.listing.elements.map((element) => element.target),
        )
        switch (found.kind) {
            case "gone":
                throw new Error(`${pointed.ref} is no longer on the screen: look again with view_screen`)
            case "ambiguous":
                throw new Error(
                    `${pointed.ref} can't be told from others like it, since they moved: look again with view_screen`,
                )
            case "found": {
                const shown = now.listing.elements.find((element) => element.target === found.element)
                if (!shown?.visible) throw new Error(`${pointed.ref} is off the screen: scroll to it first`)
                return { at: center(shown.visible), element: found.element }
            }
        }
    }
}

/** The part of `bounds` that's on the screen. */
export function visiblePart(bounds: Bounds, screen: Shown["screen"]): Bounds | undefined {
    const left = Math.max(bounds.x, 0)
    const top = Math.max(bounds.y, 0)
    const right = Math.min(bounds.x + bounds.width, screen.width)
    const bottom = Math.min(bounds.y + bounds.height, screen.height)
    return right > left && bottom > top ? { x: left, y: top, width: right - left, height: bottom - top } : undefined
}

/** The session's open apps, by name. */
export class OpenApps {
    private readonly apps = new Map<string, OpenApp>()
    private refs = 0
    /** Why none is open. */
    private none = ""

    /** Takes `app` in, in the place of one with its name. */
    opened(app: ControlledApp): OpenApp {
        const open = new OpenApp(app, () => `e${++this.refs}`)
        this.apps.set(app.name, open)
        return open
    }

    /** The app a tool means: the one named, or the only one. */
    get(name: string | undefined): OpenApp {
        const names = [...this.apps.keys()]
        if (names.length === 0) throw new Error(`You have nothing open${this.none}`)
        if (name === undefined && names.length > 1)
            throw new Error(`You have several open, say which: ${names.join(", ")}`)
        const open = this.apps.get(name ?? names[0]!)
        if (!open)
            throw new Error(`Nothing you have open is called ${JSON.stringify(name)}: there's ${names.join(", ")}`)
        return open
    }

    /** Closes the one `open` is, once what runs on it is done. */
    async close(open: OpenApp): Promise<void> {
        if (this.apps.get(open.app.name) === open) this.apps.delete(open.app.name)
        await open.inTurn(() => open.app.close())
    }

    /** Forgets every app, or the one called `name`, as what it ran in is gone, and why. */
    clear(why: string, name?: string): void {
        const gone = name === undefined ? [...this.apps.keys()] : [name].filter((name) => this.apps.has(name))
        if (gone.length > 0) this.none = `: ${why}. Open it again`
        for (const name of gone) this.apps.delete(name)
    }
}
