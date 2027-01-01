/**
 * Starts Extension
 *
 * Sessions an agent starts for the user: a project's or a parent's chat, or any session of a project (a thread, or a
 * session in a worker such as a Task's). `start_session` starts work the user asked for: a tracker item (the daemon
 * decides its worker, first prompt, and base branch, and an Epic's item starts the Epic's own chat) or a prompt, with
 * the settings the user named. `request_start_permission` asks the user for this agent's permission up front, so a chat
 * the user tells to drive an Epic doesn't wait on them for each start. The daemon decides and asks
 * (`cli/src/agent/session_starts.rs`). An agent is told when a start it asked for fails, and may retry it once
 * (`retry_session`, `cli/src/agent/failed_starts.rs`). The Assistant has no project and gets none of them, and outside a
 * session piton's daemon launched nothing is registered. Only a parent's chat follows what it starts beyond that; every
 * other agent starts work and forgets it.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import {
    channel,
    requestStartPermission,
    retrySession,
    sessionFacts,
    startSession,
    type FactOwner,
    type SessionChannel,
    type StartOutcome,
    type StartRequest,
    type Started,
} from "../__lib/agent.js"

export const START_TOOLS = ["start_session", "request_start_permission", "retry_session"] as const

/** The daemon's requests, replaceable in tests. */
export interface StartApi {
    start: typeof startSession
    permission: typeof requestStartPermission
    retry: typeof retrySession
}

type Text = { content: Array<{ type: "text"; text: string }>; details: unknown }

function text(value: string, details: unknown): Text {
    return { content: [{ type: "text", text: value }], details }
}

function result<T>(outcome: StartOutcome<T>, done: (value: T) => string): Text {
    switch (outcome.kind) {
        case "done":
            return text(done(outcome.value), outcome)
        case "refused": {
            const { kind, ...rest } = outcome.refusal
            return text(`Refused (${kind}): ${JSON.stringify(rest)}`, outcome)
        }
        case "notDone":
            return text(`Not done: ${outcome.reason}`, outcome)
    }
}

/** What the agent reads about a start. */
export function describeStarted(started: Started): string {
    switch (started.kind) {
        case "session": {
            const { key, title, workspace } = started.session
            const where = workspace ? ` in ${workspace}` : " in a new worker"
            return `Started session ${key}${title ? ` (${title})` : ""}${where}. It runs in the background; tell the user it started. If it can't start after all, you get a notice.`
        }
        case "chat":
            return `Started the item's own chat (chat ${started.chat}): its agent takes it from here. Tell the user it started.`
        case "trust_needed":
            return "Not started: the project's trust is undecided. Ask the user to open the project in Piton and decide it."
    }
}

const SETTINGS = Type.Object({
    profile: Type.Optional(
        Type.String({ description: "A model profile from [models.profiles], when the user named one" }),
    ),
    model: Type.Optional(
        Type.String({ description: "A model as provider/id, when the user named one (not with profile)" }),
    ),
    thinking: Type.Optional(
        Type.Enum(["off", "minimal", "low", "medium", "high", "xhigh", "max"], {
            type: "string",
            description: "A thinking level, when the user named one",
        }),
    ),
    gates: Type.Optional(
        Type.Object({
            plan: Type.Optional(Type.Boolean({ description: "true: the plan waits for the user's approval" })),
            submit: Type.Optional(Type.Boolean({ description: "true: commit, push, and the PR wait for the user" })),
            ship: Type.Optional(
                Type.Boolean({ description: "true: the merge waits for the user; false ships on its own" }),
            ),
        }),
    ),
})

/** Registers the start tools when the session's owner starts sessions: every one but the Assistant, which has no project. */
export function registerStartTools(
    pi: ExtensionAPI,
    session: SessionChannel,
    owner: FactOwner,
    api: StartApi = { start: startSession, permission: requestStartPermission, retry: retrySession },
): void {
    switch (owner.kind) {
        case "standalone":
        case "thread":
            break
        case "chat":
            switch (owner.subject.kind) {
                case "app":
                    return
                case "project":
                case "parent":
                    break
            }
    }
    pi.registerTool({
        name: "start_session",
        label: "start session",
        description:
            "Start a session for work the user asked you to start: a tracker item (by reference such as #12 or ENG-12, or a Linear Project's link), or a prompt for work with no item. Never start work the user didn't ask for. Piton decides the rest: the item's worker (an existing one or a new one), the first prompt, and the base branch; an Epic's item starts the Epic's own chat. Put in settings only what the user said (a profile or model, thinking, which gates wait for them); everything else is the project's default. The session starts in the background. piton's daemon asks the user unless their settings or an earlier answer allow it; if it isn't done, tell the user why and don't retry unless they ask. A limit_reached refusal means too many sessions are working right now in this project's pool: tell the user which (it lists them) and start more when some finish; don't retry in a loop.",
        parameters: Type.Object({
            work: Type.Union(
                [
                    Type.Object({
                        kind: Type.Enum(["item"], { type: "string" }),
                        item: Type.String({ description: "The tracker item's reference (#12, ENG-12) or link" }),
                    }),
                    Type.Object({
                        kind: Type.Enum(["prompt"], { type: "string" }),
                        text: Type.String({ description: "The first prompt" }),
                        title: Type.Optional(Type.String({ description: "The session's title" })),
                    }),
                ],
                { description: "What to start" },
            ),
            instructions: Type.Optional(
                Type.String({ description: "For an item: what the user wants added to its first prompt" }),
            ),
            settings: Type.Optional(SETTINGS),
        }),
        async execute(_id, params, signal) {
            const outcome = await api.start(session, params as StartRequest, signal)
            return result(outcome, describeStarted)
        },
    })

    pi.registerTool({
        name: "request_start_permission",
        label: "request start permission",
        description:
            'Ask the user now for your permission to start sessions, when they ask you to start work over time without them ("drive this Epic", "start the rest as they finish"), so later starts don\'t wait for them. Not needed for a single start: start_session asks itself.',
        parameters: Type.Object({
            reason: Type.String({ description: "What you'll start and why, in the user's terms" }),
        }),
        async execute(_id, params, signal) {
            const outcome = await api.permission(session, (params as { reason: string }).reason, signal)
            return result(outcome, () => "Allowed: you start the sessions the user asks for without asking again.")
        },
    })

    pi.registerTool({
        name: "retry_session",
        label: "retry session",
        description:
            "Retry a session whose start failed, in the same session, from the step that failed. Use it when a \"Couldn't start\" notice offers it; start_session would make a second session for the item. It works once per failed start: when it fails again, or the notice says it's the user's, the user has been told. A refusal says why.",
        parameters: Type.Object({
            session: Type.Integer({ description: "The session that failed: the notice's `session`" }),
        }),
        async execute(_id, params, signal) {
            const { session: failed } = params as { session: number }
            const outcome = await api.retry(session, failed, signal)
            switch (outcome.kind) {
                case "retried":
                    return text(
                        `Session ${failed} is starting again. If it fails again, you get a notice and the user is told.`,
                        outcome,
                    )
                case "refused":
                    return text(`Not retried (${outcome.refusal.kind}): ${outcome.message}`, outcome)
            }
        },
    })
}

export default async function starts(pi: ExtensionAPI): Promise<void> {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            break
    }
    let owner: FactOwner
    try {
        owner = (await sessionFacts(session)).owner
    } catch {
        // The facts are every extension's; the permissions extension reports a failed read.
        return
    }
    registerStartTools(pi, session, owner)
}
