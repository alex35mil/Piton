import "../host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { SandboxLimits } from "../../extensions/__lib/agent.ts"
import { limitsOf } from "../../extensions/app-control/simulator/containment.ts"
import { fakeDaemon } from "../agent-socket-fixture.ts"

describe("the limits an app is contained with", () => {
    /** What a session whose daemon answers `line` gets, asking nothing else. */
    async function limitsFrom(line: object): Promise<SandboxLimits> {
        const daemon = await fakeDaemon(line)
        try {
            const limits = await limitsOf(daemon.session)
            assert.deepEqual(daemon.requests, [{ type: "sandbox_limits" }])
            return limits
        } finally {
            await daemon.close()
        }
    }

    it("are what the daemon says the session's sandbox closes, and none for a host session", async () => {
        const limits: SandboxLimits = {
            network: "closed",
            listening: "closed",
            closed_to_reading: [{ kind: "subpath", path: "/opt/secrets" }],
        }
        assert.deepEqual(await limitsFrom({ type: "sandboxed", ...limits }), limits)
        assert.deepEqual(await limitsFrom({ type: "not_sandboxed" }), {
            network: "open",
            listening: "open",
            closed_to_reading: [],
        })
    })

    it("are never guessed: without the daemon's answer there are none", async () => {
        const refused = { type: "refused", why: "invalid", message: "unknown request" }
        await assert.rejects(limitsFrom(refused), /unknown request/)
        await assert.rejects(limitsFrom({ type: "ended" }), /ended/)
    })
})
