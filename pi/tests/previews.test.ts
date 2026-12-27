import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { after, describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { PickVariantOutcome, SessionChannel, showPreview, ShowPreviewOutcome } from "../extensions/__lib/agent.ts"
import previews from "../extensions/previews/index.ts"
import { registerPickVariantTool } from "../extensions/previews/pick.ts"
import { registerShowMockupTool, SHOW_MOCKUP_TOOL } from "../extensions/previews/show.ts"

// The daemon's side: cli/src/previews/ and cli/src/agent/previews.rs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

function collect(register: (pi: ExtensionAPI) => void): ToolDefinition[] {
    const tools: ToolDefinition[] = []
    register({ registerTool: (t: ToolDefinition) => void tools.push(t) } as unknown as ExtensionAPI)
    return tools
}

describe("show_mockup", () => {
    const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "previews-"))
    after(() => fs.rmSync(cwd, { recursive: true, force: true }))
    fs.writeFileSync(path.join(cwd, "cards.html"), "<p>é")
    fs.writeFileSync(path.join(cwd, "list.html"), "<p>list")
    fs.writeFileSync(path.join(cwd, "image.png"), Buffer.from([0x89, 0x50, 0xff, 0xfe]))

    type Shown = Parameters<typeof showPreview>[1]

    /** The tool over a daemon that answers with `outcome`, and what it was sent. */
    function tool(outcome: ShowPreviewOutcome) {
        const sent: Shown[] = []
        const [registered] = collect((pi) =>
            registerShowMockupTool(pi, session, async (_session, shown) => {
                sent.push(shown)
                return outcome
            }),
        )
        const run = (params: object) => registered.execute("c", params as never, undefined, undefined, { cwd } as never)
        return { name: registered.name, sent, run }
    }

    it("sends the files' text, and declares the revision as its view", async () => {
        const { name, sent, run } = tool({ kind: "shown", preview: 3, revision: 2 })
        assert.equal(name, SHOW_MOCKUP_TOOL)
        const list = path.join(cwd, "list.html")
        const out = await run({
            title: " Settings\n page ",
            variants: [
                { name: "Cards", file: "cards.html" },
                { name: "List ", file: list },
            ],
        })
        assert.deepEqual(sent, [
            {
                title: "Settings page",
                variants: [
                    { name: "Cards", content: { kind: "page", html: "<p>é" } },
                    { name: "List", content: { kind: "page", html: "<p>list" } },
                ],
                addressed: [],
            },
        ])
        assert.deepEqual(out.details, {
            view: { type: "preview", preview: 3, revision: 2, title: "Settings page", variants: ["Cards", "List"] },
        })
        // Neovim opens a path that has its line to itself.
        const lines = (out.content[0] as { text: string }).text.split("\n")
        assert.deepEqual(lines.slice(-2), ["cards.html", list])
    })

    it("says what was done about the user's comments", async () => {
        const { sent, run } = tool({ kind: "shown", preview: 3, revision: 2 })
        const addressed = [{ comment: 1, did: "Made it wider" }]
        await run({ title: "T", variants: [{ name: "A", file: "cards.html" }], addressed })
        assert.deepEqual(sent[0].addressed, addressed)
    })

    it("fails with the daemon's reason, or the file's", async () => {
        const refused = tool({ kind: "refused", message: "two variants are named A" })
        const variant = (file: string) => ({ title: "T", variants: [{ name: "A", file }] })
        await assert.rejects(refused.run(variant("cards.html")), /two variants/)
        const shown = tool({ kind: "shown", preview: 1, revision: 1 })
        await assert.rejects(shown.run(variant("missing.html")), /ENOENT/)
        await assert.rejects(shown.run(variant("image.png")), /image\.png isn't UTF-8/)
        assert.deepEqual(shown.sent, [])
    })
})

describe("pick_variant", () => {
    /** The tool over a daemon that answers with `outcome`: its result's content. */
    async function picked(outcome: PickVariantOutcome) {
        const [tool] = collect((pi) =>
            registerPickVariantTool(pi, session, async (_session, pick) => {
                assert.deepEqual(pick, { title: "Settings page", question: "Which one?" })
                return outcome
            }),
        )
        const params = { title: " Settings\n page", question: "Which one?\n" }
        const out = await tool.execute("c", params as never, undefined, undefined, {} as never)
        return out.content
    }

    it("gives the variant, then the comments with their pictures", async () => {
        const image = { type: "image" as const, data: "cG5n", mimeType: "image/png" }
        const comments = { text: "Comment 1: bigger", images: [image] }
        const content = await picked({ kind: "picked", choice: { variant: "Cards" }, comments })
        assert.match((content[0] as { text: string }).text, /"Cards"/)
        assert.deepEqual(content.slice(1), [{ type: "text", text: comments.text }, image])
    })

    it("gives the user's own words", async () => {
        const content = await picked({ kind: "picked", choice: { own: "A with B's header" } })
        assert.equal(content.length, 1)
        assert.match((content[0] as { text: string }).text, /A with B's header/)
    })

    it("says when nothing was picked, and fails when it wasn't asked", async () => {
        assert.match(((await picked({ kind: "skipped" }))[0] as { text: string }).text, /didn't pick/)
        assert.match(((await picked({ kind: "closed" }))[0] as { text: string }).text, /cancelled/)
        await assert.rejects(picked({ kind: "refused", message: "one variant" }), /one variant/)
    })

    it("isn't there outside a session piton's daemon launched", () => {
        assert.deepEqual(collect(previews), [])
    })
})
