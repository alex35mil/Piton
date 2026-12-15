// What a chat's agent is for, from its scope: the app's chat helps with Piton itself, a project's is the project's
// agent, and a parent's manages its Epic or parent Task. Piton's role note says where the project's earlier work lives
// (its tracker and forge), since a chat's own history holds only the conversation. A project's agent also takes the
// user's own instructions: `PROJECT_AGENT[.local].md` replaces Piton's role (a one-line preamble stays) and
// `APPEND_PROJECT_AGENT[.local].md` adds to it, in any level of piton's configuration chain (`piton config resolve`).

import { type ChatScope } from "../__lib/agent.js"
import { type Contribution } from "../__lib/piton-context.js"
import { resolveSettingsAsync, section, type FileValue, type ResolvedProjectAgent } from "../__lib/settings.js"

/** Where the notes render in `<piton>`: right after the memory, Piton's role before the user's own instructions. */
const ROLE_ORDER = 110
const OWN_ORDER = 111

const EARLIER_WORK =
    "The project's plans, decisions, research, and what each Task delivered live in its tracker and forge (issues, their comments, pull requests), not in this chat. When the user asks what was decided or done, search there before answering from memory."

const APP = [
    "You are Piton's own chat: you help the user with Piton, how it works and how to configure it. You have no project: don't read or change repositories.",
    "Answer from Piton's MCP server (`piton`): its `schema`, `explain`, `get`, and `check` tools for configuration, and `search_docs` and its docs resources for how Piton works, its workflows included. Don't answer from memory. Change configuration only with its `set`, which the user approves as a diff.",
].join("\n\n")

/** What a project's agent is told even when the user's own file replaces its role. */
const PROJECT_PREAMBLE =
    "You are this project's agent: you start sessions for work with `start_session`, and those sessions implement it."

const PROJECT = [
    PROJECT_PREAMBLE,
    "Discuss with the user what to build, whether it's possible or worth it, and how at a high level.",
    "- File the work in the project's tracker (with the workflows' skills when the project uses them: `/backlog`, `/todo`, a new Epic or Task).",
    "- Start sessions with `start_session` when the user asks; a first message of only a tracker item (`#12 Fix login`) asks to start one for it. Never run `/task` or `/epic` here yourself.",
    "- By default, write nothing in the repository outside `.piton/.local/`. When the user asks for a small change committed directly, make and commit it; push only with their approval.",
    "- Questions about Piton itself: its MCP server (`piton`).",
    EARLIER_WORK,
].join("\n")

const PARENT = [
    "You are the manager of this Epic or parent Task, in its own worker. Run its workflow (`/epic`, or `/task` for a parent Task): shape and review the plan with the user, then, once its Task list is accepted and the user asks, drive it as the workflow says. Start its Tasks with `start_session`, hear from them through messages, and finish the parent.",
    "- The Tasks implement; you make only small finishing commits here.",
    "- Questions about Piton itself: its MCP server (`piton`).",
    EARLIER_WORK,
].join("\n")

/** A project agent's own instruction files as resolved, or why they can't be read. */
export type ProjectAgentFiles = { kind: "read"; files: ResolvedProjectAgent } | { kind: "unreadable"; error: string }

/**
 * A project agent's own instruction files, read without blocking pi's process; the role renders from the last read.
 * Other scopes have none and never read.
 */
export class ProjectAgentCache {
    files: ProjectAgentFiles = { kind: "read", files: { append: [] } }

    constructor(
        private readonly scope: ChatScope,
        private readonly read: (cwd: string) => Promise<ResolvedProjectAgent> = async (cwd) =>
            section((await resolveSettingsAsync(cwd)).project_agent),
    ) {}

    async refresh(cwd: string): Promise<void> {
        switch (this.scope.kind) {
            case "app":
            case "parent":
                return
            case "project":
                break
        }
        try {
            this.files = { kind: "read", files: await this.read(cwd) }
        } catch (error) {
            this.files = { kind: "unreadable", error: error instanceof Error ? error.message : String(error) }
        }
    }
}

/**
 * Piton's note on what this chat's agent is for. A project's agent whose own `PROJECT_AGENT.md` replaces the role keeps
 * only the preamble; `projectAgent` is read only for a project's chat.
 */
export function roleContribution(scope: ChatScope, projectAgent: () => ProjectAgentFiles): Contribution {
    switch (scope.kind) {
        case "app":
            return piton("Your role: Piton's helper", APP)
        case "parent":
            return piton("Your role: the parent's manager", PARENT)
        case "project": {
            const title = "Your role: the project's agent"
            const files = projectAgent()
            switch (files.kind) {
                case "unreadable":
                    return piton(
                        title,
                        `${PROJECT}\n\nYour own instructions (PROJECT_AGENT.md, APPEND_PROJECT_AGENT.md) can't be read; tell the user: ${files.error}`,
                    )
                case "read":
                    return piton(title, files.files.replace ? PROJECT_PREAMBLE : PROJECT)
            }
        }
    }
}

/** The user's own instructions for a project's agent: its replacing file, then every added one. */
export function projectAgentContribution(
    scope: ChatScope,
    projectAgent: () => ProjectAgentFiles,
): Contribution | undefined {
    switch (scope.kind) {
        case "app":
        case "parent":
            return undefined
        case "project": {
            const files = projectAgent()
            switch (files.kind) {
                case "unreadable":
                    return undefined
                case "read": {
                    const { replace, append } = files.files
                    const own = [...(replace ? [replace] : []), ...append]
                    return own.length > 0 ? ownInstructions(own) : undefined
                }
            }
        }
    }
}

function piton(title: string, text: string): Contribution {
    return { id: "chat-role", order: ROLE_ORDER, title, content: { kind: "note", text } }
}

/** The user's own files, whole, each under the file it came from. Not Piton's guidance: never counted or cut. */
function ownInstructions(files: FileValue<string>[]): Contribution {
    const text =
        files.length === 1
            ? files[0]!.value.trim()
            : files.map((f) => `## From ${f.path}\n\n${f.value.trim()}`).join("\n\n")
    return {
        id: "project-agent",
        order: OWN_ORDER,
        title: "Your instructions from the user",
        content: { kind: "userContent", text },
    }
}
