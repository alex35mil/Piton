// A skill sent as a command: `/skill:<name> <text>`, or `/<name> <text>`, becomes the user's text and a line that names the
// skill, which the agent then reads itself. pi's own expansion would put the skill's whole text into the user's message,
// and a registered command would lose the message's images. pi runs `input` handlers before it expands skills, and a
// handler's changed text keeps the images.

import * as fs from "node:fs"

import { type ExtensionAPI, parseFrontmatter, type SkillFrontmatter } from "@earendil-works/pi-coding-agent"

/** The session's commands: its skills (`skill:<name>`), and the extension commands and prompt templates. */
export type Commands = ReturnType<ExtensionAPI["getCommands"]>

/** `text` as the agent gets it when it's a skill's command; undefined when it isn't one. */
export function skillRequest(text: string, commands: Commands): string | undefined {
    const match = /^\/(skill:)?(\S+)(?:\s+([\s\S]*))?$/.exec(text)
    if (!match) return undefined
    const [, prefix, name, rest] = match
    // An extension command or a prompt template of a skill's name wins for `/<name>`.
    const taken = commands.some((c) => c.source !== "skill" && c.name === name)
    if (!prefix && taken) return undefined
    const skill = commands.find((c) => c.source === "skill" && c.name === `skill:${name}`)
    if (!skill) return undefined
    // The daemon reads the user's command back from this line wherever it shows what they typed
    // (`cli/src/session/skill_request.rs`): change its form in both, with the cases in `pi/tests/fixtures/skill-requests.json`.
    const named = taken ? `Use the ${name} skill (/skill:${name})` : `Use the ${name} skill`
    // The system prompt doesn't list a skill kept from the model, so its line says where it is.
    const file = skill.sourceInfo.path
    const line = keptFromModel(file) ? `${named}: read ${file}.` : `${named}.`
    const request = rest?.trim()
    if (!request) return line
    // pi expands a message that starts with a command: a request that starts like one goes last.
    return request.startsWith("/") ? `${line}\n\n${request}` : `${request}\n\n${line}`
}

function keptFromModel(file: string): boolean {
    try {
        const { frontmatter } = parseFrontmatter<SkillFrontmatter>(fs.readFileSync(file, "utf-8"))
        return frontmatter["disable-model-invocation"] === true
    } catch {
        // Gone or unreadable since pi loaded it: the agent finds that out when it reads the skill.
        return false
    }
}
