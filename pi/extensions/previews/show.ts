/**
 * `show_mockup`: the agent shows the user a mockup, one or more variants of it, each a self-contained HTML file.
 * piton's daemon keeps its own copy (`cli/src/previews/`), and the user opens it in the apps' Review Panel, on any of
 * their devices. The files are read here, in pi's process, so only what the session may read is shown. Its result
 * declares a `preview` view, the conversation's entry that opens the panel. With a new revision the agent says what it did
 * about the comments the user sent.
 */

import * as fs from "node:fs/promises"
import * as path from "node:path"

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import { type SessionChannel, type ShownVariant, showPreview } from "../__lib/agent.js"
import { type DeclaredView, withView } from "../__lib/tool-view.js"
import { NAME_LIMIT, oneLine } from "./names.js"

export const SHOW_MOCKUP_TOOL = "show_mockup"

/** The daemon's limits (`cli/src/previews/`), said in the schema so the agent meets them first. */
const VARIANT_LIMIT = 6
const ANSWER_LIMIT = 1000

/** The view its result declares (`ToolView::Preview` in `cli/src/session/tool_view.rs`). */
export interface PreviewView extends DeclaredView {
    type: "preview"
    preview: number
    revision: number
    title: string
    variants: string[]
}

/** A variant's page, as UTF-8 text. */
async function page(variant: { name: string; file: string }, cwd: string): Promise<ShownVariant> {
    const bytes = await fs.readFile(path.resolve(cwd, variant.file))
    let html: string
    try {
        html = new TextDecoder("utf-8", { fatal: true }).decode(bytes)
    } catch {
        throw new Error(`${variant.file} isn't UTF-8 text: a mockup is an HTML file`)
    }
    return { name: oneLine(variant.name), content: { kind: "page", html } }
}

export function registerShowMockupTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    show: typeof showPreview = showPreview,
): void {
    pi.registerTool({
        name: SHOW_MOCKUP_TOOL,
        label: "show mockup",
        description:
            "Show the user a mockup in Piton's Review Panel, on any of their devices, in desktop, tablet, and phone sizes. Each variant is a self-contained HTML file: CSS, scripts, images, and fonts inline (data: URLs), since it runs with no network and no other files; WebGL and WebAssembly are off. Piton keeps its own copy, so show a changed version again with the same title: it becomes a new revision of the same mockup. It opens beside the conversation when the user is there and has the room; otherwise they open it when they like. Your run goes on: tell them what to look at. They can comment on parts of it, and their comments reach you as a message when they send them. When you can't go on until one of the variants is picked, call pick_variant next.",
        parameters: Type.Object({
            title: Type.String({
                minLength: 1,
                maxLength: NAME_LIMIT,
                description:
                    "What it shows, in a few words (Settings page). The same title again adds a revision; another starts another mockup",
            }),
            variants: Type.Array(
                Type.Object({
                    name: Type.String({
                        minLength: 1,
                        maxLength: NAME_LIMIT,
                        description: "What sets it apart, in a word or two (Cards, Compact list)",
                    }),
                    file: Type.String({ minLength: 1, description: "Path to its HTML file" }),
                }),
                {
                    minItems: 1,
                    maxItems: VARIANT_LIMIT,
                    description: "The alternatives to choose between, in order; one when there are none",
                },
            ),
            addressed: Type.Optional(
                Type.Array(
                    Type.Object({
                        comment: Type.Integer({ minimum: 1, description: "The comment's number" }),
                        did: Type.String({
                            minLength: 1,
                            maxLength: ANSWER_LIMIT,
                            description: "What you changed, or why you didn't, in a sentence",
                        }),
                    }),
                    {
                        description:
                            "With a new revision: what you did about each comment the user sent on this mockup, which they see beside it",
                    },
                ),
            ),
        }),
        async execute(_id, params, signal, _onUpdate, ctx) {
            const title = oneLine(params.title)
            const variants = await Promise.all(params.variants.map((variant) => page(variant, ctx.cwd)))
            const outcome = await show(session, { title, variants, addressed: params.addressed ?? [] }, signal)
            switch (outcome.kind) {
                case "refused":
                    throw new Error(outcome.message)
                case "shown": {
                    const view: PreviewView = {
                        type: "preview",
                        preview: outcome.preview,
                        revision: outcome.revision,
                        title,
                        variants: variants.map((variant) => variant.name),
                    }
                    // Each path alone on its line: a Neovim user opens it from there.
                    const text = [
                        `The user can open "${title}" (revision ${outcome.revision}) in the Review Panel. Its files:`,
                        ...params.variants.map((variant) => variant.file),
                    ].join("\n")
                    return { content: [{ type: "text" as const, text }], details: withView(view) }
                }
            }
        },
    })
}
