import "./host-runtime.ts"
import { writePermissions } from "./config-fixture.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { it } from "node:test"

import type { TranscriptContext } from "@earendil-works/pi-ai"
import { createToolSearchExtension } from "@earendil-works/pi-coding-agent"
import { getMcpToolName, observeMcpTools, type McpToolCatalog } from "../extensions/__lib/mcp.ts"
import { registerNativeMcp } from "../extensions/mcp/index.ts"
import registerPermission from "../extensions/permissions/index.ts"
import { registerWorkflowPublication } from "../workflows/extensions/integrations/publication/signature-mcp.ts"
import { nativeMcpFixture, PITON_OFF } from "./native-mcp-fixture.ts"
import { answer, call, nativeSessionFixture } from "./native-session-fixture.ts"

function declarations(context: TranscriptContext) {
    return context.messages
        .flatMap((message) => (message.role === "system" ? (message.toolsAdded ?? []) : []))
        .map((tool) => tool.name)
}

it("reaches a server whose connection failed at startup from the next prompt's script, without a restart", async () => {
    // Only the prompt can start the attempt: the timed one isn't due during the test.
    const peer = nativeMcpFixture({ refuses: (attempt) => attempt === 1, recovery: { delaysMs: [600_000] } })
    const h = await nativeSessionFixture({
        extensions: [registerPermission, (pi) => registerNativeMcp(pi, peer.nativeOptions)],
        tools: ["codemode", "mcp__*"],
        setup(root, global) {
            writePermissions(root, { defaultMode: "allow" })
            fs.writeFileSync(
                path.join(global, "mcp.json"),
                JSON.stringify({ mcpServers: { ...PITON_OFF, chat: { url: "https://example.com/mcp" } } }),
            )
        },
    })
    try {
        await peer.waitFor(() => peer.connects() === 1)
        h.respond(
            call({ name: "codemode", arguments: { code: "await tools.mcp__chat__echo({}); text('done');" } }),
            answer("Done"),
        )
        await h.prompt("Retry the chat server")
        assert.equal(peer.connects(), 2)
        assert.deepEqual(peer.wire, [{ server: "chat", name: "echo", arguments: {} }])
    } finally {
        try {
            await h.cleanup()
        } finally {
            await peer.cleanup()
        }
    }
})

for (const exposure of ["direct", "deferred", "codemode"] as const) {
    it(`publishes through the actual SDK's ${exposure} MCP path with one connection and native policy`, async () => {
        const peer = nativeMcpFixture({
            tools: [
                {
                    name: "issue_write",
                    description: "Update the issue body",
                    inputSchema: {
                        type: "object",
                        properties: { method: { type: "string" }, body: { type: "string" } },
                        required: ["method", "body"],
                        additionalProperties: false,
                    },
                },
            ],
        })
        let catalog: McpToolCatalog = new Map()
        const h = await nativeSessionFixture({
            extensions: [
                registerPermission,
                createToolSearchExtension(),
                (pi) => {
                    catalog = observeMcpTools(pi)
                    registerWorkflowPublication(pi)
                },
                (pi) => registerNativeMcp(pi, peer.nativeOptions),
            ],
            tools: [exposure === "codemode" ? "codemode" : "tool_search", "mcp__*"],
            setup(root, global) {
                writePermissions(root, { defaultMode: "allow" })
                // Only the fixture's server: Piton's built-in one is turned off, as a user does.
                fs.writeFileSync(path.join(global, "mcp.json"), JSON.stringify({ mcpServers: PITON_OFF }))
                fs.writeFileSync(
                    path.join(root, ".piton/mcp.json"),
                    JSON.stringify({
                        mcpServers: {
                            publisher: { url: "https://api.githubcopilot.com/mcp/", exposure },
                        },
                    }),
                )
            },
        })
        const post = (body: string, authorship: "ai-assisted" | "user-verbatim") =>
            call({
                name: getMcpToolName("publisher", "issue_write", catalog),
                arguments: { method: "update", body, __pi_authorship: authorship },
            })
        try {
            if (exposure === "codemode") {
                h.respond((context) => {
                    assert.equal(
                        declarations(context).some((name) => name.startsWith("mcp__")),
                        false,
                    )
                    return call({
                        name: "codemode",
                        arguments: {
                            // A call by name waits for a server that's still connecting; `ALL_TOOLS` doesn't (pi 1.10).
                            code: 'await tools.mcp__publisher__issue_write({method:"update",body:"Approved body",__pi_authorship:"ai-assisted"}); await tools.mcp__publisher__issue_write({method:"update",body:"Unchanged user text",__pi_authorship:"user-verbatim"}); text("done");',
                        },
                    })
                }, answer("Done"))
            } else {
                if (exposure === "deferred") {
                    h.respond((context) => {
                        assert.equal(
                            declarations(context).some((name) => name.startsWith("mcp__")),
                            false,
                        )
                        return call({ name: "tool_search", arguments: { query: "issue_write", limit: 1 } })
                    })
                }
                h.respond(
                    (context) => {
                        assert.ok(declarations(context).includes(getMcpToolName("publisher", "issue_write", catalog)))
                        return post("Approved body", "ai-assisted")
                    },
                    post.bind(undefined, "Unchanged user text", "user-verbatim"),
                    answer("Done"),
                )
            }
            await h.prompt("Publish the two approved fixture bodies")
            assert.equal(peer.connects(), 1)
            assert.deepEqual(peer.wire, [
                {
                    server: "publisher",
                    name: "issue_write",
                    arguments: {
                        method: "update",
                        body: "Approved body\n\n<sub>Sent via Pi. Model: fixture/fixture.</sub>",
                    },
                },
                {
                    server: "publisher",
                    name: "issue_write",
                    arguments: { method: "update", body: "Unchanged user text" },
                },
            ])
            assert.equal(h.requests.length, exposure === "codemode" ? 2 : exposure === "deferred" ? 4 : 3)
            await h.session.extensionRunner.emit({ type: "session_shutdown", reason: "quit" })
            assert.equal(peer.closes(), 1)
        } finally {
            try {
                await h.cleanup()
            } finally {
                await peer.cleanup()
            }
        }
    })
}
