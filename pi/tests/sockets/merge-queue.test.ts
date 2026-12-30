import "../host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import { askMergeTurn, leaveMergeQueue } from "../../extensions/__lib/agent.ts"
import { fakeDaemon } from "../agent-socket-fixture.ts"

describe("the merge queue's requests", () => {
    const ask = { directory: "/p/tasks/1-t", repository: "o/r", target: "main", asked_by: "ship_task" as const }

    it("asks for the turn, and says who is ahead", async () => {
        for (const [line, turn] of [
            [{ type: "merge_turn_yours" }, { state: "yours" }],
            [
                { type: "merge_turn_waiting", ahead: 2, first: "#1 A" },
                { state: "waiting", ahead: 2, first: "#1 A" },
            ],
        ]) {
            const daemon = await fakeDaemon(line)
            try {
                assert.deepEqual(await askMergeTurn(daemon.session, ask), turn)
                assert.deepEqual(daemon.requests, [{ type: "merge_turn", op: { kind: "ask", ...ask } }])
            } finally {
                await daemon.close()
            }
        }
    })

    it("leaves the line, and fails when the daemon does", async () => {
        const daemon = await fakeDaemon({ type: "merge_queue_left", was: true })
        const failing = await fakeDaemon({ type: "merge_turn_failed", message: "no database" })
        try {
            assert.equal(await leaveMergeQueue(daemon.session, ask.directory), true)
            assert.deepEqual(daemon.requests, [{ type: "merge_turn", op: { kind: "leave", directory: ask.directory } }])
            await assert.rejects(askMergeTurn(failing.session, ask), /no database/)
        } finally {
            await daemon.close()
            await failing.close()
        }
    })
})
