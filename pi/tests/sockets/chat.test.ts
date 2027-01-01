import { factsLine } from "../host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as net from "node:net"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { SessionManager } from "@earendil-works/pi-coding-agent"

import { clearFactsCache, type ChatMemory, type ChatSettings } from "../../extensions/__lib/agent.ts"
import chat from "../../extensions/chat/index.ts"
import { CARRY_OVER_TYPE } from "../../extensions/chat/carry-over.ts"
import pitonContext from "../../extensions/piton-context/index.ts"
import { answer, call, nativeSessionFixture, requestText } from "../native-session-fixture.ts"

type Op = { kind: string } & Record<string, unknown>

/**
 * A fake daemon for a chat's session: `facts` name a project chat, and `chat` ops answer from `settings`, `previous`,
 * and an in-memory memory. Every op is recorded.
 */
async function chatDaemon(settings: ChatSettings, previous?: { file: string; ended_at: number }) {
    const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "piton-chat-")))
    const socket = path.join(dir, "agent.sock")
    const ops: Op[] = []
    const memory: ChatMemory = { entries: [], size: 0, budget: 100, write_mode: settings.memory.write_mode }
    let nextId = 1
    const answerOp = (op: Op): object => {
        ops.push(op)
        switch (op.kind) {
            case "state":
                return {
                    type: "state",
                    chat: 7,
                    subject: { kind: "project", project: dir },
                    settings,
                    ...(previous ? { previous } : {}),
                }
            case "memory_read":
                return { type: "memory", memory }
            case "memory_write": {
                const change = op.change as { kind: string; text?: string; id?: number }
                if (change.kind === "add")
                    memory.entries.push({
                        id: nextId++,
                        text: change.text!,
                        source: { kind: "session", file: "f.jsonl", turn: 0 },
                        at: 1,
                    })
                if (change.kind === "remove") {
                    const at = memory.entries.findIndex((e) => e.id === change.id)
                    if (at < 0)
                        return {
                            type: "chat_refused",
                            error: { kind: "memory", error: { kind: "no_entry", id: change.id } },
                        }
                    memory.entries.splice(at, 1)
                }
                return { type: "memory", memory }
            }
            case "history_search":
                return {
                    type: "hits",
                    hits: [{ file: path.join(dir, "old.jsonl"), turn: 2, at: 1_000, snippet: "we chose teal" }],
                }
            case "history_read":
                return { type: "turns", turns: [{ turn: 2, at: 1_000, user: "pick a color", assistant: "teal" }] }
            default:
                return { type: "chat_refused", error: { kind: "failed", message: op.kind } }
        }
    }
    const server = net.createServer((connection) => {
        let buf = ""
        connection.setEncoding("utf-8")
        connection.on("data", (chunk: string) => {
            buf += chunk
            const newline = buf.indexOf("\n")
            if (newline < 0) return
            const { request } = JSON.parse(buf.slice(0, newline)) as { request: { type: string; op?: Op } }
            const line =
                request.type === "facts"
                    ? {
                          ...factsLine("sandbox", dir),
                          owner: { kind: "chat", chat: 7, subject: { kind: "project", source: dir } },
                      }
                    : request.type === "chat" && request.op
                      ? answerOp(request.op)
                      : { type: "refused", why: "not_allowed", message: request.type }
            connection.end(`${JSON.stringify(line)}\n`)
        })
    })
    await new Promise<void>((resolve) => server.listen(socket, resolve))
    const saved = { socket: process.env.PITON_AGENT_SOCKET, token: process.env.PITON_AGENT_TOKEN }
    process.env.PITON_AGENT_SOCKET = socket
    process.env.PITON_AGENT_TOKEN = "pi"
    clearFactsCache()
    return {
        dir,
        ops,
        memory,
        async close() {
            if (saved.socket === undefined) delete process.env.PITON_AGENT_SOCKET
            else process.env.PITON_AGENT_SOCKET = saved.socket
            if (saved.token === undefined) delete process.env.PITON_AGENT_TOKEN
            else process.env.PITON_AGENT_TOKEN = saved.token
            clearFactsCache()
            await new Promise<void>((resolve) => server.close(() => resolve()))
            fs.rmSync(dir, { recursive: true, force: true })
        },
    }
}

function rotating(overrides: Partial<Extract<ChatSettings, { kind: "rotating" }>> = {}): ChatSettings {
    return {
        kind: "rotating",
        idle_gap: 1_800_000,
        context_budget: { kind: "tokens", tokens: 30_000 },
        carry_over: { exchanges: 2, message_length: 2000 },
        timestamps: true,
        history_search: { state: "on", results: 5, result_length: 400 },
        memory: { budget: 100, write_mode: "save-explicit" },
        ...overrides,
    }
}

/** A finished earlier session's pi file in `dir`, with one exchange ending at `at`. */
function previousFile(dir: string, at: number): string {
    const manager = SessionManager.create(dir, dir)
    manager.appendMessage({ role: "user", content: [{ type: "text", text: "what color?" }], timestamp: at - 1_000 })
    manager.appendMessage(answer("teal, as before") as never)
    const file = manager.getSessionFile()!
    // The assistant's own time decides `ended`: set it to `at`.
    const lines = fs.readFileSync(file, "utf-8").trimEnd().split("\n")
    const last = JSON.parse(lines.at(-1)!)
    last.message.timestamp = at
    lines[lines.length - 1] = JSON.stringify(last)
    fs.writeFileSync(file, `${lines.join("\n")}\n`)
    return file
}

const STAMP = /\[\d{4}-\d{2}-\d{2} \d{2}:\d{2} [+-]\d{2}:\d{2}, /

describe("chat extension in a chat's session", () => {
    it("stamps each prompt and carries the previous session over once", async () => {
        const holder = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "piton-chat-prev-")))
        const ended = Date.now() - 2 * 3_600_000
        const file = previousFile(holder, ended)
        const daemon = await chatDaemon(rotating(), { file, ended_at: ended })
        const h = await nativeSessionFixture({ extensions: [chat, pitonContext], tools: ["read"] })
        try {
            // pi fires `session_start` twice on `new_session` (docs/pi-findings.md): nothing doubles.
            await h.session.extensionRunner.emit({ type: "session_start", reason: "new" })
            h.respond(answer("hi"))
            await h.prompt("hello")
            const first = requestText(h.requests[0])
            assert.match(first, STAMP)
            assert.ok(first.includes("2 h since the last message"), "the gap reaches back to the previous session")
            assert.ok(first.includes("<previous_conversation"))
            assert.ok(first.includes("assistant: teal, as before"))
            h.respond(answer("again"))
            await h.prompt("more")
            const carried = h.session.sessionManager
                .getEntries()
                .filter((e) => e.type === "custom_message" && e.customType === CARRY_OVER_TYPE)
            assert.equal(carried.length, 1)
            assert.ok(requestText(h.requests[1]).includes("<1 min since the last message"))
            assert.equal(daemon.ops.filter((op) => op.kind === "state").length, 2, "settings once, previous once")
        } finally {
            await h.cleanup()
            await daemon.close()
            fs.rmSync(holder, { recursive: true, force: true })
        }
    })

    it("renders memory in the section and writes with remember and forget", async () => {
        const daemon = await chatDaemon(rotating())
        daemon.memory.entries.push({ id: 9, text: "Prefers dark themes", source: { kind: "user" }, at: 1 })
        const h = await nativeSessionFixture({ extensions: [chat, pitonContext], tools: ["+read"] })
        try {
            h.respond(
                call(
                    { name: "remember", arguments: { text: "Keyboard first" } },
                    { name: "forget", arguments: { id: 9 } },
                ),
                answer("done"),
            )
            await h.prompt("remember that I use the keyboard, and forget the theme")
            assert.ok(requestText(h.requests[0]).includes("- [9] Prefers dark themes (from the user)"))
            const writes = daemon.ops.filter((op) => op.kind === "memory_write").map((op) => op.change)
            assert.deepEqual(writes, [
                { kind: "add", text: "Keyboard first" },
                { kind: "remove", id: 9 },
            ])
            h.respond(answer("ok"))
            await h.prompt("next")
            const next = requestText(h.requests[2])
            assert.ok(next.includes("Keyboard first"), "the next prompt reads memory again")
        } finally {
            await h.cleanup()
            await daemon.close()
        }
    })

    it("searches and reads history through the daemon", async () => {
        const daemon = await chatDaemon(rotating())
        const h = await nativeSessionFixture({ extensions: [chat], tools: ["+read"] })
        try {
            h.respond(
                call({ name: "history_search", arguments: { query: "color", after: "2026-12-01" } }),
                call({ name: "history_read", arguments: { session: "old.jsonl", turn: 2 } }),
                answer("teal"),
            )
            await h.prompt("what color did we pick yesterday?")
            const search = daemon.ops.find((op) => op.kind === "history_search")
            assert.equal(search?.query, "color")
            assert.equal(search?.after, new Date(2026, 11, 1).getTime())
            assert.ok(requestText(h.requests[1]).includes("old.jsonl turn 2"))
            // The fixture's session is in memory: no folder to resolve a file name in, so nothing is read.
            assert.equal(daemon.ops.filter((op) => op.kind === "history_read").length, 0)
        } finally {
            await h.cleanup()
            await daemon.close()
        }
    })

    it("cuts a tool run past the budget at turn_end, and the run finishes", async () => {
        const daemon = await chatDaemon(rotating({ context_budget: { kind: "tokens", tokens: 1 } }))
        const h = await nativeSessionFixture({ extensions: [chat], tools: ["read"] })
        try {
            fs.writeFileSync(path.join(h.root, "a.txt"), "a")
            h.respond(
                call({ name: "read", arguments: { path: "a.txt" } }),
                call({ name: "read", arguments: { path: "a.txt" } }),
                answer("done"),
            )
            await h.prompt("read it twice")
            const cuts = h.session.sessionManager.getEntries().filter((e) => e.type === "compaction")
            assert.ok(cuts.length >= 1)
            assert.ok(requestText(h.requests[2]).includes("read it twice"), "the summary keeps the request")
            assert.ok(h.events.some((e) => e.type === "entry_appended" && e.entry.type === "compaction"))
        } finally {
            await h.cleanup()
            await daemon.close()
        }
    })
})
