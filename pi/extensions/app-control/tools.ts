/**
 * The tools an agent sees and controls an open app with, whatever it runs in. Each kind of app has only its own tool to
 * open one (`simulator/open.ts`).
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import type { OpenApp, OpenApps, Pointed, Shown } from "./app.js"
import { acted, type Change, changeText, listed, named, settled } from "./outcome.js"
import type { Point, Target } from "./target.js"

export const APP_TOOLS = [
    "view_app",
    "press_in_app",
    "type_in_app",
    "scroll_app",
    "drag_in_app",
    "read_app_output",
    "close_app",
] as const

const DEFAULT_LINES = 200

type ToolApi = Pick<ExtensionAPI, "registerTool">

const app = Type.Optional(Type.String({ description: "The open app's name; only needed when several are open" }))

const pointed = (description: string) =>
    Type.Union(
        [
            Type.Object({ ref: Type.String({ description: "An element's reference in the newest list (e12)" }) }),
            Type.Object({ x: Type.Number(), y: Type.Number() }, { description: "A place in the picture" }),
        ],
        { description },
    )

const text = (text: string) => ({ type: "text" as const, text })

/** The picture and the elements, for a tool's result. */
export async function look(open: OpenApp, signal?: AbortSignal) {
    const picture = await settled(open, signal)
    const shown = await open.app.shown(signal)
    return {
        content: [
            text(`${open.app.title}. ${listed(open, shown)}\n\nThe picture in full size: ${picture.file}`),
            { type: "image" as const, data: picture.data, mimeType: "image/png" },
        ],
        details: { app: open.app.name },
    }
}

/** What an action's result keeps for whoever replays or shows it. */
interface ActionDetails {
    app: string
    targets: Target[]
    change: Change
}

export function registerAppTools(pi: ToolApi, apps: OpenApps): void {
    /** Finds what's pointed at on the screen as it is now, acts there, and says what that did. */
    const act = (
        name: string | undefined,
        pointedAt: Pointed[],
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
            const on = places.map(({ at, element }) => (element ? named(element) : `${at.x}, ${at.y}`))
            const details: ActionDetails = {
                app: open.app.name,
                targets: places.map(({ at, element }) => element ?? { kind: "position", on: open.app.on, ...at }),
                change,
            }
            const said = [did, ...(on.length > 0 ? [on.join(" to ")] : [])].join(" ")
            const state = open.app.state() === "running" ? "" : " The app has ended: read_app_output says why."
            return { content: [text(`${said}. ${changeText(change)}${state}\n\n${listed(open, shown)}`)], details }
        })
    }

    pi.registerTool({
        name: "view_app",
        label: "view app",
        description:
            "See the app you have open: its picture, and its elements with a reference each for the other app tools.",
        parameters: Type.Object({ app }),
        execute: (_id, params, signal) => {
            const open = apps.get(params.app)
            return open.inTurn(() => look(open, signal))
        },
    })

    pi.registerTool({
        name: "press_in_app",
        label: "press in app",
        description:
            "Press an element or a place in the open app, as a finger or a click would. Like every action it returns the new elements, and says when nothing changed.",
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
                async (open, [at]) => ({
                    did: "Pressed",
                    run: () => open.app.press(at!, { times: params.times ?? 1, hold: params.hold ?? 0 }, signal),
                }),
                signal,
            ),
    })

    pi.registerTool({
        name: "type_in_app",
        label: "type in app",
        description:
            "Type into the open app's focused field, or into one you name, after what it holds. A line break is Return. In the Simulator this is a hardware keyboard, which hides the on-screen one: to check that one, press its keys.",
        parameters: Type.Object({
            text: Type.String({ minLength: 1 }),
            into: Type.Optional(pointed("The field, pressed first")),
            app,
        }),
        execute: (_id, params, signal) =>
            act(
                params.app,
                params.into ? [params.into] : [],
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
        name: "scroll_app",
        label: "scroll app",
        description: "Scroll the open app, in the middle of the screen or of a target.",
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
        name: "drag_in_app",
        label: "drag in app",
        description:
            "Press, move, and release in the open app: a slider, a text selection's handle, a row to reorder. To scroll, use scroll_app.",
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
                async (open, [from, to]) => ({
                    did: "Dragged",
                    run: () => open.app.drag(from!, to!, params.hold ?? 0, signal),
                }),
                signal,
            ),
    })

    pi.registerTool({
        name: "read_app_output",
        label: "read app output",
        description:
            "What the open app printed and logged since you last read it, and whether it still runs: after a crash, its reason.",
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
            const state = open.app.state() === "running" ? "The app is running." : "The app has ended."
            const body = shown.length === 0 ? [`No ${params.all ? "" : "new "}output.`] : shown
            return {
                content: [text([state, ...(left > 0 ? [`(${left} earlier lines left out)`] : []), ...body].join("\n"))],
                details: { app: open.app.name },
            }
        },
    })

    pi.registerTool({
        name: "close_app",
        label: "close app",
        description: "Close the open app and what it runs in. It also closes when your run ends.",
        parameters: Type.Object({ app }),
        async execute(_id, params) {
            const open = apps.get(params.app)
            await apps.close(open)
            return { content: [text(`Closed ${open.app.title}.`)], details: { app: open.app.name } }
        },
    })
}
