import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"
import { fileURLToPath, pathToFileURL } from "node:url"

import { pastedBlocks, quotedPastes } from "../extensions/template-pastes/index.ts"

interface PastedCase {
    text: string
    pastes: string[]
}

const cases = JSON.parse(
    fs.readFileSync(new URL("./fixtures/pasted-blocks.json", import.meta.url), "utf-8"),
) as PastedCase[]

/** pi's own expansion, which its package doesn't export. */
async function expand(text: string, content: string): Promise<string> {
    const entry = fileURLToPath(import.meta.resolve("@earendil-works/pi-coding-agent"))
    const file = path.join(path.dirname(entry), "core/prompt-templates.js")
    const templates = (await import(pathToFileURL(file).href)) as {
        expandPromptTemplate(text: string, templates: { name: string; content: string }[]): string
    }
    return templates.expandPromptTemplate(text, [{ name: "review", content }])
}

describe("pasted blocks", () => {
    it("are the ones the daemon finds", () => {
        for (const { text, pastes } of cases) {
            assert.deepEqual(
                pastedBlocks(text).map(({ start, end }) => text.slice(start, end)),
                pastes,
                text,
            )
        }
    })

    it("arrive whole and on their own lines through a prompt template", async () => {
        const block = '```rust pasted\nfn a() {\n    say("\\"hi\\"\\n");\n}\n```'
        const text = `/review focus on "errors"\n${block}\nand the tests`
        const expanded = await expand(quotedPastes(text, ["review"]) ?? "", "Review this: $ARGUMENTS\n")
        assert.ok(expanded.includes(`\n${block}\n`), expanded)
        assert.deepEqual(
            pastedBlocks(expanded).map(({ start, end }) => expanded.slice(start, end)),
            [block],
        )
        // The daemon's test reads the same text.
        assert.ok(
            cases.some((c) => c.text === expanded && c.pastes[0] === block),
            JSON.stringify(expanded),
        )
    })

    it("stay whole after a quote that was never closed", async () => {
        const block = "```javascript pasted\nlet c = 'x';\n    let d = \"y z\";\n```"
        for (const typed of [
            "get rid of 'em",
            'why is "foo undefined',
            `a "closed one" and 'an open`,
            `both "'odd`,
            "it's fine",
            'why is "\\" not escaped',
            "nor '\\' here",
            'the path "C:\\temp\\" is wrong',
            "ends 'in\\",
        ]) {
            const text = `/review ${typed}\n${block}\nthen '${block}`
            const expanded = await expand(quotedPastes(text, ["review"]) ?? "", "$ARGUMENTS")
            assert.ok(expanded.includes(`\n${block}\n`), expanded)
            assert.ok(expanded.startsWith(typed.replaceAll('"closed one"', "closed one")), expanded)
        }
    })

    it("stay whole after anything typed", async () => {
        const block = '```text pasted\na \'b  c\\" d"\n\n  e\\\n```'
        // Every text of up to five of these: what opens, closes, and escapes a quote, and what's between.
        const pieces = ['"', "'", "\\", " ", "x"]
        let typed = [""]
        for (let length = 1; length <= 5; length++) {
            typed = typed.flatMap((text) => pieces.map((piece) => text + piece))
            for (const text of typed) {
                const expanded = await expand(
                    quotedPastes(`/review ${text}\n${block}\nend`, ["review"]) ?? "",
                    "$ARGUMENTS",
                )
                assert.ok(expanded.endsWith(`\n${block}\n end`), `${JSON.stringify(text)}: ${expanded}`)
            }
        }
    })

    it("stay as they are in a message for no template", () => {
        const block = "```text pasted\nwords\n```"
        for (const text of [block, `/task ${block}`, `see /review ${block}`, "/review", "/review no paste"])
            assert.equal(quotedPastes(text, ["review"]), undefined, text)
    })
})
