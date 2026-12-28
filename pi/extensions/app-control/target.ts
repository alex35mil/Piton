/**
 * What an agent's action points at: an element where the app knows its elements, otherwise a position. The wire form is
 * the daemon's (`cli/src/target.rs`, PitonKit's `Protocol/Targets.swift`), so a comment, an action, and a walkthrough's
 * step name the same thing the same way.
 */

export interface Bounds {
    x: number
    y: number
    width: number
    height: number
}

export interface Point {
    x: number
    y: number
}

/** What an element is on, with what only that kind has. */
export type On = { on: "page"; tag: string; selector: string } | { on: "simulator" }

export type ElementTarget = {
    kind: "element"
    role?: string
    /** What assistive technology calls it. */
    name?: string
    /** What it holds: a field's text, a switch's state. */
    value?: string
    /** Its test id; in the Simulator, its accessibility identifier. */
    test_id?: string
    /** The start of its text. */
    text?: string
    bounds: Bounds
} & On

/** A point, in a page's CSS pixels or a screen's points, from the top left. */
export type PositionTarget = { kind: "position"; on: On["on"] } & Point

export type Target = ElementTarget | PositionTarget

export function center(bounds: Bounds): Point {
    return { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 }
}

export type Found = { kind: "found"; element: ElementTarget } | { kind: "gone" } | { kind: "ambiguous" }

/** The same element by what names it, not by where it is or what it holds. */
function alike(a: ElementTarget, b: ElementTarget): boolean {
    return a.on === b.on && a.role === b.role && a.name === b.name && a.test_id === b.test_id && a.text === b.text
}

function samePlace(a: Bounds, b: Bounds): boolean {
    return (["x", "y", "width", "height"] as const).every((side) => Math.abs(a[side] - b[side]) < 1)
}

/**
 * `wanted`, an element of the list `listed`, in the list `now`. One of several alike is only found when none of them moved:
 * after a row went, the next one's "Delete" is where its own was.
 */
export function findAgain(wanted: ElementTarget, listed: ElementTarget[], now: ElementTarget[]): Found {
    const before = listed.filter((element) => alike(element, wanted))
    const after = now.filter((element) => alike(element, wanted))
    if (after.length === 0) return { kind: "gone" }
    if (before.length === 1 && after.length === 1) return { kind: "found", element: after[0]! }
    const still =
        before.length === after.length && before.every((b) => after.some((a) => samePlace(a.bounds, b.bounds)))
    const element = after.find((a) => samePlace(a.bounds, wanted.bounds))
    return still && element ? { kind: "found", element } : { kind: "ambiguous" }
}
