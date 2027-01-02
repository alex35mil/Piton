import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import { compile } from "../extensions/__lib/schema.ts"
import type { Changed, Item } from "../extensions/items/answers.ts"
import items, { ITEM_TOOLS, registerItemTools } from "../extensions/items/index.ts"
import type { AskItems } from "../extensions/items/request.ts"
import permissions from "../extensions/permissions/index.ts"
import { writePermissions } from "./config-fixture.ts"
import { answer, call, nativeSessionFixture } from "./native-session-fixture.ts"

// The daemon's side: cli/src/agent/items.rs.
const changed: Changed = {
    item: "P-7",
    title: "Fix login",
    kind: "bugfix",
    state: "todo",
    priority: "High",
    parent: "P-3",
    waits: true,
    version: "a1b2",
    labels: ["Area: CLI"],
    blocked_by: [
        { kind: "item", item: "P-8", hold: "waits" },
        { kind: "issue", issue: "github:o/r#4", hold: "waived" },
        { kind: "another_project", hold: "finished" },
    ],
    missing_labels: [{ group: "size", one: true, labels: ["Small", "Large"] }],
}
const whole: Item = {
    ...changed,
    version: "a1b2",
    text: "It fails.",
    subtasks: [{ item: "P-9", title: "Part", state: "done" }],
    comments: [
        { comment: 1, by: { kind: "user" }, text: "Soon, please.", version: "c1" },
        { comment: 2, by: { kind: "person", name: "ann" }, text: "Me too.", version: "c2" },
    ],
    attempts: [{ attempt: 1, stage: "planning", folder: ".piton/.local/work/P-7", documents: ["plan.md"] }],
}
const comment = { item: "P-7", comment: 3, version: "c3" }
const answers = {
    find: { items: [changed], more: 4 },
    read: whole,
    create: changed,
    change: changed,
    comment,
    edit_comment: comment,
    stage: changed,
    waive: changed,
}

/** A daemon that answers every operation, and what it was asked. */
function daemon() {
    const asked: Array<{ op: string; input: unknown }> = []
    const ask = (async (op: keyof typeof answers, input: unknown) => {
        asked.push({ op, input })
        return answers[op]
    }) as unknown as AskItems
    return { asked, ask }
}

function registered(ask: AskItems): ToolDefinition[] {
    const tools: ToolDefinition[] = []
    registerItemTools({ registerTool: (tool: ToolDefinition) => void tools.push(tool) } as never, ask)
    return tools
}

const run = (tool: ToolDefinition, input: object) =>
    tool.execute("c", input as never, undefined, undefined, {} as never)
const textOf = (result: Awaited<ReturnType<typeof run>>) => (result.content[0] as { text: string }).text

describe("item tools", () => {
    it("send their input as it is, and return the daemon's answer as the object they declare", async () => {
        const { ask, asked } = daemon()
        const tools = registered(ask)
        assert.deepEqual(
            tools.map((tool) => tool.name),
            [...ITEM_TOOLS],
        )
        const ops = Object.keys(answers) as Array<keyof typeof answers>
        for (const [i, tool] of tools.entries()) {
            const input = { item: "P-7" }
            const result = await run(tool, input)
            assert.deepEqual(asked.at(-1), { op: ops[i], input }, tool.name)
            assert.deepEqual(result.structuredContent, answers[ops[i]!], tool.name)
            const checked = compile(tool.outputSchema as never).validate(result.structuredContent)
            assert.ok(checked.ok, `${tool.name}: ${JSON.stringify(checked)}`)
        }
    })

    it("show the model what it needs to go on", async () => {
        const tools = registered(daemon().ask)
        const text = async (name: string) => textOf(await run(tools.find((tool) => tool.name === name)!, {}))
        const read = await text("read_item")
        for (const part of [
            "P-7 Fix login",
            "High",
            "under P-3",
            "P-8 (waits)",
            "github:o/r#4 (waived)",
            "another project (finished)",
            "Small, Large",
            "a1b2",
            ".piton/.local/work/P-7",
            "plan.md",
            "P-9",
            "It fails.",
            "Comment 2, by ann",
            "c2",
        ])
            assert.ok(read.includes(part), `${part}: ${read}`)
        assert.match(await text("find_items"), /^P-7 Fix login.*\n4 more/)
        assert.match(await text("create_item"), /a1b2/)
        const { version: _, ...unread } = changed
        const other = registered((async () => unread) as unknown as AskItems)[3]!
        assert.doesNotMatch(textOf(await run(other, {})), /[Vv]ersion/)
        assert.match(await text("comment_on_item"), /comment 3 on P-7.*c3/)
    })

    it("say that a long item was cut, and give scripts all of it", async () => {
        const long = { ...whole, text: "word\n".repeat(30_000) }
        const [, read] = registered((async () => long) as unknown as AskItems)
        const result = await run(read!, { item: "P-7" })
        assert.ok(textOf(result).length < 60_000)
        assert.match(textOf(result), /codemode script gets all/)
        assert.deepEqual(result.structuredContent, long)
    })

    it("fail when the daemon refuses, in its words", async () => {
        const refuse = (async () => Promise.reject(new Error("this project has no item P-9"))) as unknown as AskItems
        for (const tool of registered(refuse)) await assert.rejects(run(tool, {}), /no item P-9/, tool.name)
    })

    // #687: one thing had several names. A name that isn't here is a new thing, or one that has a name already.
    it("call the same thing by the same name, which is the answer's too", () => {
        const words = ["text", "users_own_words"]
        const takes: Record<(typeof ITEM_TOOLS)[number], string[]> = {
            find_items: ["query", "states", "parent"],
            read_item: ["item"],
            create_item: [
                ...["title", "kind", ...words, "state", "priority", "parent", "labels", "blocked_by"],
                "on_users_word",
            ],
            change_item: [
                ...["item", "version", "title", ...words, "kind", "state", "priority", "parent"],
                ...["add_labels", "remove_labels", "add_blocked_by", "remove_blocked_by", "place", "on_users_word"],
            ],
            comment_on_item: ["item", ...words],
            edit_item_comment: ["item", "comment", "version", ...words],
            set_item_stage: ["item", "attempt", "stage"],
            waive_item_blockers: ["item", "on_users_word"],
        }
        const tools = registered(daemon().ask)
        const properties = (schema: unknown) => Object.keys((schema as { properties: object }).properties)
        for (const tool of tools)
            assert.deepEqual(properties(tool.parameters), takes[tool.name as keyof typeof takes], tool.name)
        const read = properties(tools[1]!.outputSchema)
        for (const name of ["item", "version", ...takes.create_item])
            if (name !== "users_own_words" && name !== "on_users_word") assert.ok(read.includes(name), name)
    })

    it("take what they're described to take", () => {
        const inputs: Record<(typeof ITEM_TOOLS)[number], object> = {
            find_items: { query: "login", states: ["done"], parent: "P-3" },
            read_item: { item: "P-7" },
            create_item: { title: "A", kind: "epic", labels: ["Gate: Plan"], on_users_word: true },
            change_item: {
                ...{ item: "P-7", version: whole.version, text: "New", users_own_words: true, state: whole.state },
                ...{ priority: whole.priority, parent: whole.parent, kind: whole.kind, add_labels: whole.labels },
                ...{ remove_blocked_by: ["P-8", "github:o/r#4"], place: { side: "below", item: "P-9" } },
            },
            comment_on_item: { item: "P-7", text: "A" },
            edit_item_comment: { item: "P-7", comment: 1, version: whole.comments[0]!.version, text: "A" },
            set_item_stage: { item: "P-7", stage: whole.attempts[0]!.stage },
            waive_item_blockers: { item: "P-7", on_users_word: false },
        }
        for (const tool of registered(daemon().ask)) {
            const checked = compile(tool.parameters as never).validate(inputs[tool.name as keyof typeof inputs])
            assert.ok(checked.ok, `${tool.name}: ${JSON.stringify(checked)}`)
        }
    })

    it("take little of each session's context", () => {
        const declared = registered(daemon().ask).map(({ name, description, parameters }) => ({
            name,
            description,
            parameters,
        }))
        const tokens = Math.ceil(JSON.stringify(declared).length / 4)
        assert.ok(tokens <= 1600, `${tokens} tokens`)
    })

    it("are there in every session of a project, and not in the Assistant's or outside Piton", async () => {
        const session = { PITON_AGENT_SOCKET: "/nowhere", PITON_AGENT_TOKEN: "t" }
        type Owner = Parameters<typeof items>[2] extends ((s: never) => Promise<infer T>) | undefined ? T : never
        const names = async (env: NodeJS.ProcessEnv, owner: Owner) => {
            const tools: string[] = []
            const pi = { registerTool: (tool: ToolDefinition) => void tools.push(tool.name) }
            await items(pi as unknown as ExtensionAPI, env, async () => owner)
            return tools
        }
        const chat = (subject: object) => ({ kind: "chat", subject }) as Owner
        assert.deepEqual(await names(session, { kind: "standalone" } as Owner), [...ITEM_TOOLS])
        assert.deepEqual(await names(session, chat({ kind: "project", source: "/p" })), [...ITEM_TOOLS])
        assert.deepEqual(await names(session, chat({ kind: "app" })), [])
        assert.deepEqual(await names({}, { kind: "standalone" } as Owner), [])
    })

    it("follow the user's permission rules, also from a codemode script", async () => {
        const { ask, asked } = daemon()
        const h = await nativeSessionFixture({
            extensions: [permissions, (pi) => registerItemTools(pi, ask)],
            tools: ["+codemode"],
            setup() {
                writePermissions("global", {
                    defaultMode: "deny",
                    allow: ["codemode", "read_item"],
                    deny: ["change_item"],
                })
            },
        })
        try {
            const change = { item: "P-7", state: "done" }
            h.respond(
                call({ name: "change_item", arguments: change }),
                call({
                    name: "codemode",
                    arguments: {
                        code: `const read = await tools.read_item({ item: "P-7" }); text(read.attempts[0].folder);
                               await tools.change_item(${JSON.stringify(change)});`,
                    },
                }),
                answer("Denied."),
            )
            await h.prompt("Change it.")
            const results = h.manager.buildSessionProjection().messages.filter((m) => m.role === "toolResult")
            assert.equal(results.length, 2)
            for (const result of results) {
                assert.equal(result.isError, true)
                assert.match(JSON.stringify(result), /Denied by permission rule `change_item`/)
            }
            assert.match(JSON.stringify(results[1]), /\.piton\/\.local\/work\/P-7/)
            assert.deepEqual(
                asked.map(({ op }) => op),
                ["read"],
            )
        } finally {
            await h.cleanup()
        }
    })
})
