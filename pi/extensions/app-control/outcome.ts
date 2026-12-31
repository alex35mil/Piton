/**
 * What an agent reads of an open app: its elements in words, and what an action did. An action's call says nothing about
 * whether the app got it (a touch can go nowhere without an error), so the screen before is compared with the one after.
 */

import { setTimeout as sleep } from "node:timers/promises"

import type { OpenApp, Picture, Shown, ShownElement } from "./app.js"
import type { Bounds, ElementTarget } from "./target.js"

/** The longest name, text, or identifier, and the longest value, in characters. */
const WORDS_LIMIT = 120
const VALUE_LIMIT = 300
const ELEMENT_LIMIT = 250
/** Pictures closer than this, in thousandths, are the same: a blinking caret is about 0.1. */
const SAME_PICTURE = 0.3
/** How long a screen may take to start changing, and to come to rest. */
const START = 300
const SETTLE = 3000

function line(text: string, limit: number): string {
    const line = text.trim().replace(/\s+/g, " ")
    return line.length > limit ? `${line.slice(0, limit - 1)}…` : line
}

/** The app's words, which can't end their quotes. */
export const quoted = (text: string, limit = WORDS_LIMIT) => `"${line(text, limit).replaceAll('"', "'")}"`

/** An element by what names it: `button "Save"`. */
export function named(element: ElementTarget): string {
    const role = element.role ?? (element.on === "page" ? element.tag : "element")
    const words = element.name ?? element.text
    return words === undefined ? role : `${role} ${quoted(words, WORDS_LIMIT)}`
}

/** An element whose visible part is `bounds`, which is where the agent finds it in the picture. */
function described(ref: string, { target, focused, selected, enabled }: ShownElement, bounds: Bounds): string {
    const { x, y, width, height } = bounds
    const states = [focused && "focused", selected && "selected", !enabled && "disabled"].filter(Boolean)
    return [
        ref,
        named(target),
        ...(target.value === undefined ? [] : [`= ${quoted(target.value, VALUE_LIMIT)}`]),
        ...(target.test_id === undefined ? [] : [`#${line(target.test_id, WORDS_LIMIT)}`]),
        `at ${Math.round(x)},${Math.round(y)} ${Math.round(width)}×${Math.round(height)}`,
        ...(states.length > 0 ? [`(${states.join(", ")})`] : []),
    ].join(" ")
}

/** Lists `shown` for the agent, with new references. */
export function listed(open: OpenApp, shown: Shown): string {
    const { listing } = shown
    const everything = [...open.list(shown)]
    switch (listing.kind) {
        case "unavailable":
            return `The screen is ${shown.screen.width}×${shown.screen.height}. No elements: ${listing.why}. Point at places in the picture (view_screen).`
        case "listed":
            break
    }
    const all = everything.flatMap(([ref, element]) =>
        element.visible ? [[ref, element, element.visible] as const] : [],
    )
    const off = everything.length - all.length
    const { width, height } = shown.screen
    return [
        `On the screen, ${Math.round(width)}×${Math.round(height)}:`,
        ...all.slice(0, ELEMENT_LIMIT).map(([ref, element, visible]) => described(ref, element, visible)),
        ...(off > 0 ? [`(more off the screen, which scrolling shows: ${off})`] : []),
        ...(all.length > ELEMENT_LIMIT ? [`and ${all.length - ELEMENT_LIMIT} more elements`] : []),
        ...(all.length === 0 ? ["no elements the app describes: point at places in its picture"] : []),
    ].join("\n")
}

/** What a list says apart from its order in time: what two lists are compared by. */
function content({ listing, origin }: Shown): string {
    if (listing.kind === "unavailable") return ""
    const rounded = (bounds: Bounds) => [bounds.x, bounds.y, bounds.width, bounds.height].map(Math.round)
    const elements = listing.elements.map(({ target, visible, ...state }) => ({
        ...target,
        ...state,
        bounds: rounded(target.bounds),
        visible: visible && rounded(visible),
    }))
    return JSON.stringify([Math.round(origin.x), Math.round(origin.y), elements])
}

/** Waits until two pictures in a row are the same; a screen that never rests is taken as it is. */
export async function settled(open: OpenApp, signal?: AbortSignal, limit = SETTLE): Promise<Picture> {
    const end = Date.now() + limit
    let last = await open.app.picture(signal)
    while (Date.now() < end) {
        const next = await open.app.picture(signal)
        const same = (await open.app.difference(last, next)) < SAME_PICTURE
        last = next
        if (same) break
    }
    return last
}

/** What an action changed. */
export type Change = "elements" | "picture" | "nothing"

export interface Outcome {
    change: Change
    shown: Shown
}

/** Does `action` to the screen as it's `shown` before, and says what it changed. */
export async function acted(
    open: OpenApp,
    before: Shown,
    action: () => Promise<void>,
    signal?: AbortSignal,
): Promise<Outcome> {
    const picture = await open.app.picture(signal)
    await action()
    await sleep(START, undefined, { signal })
    const after = await settled(open, signal)
    const shown = await open.app.shown(signal)
    if (content(shown) !== content(before)) return { change: "elements", shown }
    const differs = (await open.app.difference(picture, after)) >= SAME_PICTURE
    return { change: differs ? "picture" : "nothing", shown }
}

/** The same in two words, for the user, who sees it beside the call. */
export function changeWords(change: Change): string {
    switch (change) {
        case "elements":
            return "screen changed"
        case "picture":
            return "picture changed"
        case "nothing":
            return "nothing changed"
    }
}

export function changeText(change: Change): string {
    switch (change) {
        case "elements":
            return "The screen changed."
        case "picture":
            return "The picture changed, and no element that's listed: view_screen shows it."
        case "nothing":
            return "Nothing changed on the screen: it may not have got through, or shows nothing for it."
    }
}
