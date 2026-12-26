/**
 * A host for guided setup without a daemon: forms are answered in code and checked as the daemon checks them, approvals
 * and saves are recorded, and the trackers are `fake-trackers.ts`.
 */

import assert from "node:assert/strict"
import * as cp from "node:child_process"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"

import type { ApprovalOutcome, ApprovalRequest } from "../extensions/__lib/approval.ts"
import type { Choice, Field, Form, FormOutcome, Given, Option, Picked } from "../extensions/__lib/form.ts"
import type { SaveOutcome, SaveRequest } from "../extensions/__lib/save.ts"
import type { SetupHost } from "../workflows/extensions/project-setup/guided/index.ts"
import { inspectProjectSetup } from "../workflows/extensions/project-setup/index.ts"
import { catalogFor, FakeTrackers } from "./fake-trackers.ts"
import { trustRepository } from "./host-runtime.ts"

type Values = Record<string, Given>

function optionsOf(field: Field): Option[] {
    switch (field.kind) {
        case "choice":
        case "choices":
            return field.options
        case "settings":
            return field.settings.flatMap((setting) => setting.options)
        case "text":
            return []
    }
}

/** The options chosen in `field`, whose fields then show too. */
function chosenIn(field: Field, given: Given | undefined): Option[] {
    const of = (choice: Choice, picked: Picked | undefined) =>
        choice.options.filter((option) => picked && "option" in picked && picked.option === option.id)
    switch (field.kind) {
        case "choice":
            return of(field, given as Picked)
        case "choices":
            return field.options.filter((option) => (given as string[]).includes(option.id))
        case "settings":
            return field.settings.flatMap((setting) => of(setting, (given as Record<string, Picked>)[setting.id]))
        case "text":
            return []
    }
}

/** The daemon's own checks (`cli/src/agent/form.rs`): a form it would refuse fails the test. */
function checkForm(form: Form): void {
    assert.ok(form.title.trim() && !form.title.includes("\n"), `a title in one line: ${form.title}`)
    const ids = new Set<string>()
    const distinct = (names: string[], where: string) =>
        assert.equal(new Set(names).size, names.length, `${form.title}: ${where} repeats one of ${names.join(" | ")}`)
    const check = (fields: readonly Field[]) => {
        for (const field of fields) {
            assert.ok(!ids.has(field.id), `${form.title}: two fields are ${field.id}`)
            ids.add(field.id)
            const choices: Choice[] =
                field.kind === "settings" ? field.settings : field.kind === "choice" ? [field] : []
            if (field.kind === "settings")
                distinct(
                    field.settings.map(({ label }) => label),
                    field.id,
                )
            if (field.kind === "choices") {
                distinct(
                    field.options.map(({ label }) => label),
                    field.id,
                )
                assert.ok(field.options.length > 0, `${field.id} has options`)
                for (const id of field.chosen ?? [])
                    assert.ok(
                        field.options.some((option) => option.id === id),
                        `${field.id}: ${id}`,
                    )
            }
            for (const choice of choices) {
                distinct(
                    choice.options.map(({ label }) => label),
                    field.id,
                )
                distinct(
                    choice.options.map(({ id }) => id),
                    field.id,
                )
                assert.ok(choice.options.length > 0 || choice.own, `${field.id} has options`)
                const { chosen } = choice
                if (chosen && "option" in chosen)
                    assert.ok(
                        choice.options.some(({ id }) => id === chosen.option),
                        `${field.id}: ${chosen.option}`,
                    )
            }
            for (const option of optionsOf(field)) check(option.reveals?.fields ?? [])
        }
    }
    check(form.fields ?? [])
}

/** What sending `form` gives when only `changes` are made: a row as "field.row", a field by its id. */
export function filled(form: Form, changes: Record<string, unknown> = {}): Values {
    const values: Values = {}
    const used = new Set<string>()
    const changed = (key: string) => {
        if (!(key in changes)) return undefined
        used.add(key)
        return changes[key]
    }
    const visit = (fields: readonly Field[]) => {
        for (const field of fields) {
            const change = changed(field.id)
            switch (field.kind) {
                case "text":
                    values[field.id] = (change as string | undefined) ?? field.value ?? ""
                    if (field.required)
                        assert.ok(String(values[field.id]).trim(), `${form.title}: ${field.id} is empty`)
                    break
                case "choices":
                    values[field.id] = (change as string[] | undefined) ?? field.chosen ?? []
                    break
                case "choice":
                    values[field.id] = picked(form, field.id, field, change)
                    break
                case "settings":
                    values[field.id] = Object.fromEntries(
                        field.settings.map((setting) => {
                            const key = `${field.id}.${setting.id}`
                            return [setting.id, picked(form, key, setting, changed(key))]
                        }),
                    )
            }
            for (const option of chosenIn(field, values[field.id])) visit(option.reveals?.fields ?? [])
        }
    }
    visit(form.fields ?? [])
    for (const key of Object.keys(changes)) assert.ok(used.has(key), `${form.title}: nothing shows as ${key}`)
    return values
}

/** `change` is an option's id or label, or `{ own }`; without one it's what the form opens with. */
function picked(form: Form, id: string, choice: Choice, change: unknown): Picked {
    if (change === undefined) {
        assert.ok(choice.chosen, `${form.title}: ${id} needs a choice`)
        return choice.chosen
    }
    if (typeof change !== "string") {
        assert.ok(choice.own, `${form.title}: ${id} takes no text of the user's`)
        return change as Picked
    }
    const option = choice.options.find((option) => option.id === change || option.label === change)
    assert.ok(
        option,
        `${form.title}: ${id} has no ${change}, only ${choice.options.map(({ label }) => label).join(" | ")}`,
    )
    return { option: option.id }
}

export type Reply = Record<string, unknown> | "leave"
/** Answers to forms, by a part of their title; each once, in order, when it's a list. Others are sent as they open. */
export type Replies = Record<string, Reply | Reply[]>

/** A new repository of acme/example with the given servers, and a host that answers for its user. */
export class SetupProject {
    readonly root: string
    readonly trackers = new FakeTrackers()
    readonly forms: Form[] = []
    readonly approvals: ApprovalRequest[] = []
    readonly saves: SaveRequest[] = []
    replies: Replies = {}
    approve: (request: ApprovalRequest) => ApprovalOutcome | Promise<ApprovalOutcome> = () => ({ outcome: "approved" })
    /** What a save says instead of writing. */
    saved: (request: SaveRequest) => SaveOutcome | undefined = () => undefined
    env: Record<string, string> = { GITHUB_KEY: "github-secret", LINEAR_KEY: "linear-secret" }
    trusted = true
    private readonly servers: { name: string; provider: "github" | "linear" }[]

    constructor(
        options: { servers?: ("github" | "linear")[]; remote?: string | null; files?: Record<string, string> } = {},
    ) {
        this.root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "guided-setup-")))
        this.git("init", "-q", "-b", "main")
        this.git("config", "core.excludesFile", "/dev/null")
        const remote = options.remote === undefined ? "https://github.com/acme/example.git" : options.remote
        if (remote) this.git("remote", "add", "origin", remote)
        this.servers = (options.servers ?? ["github"]).map((provider) => ({ name: provider, provider }))
        const registrations = Object.fromEntries(
            this.servers.map(({ name, provider }) => [
                name,
                {
                    url: provider === "github" ? "https://api.githubcopilot.com/mcp/" : "https://mcp.linear.app/mcp",
                    headers: { Authorization: `Bearer \${${provider === "github" ? "GITHUB_KEY" : "LINEAR_KEY"}}` },
                },
            ]),
        )
        const files: Record<string, string> = {
            ...(this.servers.length > 0 ? { ".piton/mcp.json": JSON.stringify({ mcpServers: registrations }) } : {}),
            ...options.files,
        }
        for (const [name, content] of Object.entries(files)) this.write(name, content)
        trustRepository(this.root)
        this.git("add", "-A")
        this.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "Start")
    }

    git(...args: string[]): string {
        return cp.execFileSync("git", args, { cwd: this.root, encoding: "utf-8" }).trim()
    }

    write(name: string, content: string): void {
        fs.mkdirSync(path.dirname(path.join(this.root, name)), { recursive: true })
        fs.writeFileSync(path.join(this.root, name), content)
    }

    read(name: string): string | undefined {
        const file = path.join(this.root, name)
        return fs.existsSync(file) ? fs.readFileSync(file, "utf-8") : undefined
    }

    /** The titles asked so far. */
    get asked(): string[] {
        return this.forms.map((form) => form.title)
    }

    form(title: string): Form {
        const form = this.forms.filter((form) => form.title.includes(title)).at(-1)
        assert.ok(form, `${title} wasn't asked, only ${this.asked.join(" | ")}`)
        return form
    }

    /** A new run answers from here. */
    again(replies: Replies = {}): void {
        this.forms.length = this.approvals.length = this.saves.length = 0
        this.replies = replies
    }

    host(): SetupHost {
        return {
            cwd: this.root,
            trusted: this.trusted,
            env: this.env,
            fetch: this.trackers.fetch,
            inspect: () => inspectProjectSetup(this.root, true),
            catalog: () => catalogFor(this.servers),
            form: async (form): Promise<FormOutcome> => {
                assert.ok(this.forms.length < 40, `setup keeps asking: ${this.asked.slice(-4).join(" | ")}`)
                checkForm(form)
                this.forms.push(form)
                const key = Object.keys(this.replies).find((part) => form.title.includes(part))
                const own = key === undefined ? undefined : this.replies[key]
                const reply = Array.isArray(own) ? own.shift() : own
                return reply === "leave" ? { kind: "skipped" } : { kind: "answered", fields: filled(form, reply) }
            },
            approve: async (request) => {
                this.approvals.push(request)
                return this.approve(request)
            },
            save: async (request): Promise<SaveOutcome> => {
                assert.ok(request.files.length > 0, "the daemon refuses a save without files")
                this.saves.push(request)
                const paths = request.files.map((file) => file.path)
                assert.equal(new Set(paths).size, paths.length, "each file once, or the daemon refuses the save")
                const other = this.saved(request)
                if (other) return other
                for (const file of request.files) this.write(path.relative(this.root, file.path), file.content)
                return { outcome: "saved", files: paths }
            },
        }
    }
}
