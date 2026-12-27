/**
 * A form for the user: code in pi's process sends a question with typed fields to piton's daemon, which shows it in every
 * client, and gets the typed answer back. It never times out and approves nothing. The daemon's side, which checks both
 * the form and the answer, is `cli/src/agent/form.rs`; the parts are its question model's (`cli/src/session/question/`).
 */

import { send, type SessionChannel } from "./agent.js"

/** The tool the agent asks with. */
export const ASK_TOOL = "ask"

/** The workflows' tool that asks project setup's forms and approvals. */
export const PROJECT_SETUP_TOOL = "run_project_setup"

/** The tool the agent has one of a mockup's variants picked with. */
export const PICK_VARIANT_TOOL = "pick_variant"

/**
 * The tools that only ask the user, and do nothing the user didn't answer or approve there. Here so the permissions
 * extension can leave them alone without importing them.
 */
export const ASKING_TOOLS: readonly string[] = [ASK_TOOL, PROJECT_SETUP_TOOL, PICK_VARIANT_TOOL]

/** A choice's value: an option by its id, or the user's own answer. */
export type Picked = { option: string } | { own: string }

export interface Note {
    text: string
    tone?: "plain" | "warning" | "loss"
}

export interface Detail {
    title: string
    lines: string[]
}

/** An option. Two in one choice never share a label: pi's own dialogs tell them apart by it. */
export interface Option {
    id: string
    label: string
    description?: string
    recommended?: boolean
    /** What the form also shows while it's chosen. */
    reveals?: { title?: string; notes?: Note[]; details?: Detail[]; fields?: Field[] }
}

export interface Choice {
    options: Option[]
    /** What's chosen as the form opens; without it the user has to choose. */
    chosen?: Picked
    /** Whether the user can type an answer of their own. */
    own?: boolean
}

/** One row of a `settings` field. */
export interface Setting extends Choice {
    id: string
    label: string
    description?: string
}

/** Something to fill in. Its id is unique in the form, the revealed fields included. */
export type Field = { id: string; label?: string } & (
    | ({ kind: "choice" } & Choice)
    | { kind: "choices"; options: Option[]; chosen?: string[] }
    | { kind: "text"; value?: string; placeholder?: string; multiline?: boolean; required?: boolean }
    | { kind: "settings"; settings: Setting[] }
)

export interface Form {
    /** What's asked, in one line. */
    title: string
    asker: "agent" | "extension"
    /** Why it's asked, or what the user should know to answer. */
    reason?: string
    notes?: Note[]
    details?: Detail[]
    /** A web page to open. */
    link?: string
    fields?: Field[]
    /** What its two answers are called: "Send" and "Skip" without them. */
    send?: string
    dismiss?: string
}

/** A field's value: a text, the chosen options' ids, a choice's, or the settings' by row. */
export type Given = string | string[] | Picked | Record<string, Picked>

export type FormOutcome =
    /** Every field that showed, by its id. */
    | { kind: "answered"; fields: Record<string, Given> }
    /** The user chose not to answer. */
    | { kind: "skipped" }
    /** It closed unanswered: its run was cancelled or ended, or the session did. */
    | { kind: "closed" }

/** Whose the form is: the run's, and it ends with it, or a command's the user ran, which outlives runs. */
export type FormOwner = "run" | "command"

type FormLine =
    | { type: "answered"; fields: Record<string, Given> }
    | { type: "skipped" }
    | { type: "closed" }
    | { type: "form_refused"; message: string }

/**
 * Asks the user `form` and waits, however long they take. `signal` withdraws it: it leaves every client, and this rejects.
 * Rejects too when the daemon refuses the form, with why.
 */
export function askForm(
    session: SessionChannel,
    owner: FormOwner,
    form: Form,
    signal?: AbortSignal,
): Promise<FormOutcome> {
    return send<FormLine, FormOutcome>(
        session,
        { type: "form", owner, form },
        (line) => {
            switch (line.type) {
                case "answered":
                    return { done: { kind: "answered", fields: line.fields } }
                case "skipped":
                    return { done: { kind: "skipped" } }
                case "closed":
                    return { done: { kind: "closed" } }
                case "form_refused":
                    throw new Error(`the question can't be asked: ${line.message}`)
            }
        },
        signal,
    )
}
