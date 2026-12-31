/**
 * The tools an agent sees and controls an open app with, whatever it runs in. Each kind of app has only its own tool to
 * open one (`simulator/open.ts`, `page/open.ts`).
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import { type CallWords, withView } from "../__lib/tool-view.js"
import type { OpenApp, OpenApps, Pointed, Shown } from "./app.js"
import { acted, type Change, changeText, changeWords, listed, named, quoted, settled } from "./outcome.js"
import type { Point, Target } from "./target.js"

export const SCREEN_TOOLS = [
    "view_screen",
    "press_on_screen",
    "type_on_screen",
    "scroll_screen",
    "drag_on_screen",
    "read_screen_output",
    "close_screen",
] as const

const DEFAULT_LINES = 200

type ToolApi = Pick<ExtensionAPI, "registerTool">

const app = Type.Optional(
    Type.String({ description: "What you have open, by its name; only needed when you have several open" }),
)

const pointed = (description: string) =>
    Type.Union(
        [
            Type.Object({ ref: Type.String({ description: "An element's reference in the newest list (e12)" }) }),
            Type.Object({ x: Type.Number(), y: Type.Number() }, { description: "A place in the picture" }),
        ],
        { description },
    )

const text = (text: string) => ({ type: "text" as const, text })

/** What the call was about and what came of it, as the user reads it in the conversation. */
const words = (about: string | undefined, outcome?: string) =>
    withView<CallWords>({ type: "words", ...(about ? { about } : {}), ...(outcome ? { outcome } : {}) })

/** The picture and the elements, for a tool's result. `note` is what else there's to say first. */
export async function look(open: OpenApp, signal?: AbortSignal, note?: string) {
    const picture = await settled(open, signal)
    const shown = await open.app.shown(signal)
    return {
        content: [
            text(
                `${note ? `${note}\n\n` : ""}${open.app.title}. ${listed(open, shown)}\n\nThe picture in full size: ${picture.file}`,
            ),
            { type: "image" as const, data: picture.data, mimeType: "image/png" },
        ],
        details: { app: open.app.name, ...words(open.app.title) },
    }
}

/** What an action's result keeps for whoever replays or shows it. */
interface ActionDetails {
    app: string
    targets: Target[]
    change: Change
}

export function registerScreenTools(pi: ToolApi, apps: OpenApps): void {
    /** Finds what's pointed at on the screen as it is now, acts there, and says what that did. `about` is it for the user. */
    const act = (
        name: string | undefined,
        pointedAt: Pointed[],
        about: (on: string) => string,
        action: (open: OpenApp, places: Point[], shown: Shown) => Promise<{ did: string; run: () => Promise<void> }>,
        signal: AbortSignal | undefined,
    ) => {
        const open = apps.get(name)
        return open.inTurn(async () => {
            const before = await open.app.shown(signal)
            const places = pointedAt.map((one) => open.locate(one, before))
            const { did, run } = await action(
                open,
                places.map((place) => place.at),
                before,
            )
            const { change, shown } = await acted(open, before, run, signal)
            const on = places.map(({ at, element }) => (element ? named(element) : `${at.x}, ${at.y}`)).join(" to ")
            const { x, y } = before.origin
            const actionDetails: ActionDetails = {
                app: open.app.name,
                targets: places.map(
                    ({ at, element }) => element ?? { kind: "position", on: open.app.on, x: at.x + x, y: at.y + y },
                ),
                change,
            }
            const details = { ...actionDetails, ...words(about(on), changeWords(change)) }
            const said = [did, on].filter(Boolean).join(" ")
            const state =
                open.app.state() === "running" ? "" : " What you had open has ended: read_screen_output says why."
            return { content: [text(`${said}. ${changeText(change)}${state}\n\n${listed(open, shown)}`)], details }
        })
    }

    pi.registerTool({
        name: "view_screen",
        label: "view screen",
        description:
            "See the screen of what you have open (open_ios_app, open_page): its picture, and its elements with a reference each for the other screen tools.",
        parameters: Type.Object({ app }),
        execute: (_id, params, signal) => {
            const open = apps.get(params.app)
            return open.inTurn(() => look(open, signal))
        },
    })

    pi.registerTool({
        name: "press_on_screen",
        label: "press on screen",
        description:
            "Press an element or a place on the screen of what you have open, as a finger or a click would. Like every action it returns the new elements, and says when nothing changed.",
        parameters: Type.Object({
            target: pointed("What to press"),
            times: Type.Optional(
                Type.Integer({ minimum: 1, maximum: 3, description: "2 for a double press. Default 1" }),
            ),
            hold: Type.Optional(
                Type.Number({ minimum: 0, maximum: 10, description: "Seconds to hold it, for a long press" }),
            ),
            app,
        }),
        execute: (_id, params, signal) =>
            act(
                params.app,
                [params.target],
                (on) => on,
                async (open, [at]) => ({
                    did: "Pressed",
                    run: () => open.app.press(at!, { times: params.times ?? 1, hold: params.hold ?? 0 }, signal),
                }),
                signal,
            ),
    })

    pi.registerTool({
        name: "type_on_screen",
        label: "type on screen",
        description:
            "Type into the focused field of what you have open, or into one you name, after what it holds. A line break is Return. In the Simulator this is a hardware keyboard, which hides the on-screen one: to check that one, press its keys. In a page's dropdown (a combobox whose value lists its options), type an option's name to choose it.",
        parameters: Type.Object({
            text: Type.String({ minLength: 1 }),
            into: Type.Optional(pointed("The field, pressed first")),
            app,
        }),
        execute: (_id, params, signal) =>
            act(
                params.app,
                params.into ? [params.into] : [],
                (on) => (on ? `${quoted(params.text)} into ${on}` : quoted(params.text)),
                async (open, [field]) => ({
                    did: field ? "Typed into" : "Typed",
                    run: async () => {
                        if (field) {
                            await open.app.press(field, { times: 1, hold: 0 }, signal)
                            await settled(open, signal)
                        }
                        await open.app.type(params.text, signal)
                    },
                }),
                signal,
            ),
    })

    pi.registerTool({
        name: "scroll_screen",
        label: "scroll screen",
        description: "Scroll what you have open, in the middle of the screen or of a target.",
        parameters: Type.Object({
            direction: Type.Enum(["down", "up", "left", "right"], {
                type: "string",
                description: "Toward what you want to see: down for what's below",
            }),
            distance: Type.Optional(
                Type.Number({
                    minimum: 1,
                    maximum: 5000,
                    description: "About how many points. Default: half the screen",
                }),
            ),
            target: Type.Optional(pointed("What to scroll")),
            app,
        }),
        execute: (_id, params, signal) =>
            act(
                params.app,
                params.target ? [params.target] : [],
                (on) => (on ? `${params.direction} in ${on}` : params.direction),
                async (open, [at], { screen }) => {
                    const half =
                        params.direction === "up" || params.direction === "down" ? screen.height / 2 : screen.width / 2
                    const middle = { x: screen.width / 2, y: screen.height / 2 }
                    return {
                        did: at ? `Scrolled ${params.direction} in` : `Scrolled ${params.direction}`,
                        run: () => open.app.scroll(at ?? middle, params.direction, params.distance ?? half, signal),
                    }
                },
                signal,
            ),
    })

    pi.registerTool({
        name: "drag_on_screen",
        label: "drag on screen",
        description:
            "Press, move, and release on the screen of what you have open: a slider, a text selection's handle, a row to reorder. To scroll, use scroll_screen.",
        parameters: Type.Object({
            from: pointed("Where to press"),
            to: pointed("Where to release"),
            hold: Type.Optional(
                Type.Number({
                    minimum: 0,
                    maximum: 10,
                    description: "Seconds to hold before moving, to pick something up",
                }),
            ),
            app,
        }),
        execute: (_id, params, signal) =>
            act(
                params.app,
                [params.from, params.to],
                (on) => on,
                async (open, [from, to]) => ({
                    did: "Dragged",
                    run: () => open.app.drag(from!, to!, params.hold ?? 0, signal),
                }),
                signal,
            ),
    })

    pi.registerTool({
        name: "read_screen_output",
        label: "read screen output",
        description:
            "What the iOS app or web page you have open printed and logged since you last read it, and whether it still runs: after a crash, its reason. For a web page: its console, uncaught errors, failed requests, and answers of 400 and up. Not the output of an app you started with start_app: that's app_logs.",
        parameters: Type.Object({
            all: Type.Optional(Type.Boolean({ description: "Everything since it was opened" })),
            lines: Type.Optional(
                Type.Integer({ minimum: 1, maximum: 2000, description: `The last ones. Default ${DEFAULT_LINES}` }),
            ),
            app,
        }),
        async execute(_id, params) {
            const open = apps.get(params.app)
            const output = open.app.output(params.all ? "all" : "new")
            const shown = output.lines.slice(-(params.lines ?? DEFAULT_LINES))
            const left = output.lines.length - shown.length + output.dropped
            const state = open.app.state() === "running" ? "It's running." : "It has ended."
            const body = shown.length === 0 ? [`No ${params.all ? "" : "new "}output.`] : shown
            const count = shown.length === 1 ? "1 line" : `${shown.length} lines`
            return {
                content: [text([state, ...(left > 0 ? [`(${left} earlier lines left out)`] : []), ...body].join("\n"))],
                details: { app: open.app.name, ...words(open.app.title, count) },
            }
        },
    })

    pi.registerTool({
        name: "close_screen",
        label: "close screen",
        description:
            "Close only what you have open (open_ios_app, open_page), and the Simulator or browser it's in. It also closes when your run ends. An app started with start_app keeps running for the user: stop_app ends that.",
        parameters: Type.Object({ app }),
        async execute(_id, params) {
            const open = apps.get(params.app)
            await apps.close(open)
            const details = { app: open.app.name, ...words(open.app.title) }
            return { content: [text(`Closed ${open.app.title}, which only you had open.`)], details }
        },
    })
}
