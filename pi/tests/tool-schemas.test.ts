import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"
import { createEventBus, type ExtensionAPI, type ToolDefinition } from "@earendil-works/pi-coding-agent"

import { PROJECT_APP_TOOLS, registerProjectAppTools } from "../extensions/project-apps/index.ts"
import { registerChat } from "../extensions/chat/index.ts"
import { ASK_TOOL, PICK_VARIANT_TOOL } from "../extensions/__lib/form.ts"
import { PAGE_TOOLS } from "../extensions/app-control/page/open.ts"
import { OPEN_IOS_APP_TOOL } from "../extensions/app-control/simulator/open.ts"
import { SCREEN_TOOLS } from "../extensions/app-control/tools.ts"
import appControl from "../extensions/app-control/index.ts"
import { registerAskTool } from "../extensions/ask/index.ts"
import { ITEM_TOOLS, registerItemTools } from "../extensions/items/index.ts"
import { askItems } from "../extensions/items/request.ts"
import { HISTORY_TOOLS } from "../extensions/chat/history.ts"
import { MEMORY_TOOLS } from "../extensions/chat/memory.ts"
import { registerStartTools, START_TOOLS } from "../extensions/starts/index.ts"
import { PROTECTED_TOOLS, registerProtectedTools } from "../extensions/permissions/protected.ts"
import { WORKER_TOOLS } from "../extensions/__lib/workers.ts"
import { registerPickVariantTool } from "../extensions/previews/pick.ts"
import { registerShowMockupTool, SHOW_MOCKUP_TOOL } from "../extensions/previews/show.ts"
import { registerStopProcessTool, STOP_PROCESS_TOOL } from "../extensions/processes/index.ts"
import { registerUserNewsTool, USER_NEWS_TOOL } from "../extensions/user-news/index.ts"
import { registerUserRequestTool, USER_REQUEST_TOOL } from "../extensions/user-request/index.ts"
import { CONVERSATION_TOOLS, registerConversationTools } from "../extensions/messages/conversation.ts"
import { MESSAGE_TOOLS, registerMessageTools } from "../extensions/messages/index.ts"
import { registerSubscriptionTools, SUBSCRIPTION_TOOLS, Subscriptions } from "../extensions/messages/subscriptions.ts"
import { registerWorkerTools } from "../extensions/workers/index.ts"
import { assertToolSchema } from "./claude-code-schema-fixture.ts"
import { codingFactories, workflowFactories } from "./workflow-tools-fixture.ts"

/**
 * Every tool the pi package registers, the workers extension's, the start tools, and the protected-file tools as in a
 * Piton session, and the chat extension's as in a project chat's session (rotating).
 */
async function registeredTools(): Promise<ToolDefinition[]> {
    const tools: ToolDefinition[] = []
    const pi = {
        events: createEventBus(),
        on() {},
        registerCommand() {},
        registerProvider() {},
        registerTool: (definition: ToolDefinition) => tools.push(definition),
        getAllTools: () => [],
        getActiveTools: () => [],
        setActiveTools() {},
        getSettings: () => ({}),
    } as unknown as ExtensionAPI
    for (const factory of [...codingFactories, ...workflowFactories]) await factory(pi)
    registerWorkerTools(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerStartTools(pi, { kind: "session", socket: "/nowhere", token: "t" }, { kind: "standalone" })
    registerProtectedTools(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerMessageTools(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerConversationTools(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerStopProcessTool(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerShowMockupTool(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerPickVariantTool(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerProjectAppTools(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerAskTool(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerItemTools(pi, askItems({ kind: "session", socket: "/nowhere", token: "t" }))
    registerUserRequestTool(pi, { kind: "session", socket: "/nowhere", token: "t" })
    registerUserNewsTool(pi, { kind: "session", socket: "/nowhere", token: "t" })
    appControl(pi, "darwin")
    registerSubscriptionTools(
        pi,
        { kind: "session", socket: "/nowhere", token: "t" },
        { kind: "parent", source: "/p", item: { id: "github:o/r#1", title: "E" } },
        new Subscriptions(async () => []),
    )
    registerChat(
        pi,
        { kind: "session", socket: "/nowhere", token: "t" },
        { kind: "project", source: "/p" },
        {
            kind: "rotating",
            idle_gap: 1,
            context_budget: { kind: "tokens", tokens: 1 },
            carry_over: { exchanges: 1, message_length: 1 },
            timestamps: true,
            history_search: { state: "on", results: 1, result_length: 1 },
            memory: { budget: 1, write_mode: "autonomous" },
        },
    )
    return tools
}

// .agents/rules/tool-schemas.md: every tool works with every model (#81). Claude Code's bridge drops a root union, so
// one would reach Claude as an empty object; GLM rejects it.
describe("every registered tool's schema", () => {
    it("has a unique, short ASCII name and a plain object root that Claude Code's bridge keeps as is", async () => {
        const tools = await registeredTools()
        assert.ok(tools.length > 0)
        const names = tools.map((t) => t.name)
        assert.equal(new Set(names).size, names.length, "unique names")
        for (const tool of tools) assertToolSchema(tool)
    })

    it("includes the worker tools, one per operation", async () => {
        const names = (await registeredTools()).map((t) => t.name)
        for (const name of [
            ...WORKER_TOOLS,
            ...PROTECTED_TOOLS,
            ...MEMORY_TOOLS,
            ...HISTORY_TOOLS,
            ...START_TOOLS,
            ...MESSAGE_TOOLS,
            ...CONVERSATION_TOOLS,
            ...SUBSCRIPTION_TOOLS,
            USER_REQUEST_TOOL,
            USER_NEWS_TOOL,
            ASK_TOOL,
            STOP_PROCESS_TOOL,
            SHOW_MOCKUP_TOOL,
            PICK_VARIANT_TOOL,
            OPEN_IOS_APP_TOOL,
            ...PAGE_TOOLS,
            ...SCREEN_TOOLS,
            ...PROJECT_APP_TOOLS,
            ...ITEM_TOOLS,
        ])
            assert.ok(names.includes(name), name)
    })
})
