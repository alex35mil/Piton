import "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { createProvider } from "@earendil-works/pi-ai"

import { sessionBilling } from "../../extensions/context/index.ts"
import { runReviewAgent } from "../../extensions/review/engine/agent.ts"
import type { ReviewerEnvironment } from "../../extensions/review/engine/model.ts"
import { executeReviewRound } from "../../extensions/review/engine/round.ts"
import { fakeDaemon } from "../agent-socket-fixture.ts"
import { factsLine } from "../host-runtime.ts"

const model = {
    id: "team:reviewer",
    name: "Reviewer",
    provider: "usage-fixture",
    api: "usage-fixture",
    baseUrl: "process://usage-fixture",
    reasoning: true,
    input: ["text" as const],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 65536,
    maxTokens: 4096,
}
const REPORT = JSON.stringify({ findings: [], signoff: "approved" })

/** An answer that's never finished. */
const ENDLESS = "endless"

/** The provider for the real reviewer: reads a file, then gives `answers`, one for each prompt. Each response costs more. */
const extension = (answers: string[]) => `
import { createProvider, createAssistantMessageEventStream } from "@earendil-works/pi-ai";
const model = ${JSON.stringify(model)};
const answers = ${JSON.stringify(answers)};
function stream(_model, context, options) {
    const prompts = context.messages.filter((m) => m.role === "user").length;
    const calls = context.messages.at(-1).role === "user";
    const n = context.messages.length;
    const content = calls
        ? [{ type: "toolCall", id: "read-" + n, name: "read", arguments: { path: "PRIVATE-FILE" } }]
        : [{ type: "text", text: answers[prompts - 1] }];
    const usage = { input: n, output: 10 * n, cacheRead: 100 * n, cacheWrite: n + 1, totalTokens: 112 * n + 1,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: n / 4 } };
    const stopReason = calls ? "toolUse" : "stop";
    const message = { role: "assistant", content, api: model.api, provider: model.provider, model: model.id,
        timestamp: Date.now(), stopReason, usage };
    const events = createAssistantMessageEventStream();
    events.push({ type: "start", partial: message });
    if (content[0].text === "endless") {
        // Something must go on, or the process ends by itself.
        const going = setInterval(() => {}, 1000);
        const error = { ...message, stopReason: "aborted", errorMessage: "aborted" };
        options.signal.addEventListener("abort", () => {
            clearInterval(going);
            events.push({ type: "error", reason: "aborted", error });
            events.end();
        });
        return events;
    }
    events.push({ type: "done", reason: stopReason, message });
    events.end();
    return events;
}
const auth = { apiKey: { name: "Fixture", check: async () => ({ type: "api_key", source: "fixture" }),
    resolve: async () => ({ auth: { apiKey: "fixture-only" }, source: "fixture" }) } };
export default (pi) => pi.registerProvider(createProvider({
    id: model.provider, auth, models: [model], api: { stream, streamSimple: stream } }));
`

type Totals = { input: number; output: number; cacheRead: number; cacheWrite: number; cost: number }
const COUNTS = ["input", "output", "cacheRead", "cacheWrite", "cost"] as const

/** What the reviewer's own conversation in `directory` used so far, by pi's rule. */
function conversationTotals(directory: string): Totals {
    const [file] = fs.readdirSync(directory)
    const lines = fs.readFileSync(path.join(directory, file), "utf-8").trim().split("\n")
    const totals = sessionBilling(lines.map((line) => JSON.parse(line)))
    return Object.fromEntries(COUNTS.map((key) => [key, totals[key]])) as Totals
}

/** One review by a real reviewer that gives `answers`, while the daemon answers a subagent's request with `says`. */
async function review(answers: string[], says: (op: any) => object | undefined) {
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "piton-reviewer-usage-")))
    const agentDir = path.join(root, "agent")
    const directory = path.join(root, "round")
    const extensionPath = path.join(root, "provider.ts")
    for (const folder of [agentDir, directory]) fs.mkdirSync(folder)
    fs.writeFileSync(extensionPath, extension(answers))
    fs.writeFileSync(path.join(agentDir, "settings.json"), JSON.stringify({ extensions: [extensionPath] }))
    fs.writeFileSync(path.join(agentDir, "auth.json"), "{}")
    const daemon = await fakeDaemon((request) =>
        request.type === "subagent" ? says(request.op) : factsLine("host", root),
    )
    const set = {
        PI_CODING_AGENT_DIR: agentDir,
        PITON_AGENT_SOCKET: daemon.session.socket,
        PITON_AGENT_TOKEN: daemon.session.token,
    }
    const previous = Object.fromEntries(Object.keys(set).map((name) => [name, process.env[name]]))
    const script = process.argv[1]
    Object.assign(process.env, set)
    process.argv[1] = fs.realpathSync(path.resolve("node_modules/.bin/pi"))
    const unused = () => {
        throw new Error("the invoking process must not generate")
    }
    const provider = createProvider({
        id: model.provider,
        auth: {
            apiKey: {
                name: "Fixture",
                check: async () => ({ type: "api_key" as const, source: "fixture" }),
                resolve: async () => ({ auth: { apiKey: "fixture-only" }, source: "fixture" }),
            },
        },
        models: [model],
        api: { stream: unused, streamSimple: unused },
    })
    const environment: ReviewerEnvironment = {
        main: { provider: model.provider, id: model.id, thinking: "low" },
        reviewer: async () => ({ kind: "follow" }),
        registrations: new Map([[model.provider, { kind: "native", provider }]]),
        registry: { getApiKeyAndHeaders: async () => ({ ok: true }) },
        cwd: root,
        projectTrusted: false,
        reviewCwd: root,
    }
    const totals: Totals[] = []
    const cancel = new AbortController()
    try {
        const outcome = await executeReviewRound(
            {
                environment,
                cwd: root,
                directory,
                prompt: "PRIVATE-PROMPT",
                additionalFiles: [],
                agentName: "usage",
                progressLabel: "usage",
                toolset: "files",
                signal: cancel.signal,
            },
            async (options) => {
                // Canceled as the user would, while the second answer is being written.
                let answers = 0
                const subagent = options.subagent && {
                    ...options.subagent,
                    wrote(runStarted: number, event: any) {
                        options.subagent!.wrote(runStarted, event)
                        if (event.type !== "message_start" || event.message.role !== "assistant") return
                        if (++answers === 2 && event.message.content[0]?.text === ENDLESS) cancel.abort()
                    },
                }
                const result = await runReviewAgent({ ...options, subagent })
                if (!cancel.signal.aborted) assert.equal(result.exitCode, 0, result.stderr)
                totals.push(conversationTotals(options.session.directory))
                return result
            },
        ).then(
            ({ report }) => report.signoff,
            (error: Error) => error.message.split("\n")[0],
        )
        const ops = daemon.requests
            .filter((request: any) => request.type === "subagent")
            .map((request: any) => request.op)
        return { outcome, ops, totals }
    } finally {
        process.argv[1] = script
        for (const [name, value] of Object.entries(previous))
            if (value === undefined) delete process.env[name]
            else process.env[name] = value
        await daemon.close()
        fs.rmSync(root, { recursive: true, force: true })
    }
}

const daemon = (op: any) =>
    op.kind === "started" ? { type: "subagent_started", subagent: 7 } : { type: "subagent_noted" }

/** What was reported, added up for each run. */
function runs(ops: any[]): Totals[] {
    const of = new Map<number, Totals>()
    for (const { run_started, record, subagent } of ops.filter((op) => op.kind === "reported")) {
        assert.equal(subagent, 7)
        const { usage, ...message } = record.message
        assert.deepEqual(message, {
            role: "assistant",
            provider: model.provider,
            model: model.id,
            thinkingLevel: "low",
        })
        const sum = of.get(run_started) ?? { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cost: 0 }
        for (const key of COUNTS) sum[key] += key === "cost" ? usage.cost.total : usage[key]
        of.set(run_started, sum)
    }
    return [...of.values()]
}

describe("what a reviewer used", () => {
    it("is what its own conversation says, for each of its runs", async () => {
        const { outcome, ops, totals } = await review(["not a report", REPORT], daemon)
        assert.equal(outcome, "approved")
        const [first, both] = totals
        const second = Object.fromEntries(COUNTS.map((key) => [key, both[key] - first[key]]))
        assert.ok(first.cost > 0 && second.cost > first.cost)
        assert.deepEqual(runs(ops), [first, second])
        assert.deepEqual(ops[0], {
            kind: "started",
            works_as: "review",
            model: { provider: model.provider, id: model.id },
            thinking: "low",
        })
        assert.deepEqual(ops.at(-1), { kind: "ended", subagent: 7, answered: true })
        assert.doesNotMatch(JSON.stringify(ops), /PRIVATE|not a report|signoff/)
    })

    it("counts for a review without a report too", async () => {
        const { outcome, ops, totals } = await review(["not a report", "nor this"], daemon)
        assert.match(outcome, /invalid structured report after one correction/)
        assert.equal(
            runs(ops).reduce((sum, run) => sum + run.cost, 0),
            totals[1].cost,
        )
        assert.deepEqual(ops.at(-1), { kind: "ended", subagent: 7, answered: false })
    })

    it("has the answer it was canceled in", async () => {
        const { ops, totals } = await review([ENDLESS], daemon)
        assert.equal(ops.filter((op) => op.kind === "reported").length, 2)
        assert.deepEqual(runs(ops), totals)
        assert.deepEqual(ops.at(-1), { kind: "ended", subagent: 7, answered: false })
    })

    it("holds a review up once at most when the daemon doesn't answer", async () => {
        const started = Date.now()
        const { outcome, ops } = await review([REPORT], (op) => (op.kind === "started" ? daemon(op) : undefined))
        assert.deepEqual([outcome, ops.length], ["approved", 2], "after the first silence it's told nothing more")
        assert.ok(Date.now() - started < 20_000)
    })

    it("never fails a review when the daemon refuses it", async () => {
        const refuses = () => ({ type: "subagent_refused", message: "the database is locked" })
        const unknown = await review([REPORT], refuses)
        assert.deepEqual([unknown.outcome, unknown.ops.length], ["approved", 1])
        const later = await review([REPORT], (op) => (op.kind === "started" ? daemon(op) : refuses()))
        assert.equal(later.outcome, "approved")
        assert.equal(later.ops.at(-1).kind, "ended", "it goes on telling")
    })
})
