import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { after, describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { SessionChannel, showPreview, ShowPreviewOutcome } from "../extensions/__lib/agent.ts"
import previews, { registerShowMockupTool, SHOW_MOCKUP_TOOL } from "../extensions/previews/index.ts"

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
            },
        ])
        assert.deepEqual(out.details, {
            view: { type: "preview", preview: 3, revision: 2, title: "Settings page", variants: ["Cards", "List"] },
        })
        // Neovim opens a path that has its line to itself.
        const lines = (out.content[0] as { text: string }).text.split("\n")
        assert.deepEqual(lines.slice(-2), ["cards.html", list])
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

    it("isn't there outside a session piton's daemon launched", () => {
        assert.deepEqual(collect(previews), [])
    })
})
