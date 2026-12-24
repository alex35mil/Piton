import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { SessionChannel, UserRequest } from "../extensions/__lib/agent.ts"
import userRequest, { registerUserRequestTool, USER_REQUEST_TOOL } from "../extensions/user-request/index.ts"
import { goOn, setWaitReporter, waitForUser } from "../workflows/extensions/__lib/user-wait.ts"
import { planNeedsAcceptance } from "../workflows/extensions/review/index.ts"
import { reviewCycleEnds } from "../workflows/extensions/review/pass.ts"

// The daemon's side: cli/src/session/user_request.rs and cli/tests/e2e/notifications.mjs.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

function collect(register: (pi: ExtensionAPI) => void): ToolDefinition[] {
    const tools: ToolDefinition[] = []
    register({ registerTool: (t: ToolDefinition) => void tools.push(t) } as unknown as ExtensionAPI)
    return tools
}

describe("request_user", () => {
    it("tells the daemon why the agent stops, and the agent to end its turn", async () => {
        const sent: UserRequest[] = []
        const [tool] = collect((pi) =>
            registerUserRequestTool(pi, session, async (_session, request) => void sent.push(request)),
        )
        assert.equal(tool.name, USER_REQUEST_TOOL)
        const request = { reason: "blocked", headline: "No push key", context: "Create one at Apple." }
        const out = await tool.execute("c", request as never, undefined, undefined, {} as never)
        assert.deepEqual(sent, [request])
        assert.match((out.content[0] as { text: string }).text, /end the turn/)
    })

    it("isn't there outside a session piton's daemon launched", () => {
        assert.deepEqual(collect(userRequest), [])
    })
})

describe("the workflow's waits", () => {
    it("never fail the step when the daemon can't be told", async () => {
        setWaitReporter(async () => {
            throw new Error("no daemon")
        })
        try {
            await waitForUser("plan")
            await goOn()
        } finally {
            setWaitReporter(undefined)
        }
    })

    it("start for a plan when its review cycle ends, not when its fixes are still to be verified", () => {
        const review = { kind: "review" } as const
        const verification = { kind: "verification", of: { entry: "plan-001" } } as unknown as Parameters<
            typeof reviewCycleEnds
        >[0]
        assert.equal(reviewCycleEnds(review, "approved"), true)
        assert.equal(reviewCycleEnds(review, "blocked"), false)
        assert.equal(reviewCycleEnds(verification, "blocked"), true)
    })

    it("cover a plan that lists Tasks, never a plain Task's, which waits at its gate", () => {
        const directory = fs.mkdtempSync(path.join(os.tmpdir(), "user-wait-"))
        try {
            fs.writeFileSync(path.join(directory, "plan.md"), "# Fix\n\n## Overview\n\nOne change.\n")
            assert.equal(planNeedsAcceptance(directory), false)
            fs.writeFileSync(
                path.join(directory, "plan.md"),
                "# Fix\n\n## Overview\n\nTwo.\n\n## Subtasks\n\n### One\n",
            )
            assert.equal(planNeedsAcceptance(directory), true)
            fs.rmSync(path.join(directory, "plan.md"))
            fs.writeFileSync(path.join(directory, "epic.md"), "# Epic\n\n## Overview\n\nAll.\n\n## Tasks\n\n### One\n")
            assert.equal(planNeedsAcceptance(directory), true)
        } finally {
            fs.rmSync(directory, { recursive: true, force: true })
        }
    })
})
