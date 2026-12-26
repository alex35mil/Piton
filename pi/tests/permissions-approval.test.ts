import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { McpToolMetadata } from "../extensions/__lib/mcp.ts"
import { notApproved, permissionApproval } from "../extensions/permissions/approval.ts"
import { analyzeBash } from "../extensions/permissions/bash.ts"
import { type Mode, type PermissionSettings, resolveMode } from "../extensions/permissions/rules.ts"

const issues: McpToolMetadata = { serverName: "github", serverToolName: "issue_write", inputSchema: {} }

/** Why `tool` asks for `value` under `settings`. */
async function cause(settings: PermissionSettings, tool: string, value: string, session?: Mode, mcp?: McpToolMetadata) {
    const overrides = new Map<string, Mode>(session ? [[tool, session]] : [])
    const decision = await resolveMode(settings, tool, value, undefined, overrides, analyzeBash, mcp)
    assert.equal(decision.mode, "ask")
    return decision.mode === "ask" ? decision.cause : undefined
}

describe("why a call asks", () => {
    it("names the rule, the session, a redirect, or that nothing allows it", async () => {
        const rules = { ask: ["bash(ssh *)", "read(secret/*)"], allow: ["bash(ls *)", "bash(echo *)"] }
        assert.deepEqual(await cause(rules, "read", "secret/a"), { kind: "rule", rule: "read(secret/*)" })
        assert.deepEqual(await cause(rules, "read", "a"), { kind: "default" })
        assert.deepEqual(await cause(rules, "read", "a", "ask"), { kind: "session" })
        assert.deepEqual(await cause(rules, "read", "secret/a", "allow"), { kind: "rule", rule: "read(secret/*)" })
        assert.deepEqual(await cause(rules, "mcp__github__issue_write", "", undefined, issues), { kind: "default" })
        assert.deepEqual(await cause(rules, "bash", "ls -a && make x | wc -l"), {
            kind: "bashDefault",
            commands: ["make x", "wc -l"],
        })
        // With a rule or a redirect too, allowing the other commands wouldn't end the question.
        assert.deepEqual(await cause(rules, "bash", "make && ssh host"), { kind: "rule", rule: "bash(ssh *)" })
        assert.deepEqual(await cause(rules, "bash", "ls && ssh host", "allow"), { kind: "rule", rule: "bash(ssh *)" })
        assert.deepEqual(await cause(rules, "bash", "echo a > b"), { kind: "redirect" })
        assert.deepEqual(await cause(rules, "bash", "make > b"), { kind: "redirect" })
    })
})

describe("the question for a call", () => {
    it("shows a command with the agent's reason, and offers to allow it", () => {
        const request = permissionApproval({
            tool: "bash",
            input: { command: "make x", reason: "to build it" },
            cause: { kind: "bashDefault", commands: ["make x"] },
        })
        assert.deepEqual(request.asker, { kind: "agent", reason: "to build it" })
        assert.deepEqual(request.subject, { kind: "command", command: "make x" })
        assert.deepEqual(request.always, { commands: ["make x"] })
        const other = permissionApproval({
            tool: "bash",
            input: { command: "make y" },
            cause: { kind: "bashDefault", commands: ["make y"] },
        })
        assert.notEqual(request.session!.key, other.session!.key, "for the session: exactly this command")
    })

    it("offers no always where an allow rule wouldn't end the question", () => {
        const command = { tool: "bash", input: { command: "ssh host" } }
        const ruled = permissionApproval({
            ...command,
            cause: { kind: "rule", rule: "bash(ssh *)" },
            ruleFile: "/g/config.toml",
        })
        assert.equal(ruled.always, undefined)
        assert.ok(ruled.notes![0]!.text.includes("`bash(ssh *)`, in /g/config.toml"))
        assert.ok(ruled.session, "the session's answer stands over the rule")
        for (const kind of ["session", "redirect"] as const) {
            assert.equal(permissionApproval({ ...command, cause: { kind } }).always, undefined, kind)
        }
    })

    it("covers an MCP tool by its server's name, and a file by its path", () => {
        const call = (input: Record<string, unknown>) =>
            permissionApproval({
                tool: "mcp__github__issue_write",
                input,
                cause: { kind: "default" },
                metadata: issues,
            })
        const request = call({ title: "A", labels: ["x"], body: undefined })
        assert.deepEqual(request.subject, {
            kind: "tool_call",
            tool: "issue_write",
            server: "github",
            arguments: { title: "A", labels: '[\n  "x"\n]' },
        })
        assert.deepEqual(request.always, { rules: ["mcp(github, issue_write)"] })
        assert.equal(request.session!.key, call({ title: "B" }).session!.key, "for the session: the tool")
        assert.match(request.session!.label, /issue_write/, "and the label says so")

        const read = permissionApproval({ tool: "read", input: { path: "a" }, cause: { kind: "default" } })
        assert.deepEqual(read.always, { rules: ["read(a)"] })
        const list = permissionApproval({ tool: "ls", input: {}, cause: { kind: "default" } })
        assert.deepEqual(list.always, { rules: ["ls"] })
    })

    it("shows a file's change", () => {
        const edits = [{ oldText: "a", newText: "b" }]
        const edit = permissionApproval({ tool: "edit", input: { path: "s/a.ts", edits }, cause: { kind: "default" } })
        assert.equal(edit.title, "Edit `a.ts`?")
        assert.deepEqual(edit.subject, { kind: "change", toolName: "edit", toolInput: { path: "s/a.ts", edits } })
    })

    it("tells the agent why it didn't run", () => {
        assert.equal(notApproved({ outcome: "approved" }), undefined)
        assert.match(notApproved({ outcome: "denied", reason: "use npm", notes: [] })!, /^\[rejected\].*use npm/)
        assert.match(notApproved({ outcome: "not_answered", reason: "in time" })!, /in time.*isn't a denial/)
    })
})
