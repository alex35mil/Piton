/**
 * What guided setup needs from outside, and how it reads a form's answer. The flow asks and saves only through a
 * `SetupHost`: a session's is piton's daemon (`index.ts` of project setup), the tests' and the dev seed's a double.
 */

import type { ApprovalOutcome, ApprovalRequest } from "../../../../extensions/__lib/approval.js"
import type { Form, FormOutcome, Given, Note, Option, Picked, Setting } from "../../../../extensions/__lib/form.js"
import type { McpToolCatalog } from "../../../../extensions/__lib/mcp.js"
import type { SaveOutcome, SaveRequest } from "../../../../extensions/__lib/save.js"
import type { inspectProjectSetup } from "../index.js"

/** What setup found in the repository, before it asks anything. */
export type Snapshot = Awaited<ReturnType<typeof inspectProjectSetup>>

export interface SetupHost {
    cwd: string
    /** Whether the project is trusted: only then do its own MCP servers load. */
    trusted: boolean
    /** Where the trackers' keys are read, by the variable a server names. */
    env: NodeJS.ProcessEnv
    signal?: AbortSignal
    fetch?: typeof fetch
    inspect(): Promise<Snapshot>
    /** The tools of the servers connected now. */
    catalog(): McpToolCatalog
    form(form: Form): Promise<FormOutcome>
    approve(request: ApprovalRequest): Promise<ApprovalOutcome>
    save(request: SaveRequest): Promise<SaveOutcome>
}

/** The provider operations' options, from the host. */
export function providerOptions(host: SetupHost) {
    return { cwd: host.cwd, env: host.env, fetch: host.fetch, signal: host.signal }
}

/** Something the user has to settle outside the forms, or with the agent's help. The answers so far are kept. */
export class NeedsHelp extends Error {}

/** A form's answer, by field. A field that didn't show has no value. */
export class Answers {
    constructor(private readonly fields: Record<string, Given>) {}

    /** A text without the space around it; nothing when it's empty. */
    text(id: string): string | undefined {
        const value = this.fields[id]
        return typeof value === "string" && value.trim() ? value.trim() : undefined
    }

    /** The options chosen in a field that takes several; nothing when it didn't show. */
    several(id: string): string[] | undefined {
        const value = this.fields[id]
        return Array.isArray(value) ? value : undefined
    }

    /** A choice's value: its option's id, or what the user typed instead. */
    choice(id: string): string | undefined {
        const value = this.fields[id]
        if (typeof value !== "object" || Array.isArray(value)) return undefined
        if ("option" in value && typeof value.option === "string") return value.option
        return "own" in value && typeof value.own === "string" ? value.own.trim() : undefined
    }

    /** The value of row `row` of the settings `id`. */
    row(id: string, row: string): Picked | undefined {
        const value = this.fields[id]
        if (typeof value !== "object" || Array.isArray(value) || "option" in value || "own" in value) return undefined
        return (value as Record<string, Picked>)[row]
    }

    /** The option that row has, by its id. */
    option(id: string, row: string): string | undefined {
        const picked = this.row(id, row)
        return picked && "option" in picked ? picked.option : undefined
    }

    /** What the user typed for that row instead of choosing an option. */
    own(id: string, row: string): string | undefined {
        const picked = this.row(id, row)
        return picked && "own" in picked ? picked.own.trim() : undefined
    }
}

/** Asks one form of setup. Nothing when the user left it: what they answered before is kept. */
export async function ask(host: SetupHost, form: Omit<Form, "asker">): Promise<Answers | undefined> {
    const outcome = await host.form({ send: "Continue", dismiss: "Later", ...form, asker: "extension" })
    switch (outcome.kind) {
        case "answered":
            return new Answers(outcome.fields)
        case "skipped":
        case "closed":
            return undefined
    }
}

/** A row of a `settings` field that starts at the option `chosen`, or makes the user choose without one. */
export function row(
    id: string,
    label: string,
    options: Option[],
    chosen: string | undefined,
    more: { description?: string; own?: boolean } = {},
): Setting {
    return { id, label, options, ...(chosen === undefined ? {} : { chosen: { option: chosen } }), ...more }
}

/** A row that's a yes or a no. */
export function yesNo(
    id: string,
    label: string,
    on: boolean,
    more: { description?: string; yes?: Option["reveals"] } = {},
) {
    const { description, yes } = more
    const options: Option[] = [
        { id: "yes", label: "Yes", ...(yes ? { reveals: yes } : {}) },
        { id: "no", label: "No" },
    ]
    return row(id, label, options, on ? "yes" : "no", { description })
}

export const warnings = (texts: readonly string[]): Note[] => texts.map((text) => ({ text, tone: "warning" }))

/** A list the user types, such as "API, Web, Docs". */
export function listed(text: string | undefined): string[] {
    const names = (text ?? "").split(/[,\n]/).map((name) => name.trim())
    return [...new Set(names.filter(Boolean))]
}

/** The names used more than once, ignoring case. */
export function repeated(names: readonly string[]): string[] {
    const seen = new Set<string>()
    return names.filter((name) => {
        const key = name.toLowerCase()
        return seen.has(key) || !seen.add(key)
    })
}
