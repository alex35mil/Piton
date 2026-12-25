/**
 * Ask Extension
 *
 * `ask`: the agent asks the user to choose or fill something in, through a form piton's daemon shows in every client
 * (`__lib/form.ts`), and gets the typed answer as the tool's result. The run waits for it. Outside a session piton's
 * daemon launched, nothing is registered.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { type Static, Type } from "typebox"

import { channel, type SessionChannel } from "../__lib/agent.js"
import { ASK_TOOL, askForm, type Field, type Form, type Given, LONE_TEXT, type Option } from "../__lib/form.js"

const kind = <K extends string>(name: K) => Type.Enum([name], { type: "string" })

const id = Type.String({ minLength: 1, description: "Names its answer in the result" })
const label = Type.Optional(
    Type.String({ description: "Shown above it; leave it out when the question already says it" }),
)
const options = Type.Array(
    Type.Object({
        label: Type.String({ minLength: 1, description: "A few words, different from the other options'" }),
        description: Type.Optional(Type.String({ description: "What choosing it means, in a short sentence" })),
    }),
    { minItems: 1 },
)

const FieldSchema = Type.Union([
    Type.Object(
        {
            kind: kind("choice"),
            id,
            label,
            options,
            recommended: Type.Optional(Type.String({ description: "The label of the option you recommend" })),
            own: Type.Optional(
                Type.Boolean({ description: "Whether the user can type an answer of their own (default true)" }),
            ),
        },
        { description: "One of a few options" },
    ),
    Type.Object(
        {
            kind: kind("choices"),
            id,
            label,
            options,
            chosen: Type.Optional(Type.Array(Type.String(), { description: "The labels already on" })),
        },
        { description: "Any number of the options" },
    ),
    Type.Object(
        {
            kind: kind("text"),
            id,
            label,
            value: Type.Optional(Type.String({ description: "What it already holds" })),
            placeholder: Type.Optional(Type.String()),
            multiline: Type.Optional(Type.Boolean()),
            optional: Type.Optional(Type.Boolean({ description: "Whether it may stay empty (default false)" })),
        },
        { description: "A text" },
    ),
    Type.Object(
        {
            kind: kind("settings"),
            id,
            label,
            settings: Type.Array(
                Type.Object({
                    id,
                    label: Type.String({ minLength: 1 }),
                    description: Type.Optional(Type.String()),
                    options,
                    chosen: Type.String({ description: "The label of the option it starts on" }),
                    own: Type.Optional(
                        Type.Boolean({ description: "Whether the user can type a value of their own (default false)" }),
                    ),
                }),
                { minItems: 1 },
            ),
        },
        { description: "A few settings with their values already chosen, so the user changes only what's wrong" },
    ),
])

const Parameters = Type.Object({
    question: Type.String({ minLength: 1, description: "What you ask, in one short plain line" }),
    explanation: Type.Optional(
        Type.String({ description: "What the user needs to know to answer, in a sentence or two" }),
    ),
    fields: Type.Array(FieldSchema, { minItems: 1, description: "What they fill in, usually one" }),
})
export type AskParameters = Static<typeof Parameters>
type AskField = AskParameters["fields"][number]

/** Options go by their labels, so the answer names them as the agent did. */
function optionsOf(options: { label: string; description?: string }[], recommended?: string): Option[] {
    return options.map(({ label, description }) => ({
        id: label,
        label,
        description,
        recommended: label === recommended,
    }))
}

function fieldOf(field: AskField): Field {
    const { id, label } = field
    switch (field.kind) {
        case "choice": {
            const { recommended } = field
            if (recommended !== undefined && !field.options.some((option) => option.label === recommended))
                throw new Error(`the recommended option of \`${id}\` isn't one of its options: ${recommended}`)
            // Marked, never chosen in advance: the user chooses.
            return { id, label, kind: "choice", options: optionsOf(field.options, recommended), own: field.own ?? true }
        }
        case "choices":
            return { id, label, kind: "choices", options: optionsOf(field.options), chosen: field.chosen }
        case "text": {
            const { value, placeholder, multiline } = field
            return { id, label, kind: "text", value, placeholder, multiline, required: !field.optional }
        }
        case "settings": {
            const settings = field.settings.map(({ options, chosen, ...setting }) => ({
                ...setting,
                options: optionsOf(options),
                chosen: { option: chosen },
            }))
            return { id, label, kind: "settings", settings }
        }
    }
}

/** The form for what the agent asks, and its answer under the agent's own ids. */
export function formOf({ question, explanation, fields }: AskParameters): {
    form: Form
    read: (answered: Record<string, Given>) => Record<string, Given>
} {
    const form = (fields: Field[]): Form => ({ title: question, asker: "agent", reason: explanation, fields })
    const [only, ...others] = fields
    if (only?.kind !== "text" || others.length > 0) return { form: form(fields.map(fieldOf)), read: (given) => given }
    // A lone text can be answered from a notification, under the id the apps send it with.
    return {
        form: form([{ ...fieldOf(only), id: LONE_TEXT }]),
        read: (given) => ({ [only.id]: given[LONE_TEXT] }),
    }
}

export function registerAskTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    ask: typeof askForm = askForm,
): void {
    pi.registerTool({
        name: ASK_TOOL,
        label: "ask",
        description:
            "Ask the user when a few concrete answers settle it now: they pick or fill in a short form, and their answer is the result. Your run waits for it, however long they take, and they may skip it. Ask only what you can't find out yourself and what changes what you do next, everything at once. When you stop and they have to look at something first, use request_user; when it's a conversation, write plain text and end the turn. It approves nothing: never ask here for what a permission rule or a workflow gate decides (running a command, submitting, merging).",
        parameters: Parameters,
        async execute(_id, params, signal) {
            const { form, read } = formOf(params)
            const outcome = await ask(session, "run", form, signal)
            const result = (text: string, details: object) => ({ content: [{ type: "text" as const, text }], details })
            switch (outcome.kind) {
                case "answered": {
                    const answer = read(outcome.fields)
                    return result(JSON.stringify(answer), { outcome: "answered", answer })
                }
                case "skipped":
                    return result(
                        "The user skipped the question. Go on with your best judgment and say what you assumed, or end the turn if you can't go on without an answer. Don't ask it again.",
                        { outcome: "skipped" },
                    )
                case "closed":
                    return result("The question closed without an answer: the run was cancelled.", {
                        outcome: "closed",
                    })
            }
        },
    })
}

export default function ask(pi: ExtensionAPI): void {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            registerAskTool(pi, session)
    }
}
