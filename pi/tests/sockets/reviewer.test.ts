import "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { reviewerEnvironment, resolveReviewerLaunch } from "../../extensions/review/engine/model.ts"
import { fakeDaemon } from "../agent-socket-fixture.ts"
import { factsLine } from "../host-runtime.ts"

describe("the reviewer a session has", () => {
    it("is asked of the daemon for each review, and a review's own model wins", async () => {
        const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "piton-reviewer-"))
        const answer: Record<string, unknown> = { ...factsLine("host", cwd) }
        const daemon = await fakeDaemon(answer)
        const previous = { socket: process.env.PITON_AGENT_SOCKET, token: process.env.PITON_AGENT_TOKEN }
        process.env.PITON_AGENT_SOCKET = daemon.session.socket
        process.env.PITON_AGENT_TOKEN = daemon.session.token
        try {
            const environment = reviewerEnvironment(
                {
                    cwd,
                    isProjectTrusted: () => false,
                    model: { provider: "openai-codex", id: "gpt-5.3-codex" },
                    modelRegistry: {
                        getRegisteredProviderIds: () => [],
                        getApiKeyAndHeaders: async () => ({ ok: true }),
                    },
                    thinkingLevel: "high",
                } as unknown as Parameters<typeof reviewerEnvironment>[0],
                cwd,
            )
            const model = async (own?: string) => {
                const launch = await resolveReviewerLaunch(environment, own)
                return [`${launch.provider}/${launch.model}`, launch.thinking]
            }
            answer.reviewers = [{ kind: "follow", thinking: "low" }]
            assert.deepEqual(await model(), ["openai-codex/gpt-5.3-codex", "low"])
            answer.reviewers = [{ kind: "fixed", model: { provider: "zai", id: "glm-4.7" } }]
            assert.deepEqual(await model(), ["zai/glm-4.7", undefined])
            assert.deepEqual(await model("openai-codex/gpt-5.3-codex"), ["openai-codex/gpt-5.3-codex", undefined])
            assert.deepEqual(daemon.requests, [{ type: "facts" }, { type: "facts" }])
        } finally {
            if (previous.socket === undefined) delete process.env.PITON_AGENT_SOCKET
            else process.env.PITON_AGENT_SOCKET = previous.socket
            if (previous.token === undefined) delete process.env.PITON_AGENT_TOKEN
            else process.env.PITON_AGENT_TOKEN = previous.token
            await daemon.close()
            fs.rmSync(cwd, { recursive: true, force: true })
        }
    })
})
