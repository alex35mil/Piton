import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { SessionChannel } from "../extensions/__lib/agent.ts"
import { ASK_TOOL, type Form, type FormOutcome, type FormOwner, PROJECT_SETUP_TOOL } from "../extensions/__lib/form.ts"
import ask, { type AskParameters, registerAskTool } from "../extensions/ask/index.ts"
import { daemonDecides } from "../extensions/permissions/index.ts"

// The daemon's side: cli/src/agent/form.rs and cli/tests/e2e/view.mjs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

/** Calls the tool with `params`, the user answering `outcome`: what the daemon got, and what the agent reads. */
async function call(params: AskParameters, outcome: FormOutcome) {
    const sent: { owner: FormOwner; form: Form }[] = []
    let tool: ToolDefinition | undefined
    registerAskTool(
        { registerTool: (definition: ToolDefinition) => (tool = definition) } as unknown as ExtensionAPI,
        session,
        async (_session, owner, form) => {
            sent.push({ owner, form })
            return outcome
        },
    )
    const out = await tool!.execute("c", params as never, undefined, undefined, {} as never)
    return { sent, text: (out.content[0] as { text: string }).text, details: out.details }
}

const answered = (fields: Extract<FormOutcome, { kind: "answered" }>["fields"]): FormOutcome => ({
    kind: "answered",
    fields,
})

describe("ask", () => {
    it("sends every kind of field as the run's form, its options by their labels", async () => {
        const options = [{ label: "Parser", description: "The rest needs it." }, { label: "CLI" }]
        const { sent, text } = await call(
            {
                question: "Which first?",
                explanation: "Both are unblocked.",
                fields: [
                    { kind: "choice", id: "task", options, recommended: "Parser" },
                    { kind: "choices", id: "areas", options, chosen: ["CLI"] },
                    { kind: "text", id: "name", optional: true },
                    { kind: "settings", id: "map", settings: [{ id: "done", label: "Done", options, chosen: "CLI" }] },
                ],
            },
            answered({ task: { own: "Docs" }, areas: [], name: "", map: { done: { option: "CLI" } } }),
        )
        assert.equal(sent[0].owner, "run")
        const { form } = sent[0]
        assert.deepEqual([form.title, form.asker, form.reason], ["Which first?", "agent", "Both are unblocked."])
        const wire = JSON.parse(JSON.stringify(form.fields))
        const plain = (recommended: boolean) => [
            { id: "Parser", ...options[0], recommended },
            { id: "CLI", ...options[1], recommended: false },
        ]
        assert.deepEqual(wire, [
            // Marked, not chosen: the user chooses, or says something else.
            { id: "task", kind: "choice", options: plain(true), own: true },
            { id: "areas", kind: "choices", options: plain(false), chosen: ["CLI"] },
            { id: "name", kind: "text", required: false },
            {
                id: "map",
                kind: "settings",
                settings: [{ id: "done", label: "Done", options: plain(false), chosen: { option: "CLI" } }],
            },
        ])
        assert.deepEqual(JSON.parse(text).task, { own: "Docs" })
    })

    it("asks a lone text under the agent's id", async () => {
        const { sent, details } = await call(
            { question: "Name?", fields: [{ kind: "text", id: "name" }] },
            answered({ name: "Piton" }),
        )
        assert.equal(sent[0].form.fields?.[0].id, "name")
        assert.deepEqual(details, { outcome: "answered", answer: { name: "Piton" } })
    })

    it("tells the agent when the user skipped it", async () => {
        const { text, details } = await call(
            { question: "Name?", fields: [{ kind: "text", id: "name" }] },
            { kind: "skipped" },
        )
        assert.match(text, /skipped/)
        assert.deepEqual(details, { outcome: "skipped" })
    })

    it("refuses a recommendation that isn't an option", async () => {
        const fields: AskParameters["fields"] = [
            { kind: "choice", id: "task", options: [{ label: "A" }], recommended: "B" },
        ]
        await assert.rejects(call({ question: "Which?", fields }, { kind: "skipped" }), /recommended/)
    })

    it("never asks whether it may ask", () => {
        assert.ok(daemonDecides(ASK_TOOL))
        assert.ok(daemonDecides(PROJECT_SETUP_TOOL))
    })

    it("isn't there outside a session piton's daemon launched", () => {
        const names: string[] = []
        ask({ registerTool: (tool: ToolDefinition) => names.push(tool.name) } as unknown as ExtensionAPI)
        assert.deepEqual(names, [])
    })
})
