import "../host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import { requestSave, type SaveOutcome, type SaveRequest } from "../../extensions/__lib/save.ts"
import { fakeDaemon } from "../agent-socket-fixture.ts"

const request: SaveRequest = {
    title: "Save this setup?",
    asker: { kind: "extension", reason: "you chose it" },
    files: [
        { path: "/w/.piton/config.toml", content: "a = 1\n" },
        { path: "/w/.gitignore", content: "target\n" },
    ],
}

describe("a save over the daemon's channel", () => {
    it("sends every file at once and comes back as the typed outcome", async () => {
        const outcomes: SaveOutcome[] = [
            { outcome: "saved", files: ["/w/.piton/config.toml", "/w/.gitignore"] },
            { outcome: "denied", reason: "not yet" },
            { outcome: "changed", files: ["/w/.gitignore"] },
            { outcome: "failed", file: "/w/.gitignore", reason: "full", left: [] },
            { outcome: "refused", reason: "outside" },
            { outcome: "not_answered", reason: "nobody" },
        ]
        for (const outcome of outcomes) {
            const daemon = await fakeDaemon({ type: "save", ...outcome })
            try {
                assert.deepEqual(await requestSave(daemon.session, request), outcome)
                assert.deepEqual(daemon.requests, [{ type: "save", ...request }])
            } finally {
                await daemon.close()
            }
        }
    })

    it("rejects when the session ends, and is withdrawn when its signal aborts", async () => {
        const ended = await fakeDaemon({ type: "ended" })
        try {
            await assert.rejects(requestSave(ended.session, request), /session ended/)
        } finally {
            await ended.close()
        }
        const daemon = await fakeDaemon()
        try {
            const abort = new AbortController()
            const saving = requestSave(daemon.session, request, abort.signal)
            await daemon.asked
            abort.abort(new Error("cancelled"))
            await assert.rejects(saving, /cancelled/)
            await daemon.closed
        } finally {
            await daemon.close()
        }
    })
})
