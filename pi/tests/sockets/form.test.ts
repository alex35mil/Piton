import "../host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import { askForm, type Form } from "../../extensions/__lib/form.ts"
import { fakeDaemon } from "../agent-socket-fixture.ts"

const form: Form = { title: "Which?", asker: "extension", fields: [{ id: "name", kind: "text" }] }

describe("a form over the daemon's channel", () => {
    it("comes back as the typed outcome, or as why it can't be asked", async () => {
        for (const [line, outcome] of [
            [
                { type: "answered", fields: { name: "x" } },
                { kind: "answered", fields: { name: "x" } },
            ],
            [{ type: "skipped" }, { kind: "skipped" }],
            [{ type: "closed" }, { kind: "closed" }],
        ]) {
            const daemon = await fakeDaemon(line)
            try {
                assert.deepEqual(await askForm(daemon.session, "command", form), outcome)
                assert.deepEqual(daemon.requests, [{ type: "form", owner: "command", form }])
            } finally {
                await daemon.close()
            }
        }
        const daemon = await fakeDaemon({ type: "form_refused", message: "no title" })
        try {
            await assert.rejects(askForm(daemon.session, "run", form), /no title/)
        } finally {
            await daemon.close()
        }
    })

    it("is withdrawn when its signal aborts", async () => {
        const daemon = await fakeDaemon()
        try {
            const abort = new AbortController()
            const asking = askForm(daemon.session, "run", form, abort.signal)
            await daemon.asked
            abort.abort(new Error("cancelled"))
            await assert.rejects(asking, /cancelled/)
            await daemon.closed
        } finally {
            await daemon.close()
        }
    })
})
