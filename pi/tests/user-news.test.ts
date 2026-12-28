import "./host-runtime.ts"

import assert from "node:assert/strict"
import { describe, it } from "node:test"

import type { ExtensionAPI, ToolDefinition } from "@earendil-works/pi-coding-agent"

import type { SessionChannel, UserNews } from "../extensions/__lib/agent.ts"
import userNews, { registerUserNewsTool, USER_NEWS_TOOL } from "../extensions/user-news/index.ts"
import { setNewsReporter, tellFinished } from "../workflows/extensions/__lib/user-news.ts"

// The daemon's side: cli/src/session/user_news.rs and cli/tests/e2e/notifications.mjs. That Done on a parent tells it is
// in workflow-integration.test.ts.
const session: SessionChannel = { kind: "session", socket: "/nowhere", token: "t" }

function collect(register: (pi: ExtensionAPI) => void): ToolDefinition[] {
    const tools: ToolDefinition[] = []
    register({ registerTool: (t: ToolDefinition) => void tools.push(t) } as unknown as ExtensionAPI)
    return tools
}

describe("tell_user", () => {
    it("gives the daemon the news", async () => {
        const sent: UserNews[] = []
        const [tool] = collect((pi) =>
            registerUserNewsTool(pi, session, async (_session, news) => void sent.push(news)),
        )
        assert.equal(tool.name, USER_NEWS_TOOL)
        const news = { headline: "The API is going away", context: "It closes in March." }
        await tool.execute("c", news as never, undefined, undefined, {} as never)
        assert.deepEqual(sent, [news])
    })

    it("isn't there outside a session piton's daemon launched", () => {
        assert.deepEqual(collect(userNews), [])
    })
})

describe("the workflow's finish", () => {
    it("never fails the step when the daemon can't be told", async () => {
        setNewsReporter(async () => {
            throw new Error("no daemon")
        })
        try {
            await tellFinished("epic")
        } finally {
            setNewsReporter(undefined)
        }
    })

    it("is news of a parent, never of a plain Task, whose shipping is told already", async () => {
        const told: string[] = []
        setNewsReporter(async (news) => void told.push(news.headline))
        try {
            await tellFinished("task")
            assert.deepEqual(told, [])
            await tellFinished("epic")
            await tellFinished("parentTask")
            assert.equal(new Set(told).size, 2)
        } finally {
            setNewsReporter(undefined)
        }
    })
})
