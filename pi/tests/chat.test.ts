import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { createEventBus, SessionManager, type ExtensionAPI, type ToolDefinition } from "@earendil-works/pi-coding-agent"

import { describeChatRefusal, type ChatAgent, type ChatSettings } from "../extensions/__lib/agent.ts"
import { type ApprovalOutcome, type ApprovalRequest } from "../extensions/__lib/approval.ts"
import { gatherContributions } from "../extensions/piton-context/index.ts"
import chat, { registerChat } from "../extensions/chat/index.ts"
import {
    CARRY_OVER_TYPE,
    carryOver,
    carryOverText,
    conversationStarted,
    PreviousSession,
    readConversation,
} from "../extensions/chat/carry-over.ts"
import skillCommands from "../extensions/skill-commands/index.ts"
import { exactTime, localTime, parseTime } from "../extensions/__lib/time.ts"
import { hitLine } from "../extensions/chat/history.ts"
import { MemoryCache, memoryContribution, registerMemoryTools } from "../extensions/chat/memory.ts"
import {
    managerTitle,
    roleContribution,
    roleInstructionsContribution,
    type RoleInstructionFiles,
} from "../extensions/chat/role.ts"
import { type RoleFiles } from "../extensions/__lib/settings.ts"

/** A role's files as read; none by default. */
const read = (files: Partial<RoleFiles>) => (): RoleInstructionFiles => ({
    kind: "read",
    files: { append: [], ...files },
})
const none = read({})
import { cut, summaryText, type CutDetails } from "../extensions/chat/safety-net.ts"
import { gapText, STAMP, stamp, stamped, stamps } from "../extensions/chat/stamp.ts"

/** The stamp cases the daemon reads back too (`cli/src/chat/stamp.rs`). */
const stampCases = JSON.parse(fs.readFileSync(new URL("./fixtures/chat-stamps.json", import.meta.url), "utf-8")) as {
    pattern: string
    stamp: string
    cases: { typed: string; stamped: string; by: "extension" | "pi" }[]
}

const MINUTE = 60_000
const HOUR = 60 * MINUTE

const usage = {
    input: 1,
    output: 1,
    cacheRead: 0,
    cacheWrite: 0,
    totalTokens: 2,
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
}
const user = (text: string, timestamp: number) => ({
    role: "user" as const,
    content: [{ type: "text" as const, text }],
    timestamp,
})
const assistant = (content: unknown[], timestamp: number) =>
    ({
        role: "assistant",
        content,
        api: "openai-completions",
        provider: "fixture",
        model: "fixture",
        stopReason: "stop",
        usage,
        timestamp,
    }) as never
const toolResult = (id: string, timestamp: number) =>
    ({ role: "toolResult", toolCallId: id, toolName: "t", content: [text("out")], isError: false, timestamp }) as never
const text = (value: string) => ({ type: "text", text: value })
const toolCall = (name: string, args: object) => ({ type: "toolCall", id: `c-${name}`, name, arguments: args })

function rotating(overrides: Partial<Extract<ChatSettings, { kind: "rotating" }>> = {}): ChatSettings {
    return {
        kind: "rotating",
        idle_gap: 30 * MINUTE,
        context_budget: { kind: "tokens", tokens: 30_000 },
        carry_over: { exchanges: 2, message_length: 2000 },
        timestamps: true,
        history_search: { state: "on", results: 5, result_length: 400 },
        memory: { budget: 1500, write_mode: "save-explicit" },
        ...overrides,
    }
}

/** What the extension registers for `subject` with `settings`: its tools, events, and `<piton>` parts. */
function registered(settings: ChatSettings, subject: ChatAgent = { kind: "app" }) {
    const tools: ToolDefinition[] = []
    const events: string[] = []
    const bus = createEventBus()
    const pi = {
        events: bus,
        on: (event: string) => void events.push(event),
        registerTool: (definition: ToolDefinition) => tools.push(definition),
    } as unknown as ExtensionAPI
    registerChat(pi, { kind: "session", socket: "/nowhere", token: "t" }, subject, settings)
    const parts = gatherContributions({ events: bus }, "/w").map((c) => c.id)
    return { tools: tools.map((t) => t.name).sort(), events, parts }
}

describe("chat extension", () => {
    describe("stamp", () => {
        it("says the local time with its offset and the gap", () => {
            const now = new Date(2026, 11, 14, 15, 20)
            assert.match(localTime(now), /^2026-12-14 15:20 [+-]\d{2}:\d{2}$/)
            assert.match(stamp(now, now.getTime() - 2 * HOUR), /, 2 h since/)
            assert.match(stamp(now, undefined), /first message/)
        })

        it("words gaps from under a minute to days", () => {
            assert.equal(gapText(10_000), "<1 min")
            assert.equal(gapText(5 * MINUTE), "5 min")
            assert.equal(gapText(90 * MINUTE), "1.5 h")
            assert.equal(gapText(14 * HOUR), "14 h")
            assert.equal(gapText(36 * HOUR), "1.5 d")
            assert.equal(gapText(12 * 24 * HOUR), "12 d")
        })

        it("leads the message, or ends a slash command so pi still expands it", () => {
            const now = new Date(2026, 11, 14, 15, 20)
            assert.ok(stamped("hello", now, undefined).startsWith("[2026-12-14 15:20"))
            assert.ok(stamped("hello", now, undefined).endsWith("]\nhello"))
            assert.ok(stamped("/skill:task go", now, undefined).startsWith("/skill:task go\n[2026-12-14 15:20"))
        })

        it("writes the stamps the daemon reads back", () => {
            const now = new Date(2026, 11, 14, 15, 20)
            assert.equal(stampCases.pattern, STAMP)
            assert.match(stampCases.stamp, new RegExp(`^${STAMP}$`))
            const line = stamp(now, now.getTime() - 2 * HOUR)
            for (const c of stampCases.cases.filter((c) => c.by === "extension")) {
                assert.equal(stamped(c.typed, now, now.getTime() - 2 * HOUR), c.stamped.replace(stampCases.stamp, line))
            }
        })

        it("leads what a skill's command becomes, whichever extension pi runs first", async () => {
            const file = path.join(os.tmpdir(), "no-such-skill.md")
            const pi = () => {
                const inputs: ((event: unknown, ctx: unknown) => unknown)[] = []
                const api = {
                    events: createEventBus(),
                    on: (event: string, handler: (event: unknown, ctx: unknown) => unknown) =>
                        void (event === "input" && inputs.push(handler)),
                    registerTool() {},
                    getCommands: () => [{ name: "skill:task", source: "skill", sourceInfo: { path: file } }],
                } as unknown as ExtensionAPI
                return { inputs, api }
            }
            const inChat = pi()
            const memory = { budget: 1500, write_mode: "manual" } as const
            const nowhere = { kind: "session", socket: "/nowhere", token: "t" } as const
            const item = { id: "github:o/r#1", reference: "#1", title: "E" }
            registerChat(
                inChat.api,
                nowhere,
                { kind: "parent", source: "/p", item },
                { kind: "parent", timestamps: true, memory },
            )
            const skills = pi()
            skillCommands(skills.api)
            const ctx = { cwd: "/w", sessionManager: SessionManager.inMemory("/w") }
            for (const order of [
                [...inChat.inputs, ...skills.inputs],
                [...skills.inputs, ...inChat.inputs],
            ]) {
                for (const [typed, line] of [
                    ["/task go", "go\n\nUse the task skill."],
                    ["/skill:task", "Use the task skill."],
                ]) {
                    let text = typed
                    for (const handler of order) {
                        const result = (await handler({ type: "input", text, source: "rpc" }, ctx)) as { text?: string }
                        text = result.text ?? text
                    }
                    assert.match(text, new RegExp(`^${STAMP}\n`))
                    assert.equal(text.slice(text.indexOf("\n") + 1), line)
                }
            }
        })

        it("leaves queued input to its hand-over and never stamps twice", () => {
            assert.equal(stamps({ text: "hi", source: "rpc" }), true)
            assert.equal(stamps({ text: "hi", source: "rpc", streamingBehavior: "steer" }), false)
            assert.equal(stamps({ text: "hi", source: "extension", streamingBehavior: "followUp" }), true)
            const now = new Date(2026, 11, 14, 15, 20)
            assert.equal(stamps({ text: stamped("hi", now, undefined), source: "extension" }), false)
            assert.equal(stamps({ text: stamped("/t x", now, undefined), source: "extension" }), false)
        })
    })

    describe("carry-over", () => {
        function sessionFile() {
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "chat-carry-"))
            const manager = SessionManager.create(dir, dir)
            manager.appendMessage(user("first", 1_000))
            manager.appendMessage(assistant([text("one")], 2_000))
            manager.appendMessage(user("second question", 3_000))
            manager.appendMessage(assistant([text("let me look"), toolCall("read", { path: "a" })], 4_000))
            manager.appendMessage(toolResult("c-read", 4_500))
            manager.appendMessage(assistant([text("the answer is " + "x".repeat(50))], 5_000))
            manager.appendMessage(user("third", 6_000))
            manager.appendMessage(assistant([text("three")], 7_000))
            return { file: manager.getSessionFile()!, dir }
        }

        it("takes a pi file's last exchanges, capped, tool calls left out, dated by its last message", () => {
            const { file, dir } = sessionFile()
            try {
                const conversation = readConversation(file)
                assert.ok(conversation)
                assert.equal(conversation.exchanges.length, 3)
                assert.equal(conversation.last, 7_000)
                const block = carryOverText(
                    conversation,
                    { exchanges: 2, message_length: 20 },
                    new Date(7_000 + 2 * HOUR),
                )
                assert.ok(block)
                assert.match(block, /^<previous_conversation ended="[^"]+" ago="2 h">/)
                assert.ok(!block.includes("first") && !block.includes("read"))
                assert.ok(block.includes("user: second question\nassistant: the answer is xxxxx…\nuser: third"))
                assert.ok(block.endsWith("assistant: three\n</previous_conversation>"))
                // The apps get the same exchanges, capped, as data.
                const carried = carryOver(
                    conversation,
                    { exchanges: 2, message_length: 20 },
                    new Date(7_000 + 2 * HOUR),
                )
                assert.equal(carried?.text, block)
                assert.deepEqual(carried?.details, {
                    exchanges: [
                        { user: "second question", assistant: "the answer is xxxxx…" },
                        { user: "third", assistant: "three" },
                    ],
                    ended: 7_000,
                })
            } finally {
                fs.rmSync(dir, { recursive: true, force: true })
            }
        })

        it("carries nothing from a missing file, or with no exchanges allowed", () => {
            assert.equal(readConversation("/nowhere/file.jsonl"), undefined)
            const conversation = { exchanges: [{ user: "u", assistant: "a" }], last: 1 }
            assert.equal(carryOverText(conversation, { exchanges: 0, message_length: 10 }, new Date()), undefined)
            assert.equal(carryOverText({ exchanges: [] }, { exchanges: 2, message_length: 10 }, new Date()), undefined)
            assert.equal(carryOver(conversation, { exchanges: 0, message_length: 10 }, new Date()), undefined)
        })

        it("counts the conversation started once it has a reply or the carry-over", () => {
            const manager = SessionManager.inMemory("/w")
            manager.appendMessage(user("hi", 1))
            assert.equal(conversationStarted(manager.getBranch()), false)
            manager.appendCustomMessageEntry(CARRY_OVER_TYPE, "x", true)
            assert.equal(conversationStarted(manager.getBranch()), true)
        })

        it("asks the daemon for the previous session once per session", async () => {
            let asked = 0
            const previous = new PreviousSession(
                { kind: "session", socket: "/nowhere", token: "t" },
                {
                    state: async () => {
                        asked++
                        return {
                            chat: 1,
                            subject: { kind: "app" },
                            settings: rotating(),
                            previous: { file: "/p.jsonl", ended_at: 5 },
                            child_events: [],
                        }
                    },
                    read: (file) => ({ exchanges: [{ user: file, assistant: "a" }], last: 5 }),
                },
            )
            const [a, b] = await Promise.all([previous.conversation(), previous.conversation()])
            assert.equal(asked, 1)
            assert.deepEqual(a, b)
            assert.equal(a?.exchanges[0].user, "/p.jsonl")
        })
    })

    describe("safety net", () => {
        function longRun() {
            const manager = SessionManager.inMemory("/w")
            manager.appendMessage(user("earlier", 1))
            manager.appendMessage(assistant([text("earlier reply")], 2))
            manager.appendMessage(user("fix all the things", 3))
            manager.appendMessage(assistant([toolCall("bash", { command: "ls" })], 4))
            manager.appendMessage(toolResult("c-bash", 5))
            const keep = manager.appendMessage(assistant([toolCall("read", { path: "a" })], 6))
            return { manager, keep }
        }
        const limits = { exchanges: 2, message_length: 2000 }

        it("cuts past the budget only, keeping the turn's message, with its own summary", () => {
            const { manager, keep } = longRun()
            const context = manager.buildContextEntries()
            assert.equal(cut({ contextTokens: 100, budget: 200, context, keep, limits, now: new Date() }), undefined)
            assert.equal(cut({ contextTokens: null, budget: 200, context, keep, limits, now: new Date() }), undefined)
            const draft = cut({ contextTokens: 300, budget: 200, context, keep, limits, now: new Date() })
            assert.ok(draft)
            assert.equal(draft.firstKeptEntryId, keep)
            const details = draft.details as CutDetails
            assert.equal(details.request, "fix all the things")
            assert.deepEqual(details.steps, ['bash({"command":"ls"})'])
            assert.ok(details.earlier?.includes("user: earlier\nassistant: earlier reply"))
            assert.equal(draft.summary, summaryText(details))
        })

        it("carries an earlier cut's summary on when the run is cut again", () => {
            const { manager, keep } = longRun()
            const first = cut({
                contextTokens: 300,
                budget: 200,
                context: manager.buildContextEntries(),
                keep,
                limits,
                now: new Date(),
            })
            assert.ok(first)
            manager.appendCompaction(first.summary, first.firstKeptEntryId!, 300, first.details, true)
            manager.appendMessage(toolResult("c-read", 7))
            const next = manager.appendMessage(assistant([toolCall("write", { path: "b" })], 8))
            const second = cut({
                contextTokens: 300,
                budget: 200,
                context: manager.buildContextEntries(),
                keep: next,
                limits,
                now: new Date(),
            })
            assert.ok(second)
            const details = second.details as CutDetails
            assert.equal(details.request, "fix all the things")
            assert.deepEqual(details.steps, ['bash({"command":"ls"})', 'read({"path":"a"})'])
            assert.ok(details.earlier?.includes("user: earlier"))
        })
    })

    describe("memory", () => {
        it("renders entries with ids and sources, and the warning", () => {
            const contribution = memoryContribution({
                entries: [
                    { id: 3, text: "Prefers dark themes", source: { kind: "user" }, at: 1 },
                    { id: 4, text: "Keyboard first", source: { kind: "session", file: "f.jsonl", turn: 12 }, at: 2 },
                ],
                size: 20,
                budget: 10,
                write_mode: "manual",
                warning: "over budget",
            })
            assert.ok(contribution)
            assert.equal(contribution.content.kind, "userContent")
            assert.ok(contribution.content.text.includes("- [3] Prefers dark themes (from the user)"))
            assert.ok(contribution.content.text.includes("- [4] Keyboard first (from f.jsonl, turn 12)"))
            assert.ok(contribution.content.text.includes("over budget"))
            assert.equal(memoryContribution(undefined), undefined)
            const empty = { entries: [], size: 0, budget: 10, write_mode: "manual" as const }
            assert.equal(memoryContribution(empty), undefined, "nothing to show, nothing to save")
            assert.ok(memoryContribution({ ...empty, write_mode: "autonomous" }))
        })

        it("writes in always-ask only after the user's yes", async () => {
            const writes: unknown[] = []
            const asked: ApprovalRequest[] = []
            const answers: ApprovalOutcome[] = [
                { outcome: "denied", reason: "too narrow", notes: [] },
                { outcome: "not_answered", reason: "nobody answered in time" },
                { outcome: "approved" },
            ]
            const memory = { entries: [], size: 0, budget: 10, write_mode: "always-ask" as const }
            const cache = new MemoryCache(
                { kind: "session", socket: "/nowhere", token: "t" },
                {
                    read: async () => memory,
                    write: async (_s, change) => (writes.push(change), memory),
                    approve: async (_s, request) => (asked.push(request), answers.shift()!),
                },
            )
            const tools = new Map<string, ToolDefinition>()
            registerMemoryTools(
                { registerTool: (t: ToolDefinition) => tools.set(t.name, t) } as unknown as ExtensionAPI,
                cache,
                "always-ask",
            )
            const remember = tools.get("remember")!
            const save = async (text: string) =>
                JSON.stringify((await remember.execute("1", { text }, undefined, undefined, {} as never)).content)
            assert.match(await save("no"), /too narrow/)
            assert.match(await save("later"), /in time/)
            assert.deepEqual(writes, [])
            assert.match(await save("yes"), /Saved/)
            assert.deepEqual(writes, [{ kind: "add", text: "yes" }])
            assert.deepEqual(
                asked.map((request) => request.subject),
                ["no", "later", "yes"].map((text) => ({ kind: "text", text })),
            )
        })

        it("words a memory refusal with both kinds", () => {
            assert.equal(
                describeChatRefusal({ kind: "memory", error: { kind: "over_budget", budget: 10, size: 12 } }),
                "memory over_budget budget=10 size=12",
            )
        })
    })

    describe("history", () => {
        it("reads dates as local times and refuses what isn't one", () => {
            assert.equal(parseTime(undefined), undefined)
            assert.equal(parseTime("2026-12-14"), new Date(2026, 11, 14).getTime())
            assert.equal(parseTime("yesterday"), null)
            assert.equal(parseTime(exactTime(new Date(1_798_492_168_976))), 1_798_492_168_976)
        })

        it("names a hit by its file's name and turn, on one line", () => {
            const line = hitLine({ file: "/s/a.jsonl", turn: 3, at: 0, snippet: "we  changed\nX" })
            assert.ok(line.startsWith("a.jsonl turn 3, "))
            assert.ok(line.endsWith(": we changed X"))
        })
    })

    describe("registration", () => {
        it("gives a rotating chat everything, a parent's stamps and memory only", () => {
            const all = registered(rotating())
            assert.deepEqual(all.tools, ["forget", "history_read", "history_search", "remember"])
            assert.ok(all.events.includes("turn_end") && all.events.includes("before_agent_start"))
            const parent = registered({
                kind: "parent",
                timestamps: true,
                memory: { budget: 1, write_mode: "autonomous" },
            })
            assert.deepEqual(parent.tools, ["forget", "remember"])
            assert.ok(!parent.events.includes("turn_end") && !parent.events.includes("before_agent_start"))
            assert.ok(parent.events.includes("input"))
        })

        it("leaves a chat whose budget is the model's window to pi's compaction: no turn_end cut", () => {
            const window = registered(rotating({ context_budget: { kind: "window" } }))
            assert.ok(!window.events.includes("turn_end"))
            assert.ok(window.events.includes("before_agent_start"), "it still carries the last session over")
        })

        it("tells every chat its role, one per subject", () => {
            const epic: ChatAgent = { kind: "parent", source: "/p", item: { id: "github:o/r#1", title: "E" } }
            const parent = registered(
                { kind: "parent", timestamps: true, memory: { budget: 1, write_mode: "autonomous" } },
                epic,
            )
            for (const parts of [
                registered(rotating()).parts,
                registered(rotating(), { kind: "project", source: "/p" }).parts,
                parent.parts,
            ])
                assert.equal(parts.filter((part) => part === "chat-role").length, 1)
            const subjects: ChatAgent[] = [
                { kind: "app" },
                { kind: "project", source: "/p" },
                epic,
                { kind: "thread", source: "/p" },
            ]
            const titles = new Set(subjects.map((subject) => roleContribution(subject, none).title))
            assert.equal(titles.size, 4)
            // A thread takes the project's agent's role as it is, under its own title.
            assert.equal(
                roleContribution({ kind: "thread", source: "/p" }, none).content.text,
                roleContribution({ kind: "project", source: "/p" }, none).content.text,
            )
            for (const subject of subjects) assert.equal(roleContribution(subject, none).content.kind, "note")
        })

        it("names a parent's item and kind in its manager's heading", () => {
            const item = { id: "github:o/r#427", reference: "#427", title: "Endless chats" }
            const title = (parent?: "epic" | "task") => managerTitle({ kind: "parent", source: "/p", item, parent })
            assert.ok(title("epic").includes("Epic #427 Endless chats"))
            assert.ok(title("task").includes("parent Task #427"))
            assert.ok(!title().includes("Epic") && title().includes("#427 Endless chats"))
        })

        it("gives a project's agent and a thread the user's own instructions: a replacement keeps only the preamble", () => {
            const project: ChatAgent = { kind: "project", source: "/p" }
            const file = (path: string, value: string) => ({ path, value })
            const defaultRole = roleContribution(project, none).content.text
            assert.equal(roleInstructionsContribution(project, none), undefined, "no files, nothing of the user's")

            const appended = read({ append: [file("/g/APPEND_PROJECT_AGENT.md", "Add A")] })
            assert.equal(roleContribution(project, appended).content.text, defaultRole)
            const added = roleInstructionsContribution(project, appended)!
            assert.deepEqual(added.content, { kind: "userContent", text: "Add A" })

            const replaced = read({
                replace: file("/r/PROJECT_AGENT.md", "Mine"),
                append: [file("/g/APPEND_PROJECT_AGENT.md", "Add A")],
            })
            const preamble = roleContribution(project, replaced).content.text
            assert.ok(preamble.length > 0 && preamble.length < defaultRole.length && defaultRole.startsWith(preamble))
            const own = roleInstructionsContribution(project, replaced)!.content.text
            assert.ok(own.indexOf("Mine") < own.indexOf("Add A") && own.includes("/r/PROJECT_AGENT.md"))
            // A thread's own files work the same way.
            const thread: ChatAgent = { kind: "thread", source: "/p" }
            const threadFiles = read({ replace: file("/r/THREAD.md", "Only discuss") })
            assert.equal(roleContribution(thread, threadFiles).content.text, preamble)
            assert.deepEqual(roleInstructionsContribution(thread, threadFiles)!.content, {
                kind: "userContent",
                text: "Only discuss",
            })

            // The app's and a parent's chat read none.
            for (const subject of [
                { kind: "app" },
                { kind: "parent", source: "/p", item: { id: "i", title: "E" } },
            ] as ChatAgent[])
                assert.equal(roleInstructionsContribution(subject, replaced), undefined)
            // Files that can't be read keep Piton's role, which says so.
            const broken = roleContribution(project, () => ({ kind: "unreadable", error: "bad file" }))
            assert.ok(broken.content.text.startsWith(defaultRole) && broken.content.text.includes("bad file"))
        })

        it("gives a thread memory and its role, no history or start tools", () => {
            const thread = registered(
                { kind: "thread", memory: { budget: 1, write_mode: "autonomous" } },
                {
                    kind: "thread",
                    source: "/p",
                },
            )
            // A thread is a session: memory and its role, no history, no stamps. Starts are the starts extension's.
            assert.ok(thread.tools.includes("remember") && !thread.tools.includes("history_search"))
            assert.ok(!thread.tools.includes("start_session"))
            assert.ok(thread.parts.includes("chat-role"))
        })

        it("leaves out history with search off, and memory tools when only the user edits", () => {
            const { tools } = registered(
                rotating({ history_search: { state: "off" }, memory: { budget: 1, write_mode: "manual" } }),
            )
            assert.deepEqual(tools, [])
        })

        it("registers nothing outside a Piton session", async () => {
            const tools: ToolDefinition[] = []
            const events: string[] = []
            await chat({
                on: (event: string) => void events.push(event),
                registerTool: (t: ToolDefinition) => tools.push(t),
            } as unknown as ExtensionAPI)
            assert.deepEqual([tools, events], [[], []])
        })
    })
})
