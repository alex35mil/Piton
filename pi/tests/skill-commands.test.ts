import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { after, describe, it } from "node:test"

import { type Commands, skillRequest } from "../extensions/__lib/skill-commands.ts"
import { queued } from "../extensions/skill-commands/index.ts"
import { stamped } from "../extensions/chat/stamp.ts"

const folder = fs.mkdtempSync(path.join(os.tmpdir(), "skill-commands-"))
after(() => fs.rmSync(folder, { recursive: true, force: true }))

function skill(name: string, frontmatter = ""): Commands[number] {
    const file = path.join(folder, `${name}.md`)
    fs.writeFileSync(file, `---\nname: ${name}\ndescription: d\n${frontmatter}---\n\nbody\n`)
    return { name: `skill:${name}`, source: "skill", sourceInfo: { path: file } } as Commands[number]
}

const commands: Commands = [
    { name: "review", source: "prompt", sourceInfo: { path: "/p/review.md" } } as Commands[number],
    skill("task"),
    skill("review"),
    skill("hidden", "disable-model-invocation: true\n"),
]
const sent = (text: string) => skillRequest(text, commands)

describe("skill commands", () => {
    it("give the agent the text and the skill to use", () => {
        for (const command of ["/task", "/skill:task"]) {
            assert.equal(sent(`${command} #12 Fix "login"\n\nsoon `), '#12 Fix "login"\n\nsoon\n\nUse the task skill.')
            assert.equal(sent(command), "Use the task skill.")
            assert.equal(sent(`${command} `), "Use the task skill.")
        }
    })

    it("leave another command's name to it, and `/skill:` to the skill, which the line says", () => {
        assert.equal(sent("/review it"), undefined)
        assert.equal(sent("/skill:review it"), "it\n\nUse the review skill (/skill:review).")
    })

    it("are written as the daemon reads them back", () => {
        const file = new URL("./fixtures/skill-requests.json", import.meta.url)
        const cases = JSON.parse(fs.readFileSync(file, "utf-8")) as { typed: string; sent: string }[]
        for (const { typed, sent: text } of cases) {
            assert.equal(sent(typed)?.replace(path.join(folder, "hidden.md"), "/s/hidden.md"), text)
        }
    })

    it("name the file of a skill the model isn't told about", () => {
        assert.equal(sent("/hidden go"), `go\n\nUse the hidden skill: read ${path.join(folder, "hidden.md")}.`)
    })

    it("leave other text alone", () => {
        for (const text of ["fix /task", "/nothing here", "/skill:nothing", "/task/file is broken", "/", ""])
            assert.equal(sent(text), undefined, text)
    })

    it("keep a text that starts like a command from being one, and are done once", () => {
        const text = sent("/task /review it")
        assert.equal(text, "Use the task skill.\n\n/review it")
        assert.equal(sent(text!), undefined)
    })

    it("take a chat's stamp in front, which leaves nothing to change", () => {
        const text = stamped(sent("/task")!, new Date(), undefined)
        assert.match(text, /^\[[^\n]*\]\nUse the task skill\.$/)
        assert.equal(sent(text), undefined)
    })

    it("wait for a queued message's hand-over in a Piton session", () => {
        assert.equal(queued({ source: "rpc", streamingBehavior: "steer" }, "session"), true)
        assert.equal(queued({ source: "extension", streamingBehavior: "steer" }, "session"), false)
        assert.equal(queued({ source: "rpc" }, "session"), false)
        assert.equal(queued({ source: "rpc", streamingBehavior: "steer" }, "noSession"), false)
    })
})
