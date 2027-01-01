// What a chat's agent is for, from what it runs in: the Assistant helps with Piton itself, a project's is the
// project's agent, a thread is a focused chat of that project with the same role, and a parent's manages its Epic or
// parent Task. Piton's role note says where the project's earlier work lives (its tracker and forge), since a chat's own
// history holds only the conversation. A project's agent and a thread also take the user's own instructions, each
// role its own files (`piton config resolve`'s `role_instructions`): `PROJECT_AGENT[.local].md` and
// `THREAD[.local].md` replace Piton's role (a one-line preamble stays), `APPEND_PROJECT_AGENT[.local].md` and
// `APPEND_THREAD[.local].md` add to it, in any level of piton's configuration chain.

import { type ChatAgent, type FactSubject } from "../__lib/agent.js"
import { type Contribution } from "../__lib/piton-context.js"
import { resolveSettingsAsync, section, type ChatRole, type FileValue, type RoleFiles } from "../__lib/settings.js"

/** Where the notes render in `<piton>`: right after the memory, Piton's role before the user's own instructions. */
const ROLE_ORDER = 110
const OWN_ORDER = 111

const EARLIER_WORK =
    "The project's plans, decisions, research, and what each Task delivered live in its tracker and forge (issues, their comments, pull requests), not in this chat. When the user asks what was decided or done, search there before answering from memory."

const APP = [
    "You are Piton's Assistant: you help the user with Piton, how it works and how to configure it. You have no project: don't read or change repositories.",
    "Answer from Piton's MCP server (`piton`): its `schema`, `explain`, `get`, and `check` tools for configuration, and `search_docs` and its docs resources for how Piton works, its workflows included. Don't answer from memory. Change configuration only with its `set`, which the user approves as a diff.",
].join("\n\n")

/** What a project's agent and a thread are told even when the user's own file replaces their role. */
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

/** The role whose own files `agent` reads; none for the app's and a parent's chat. */
export function roleOf(agent: ChatAgent): ChatRole | undefined {
    switch (agent.kind) {
        case "app":
        case "parent":
            return undefined
        case "project":
            return "project_agent"
        case "thread":
            return "thread"
    }
}

/** A role's own instruction files as resolved, or why they can't be read. */
export type RoleInstructionFiles = { kind: "read"; files: RoleFiles } | { kind: "unreadable"; error: string }

/**
 * The agent's role's own instruction files, read without blocking pi's process; the role renders from the last read.
 * An agent with no role files never reads.
 */
export class RoleInstructionsCache {
    files: RoleInstructionFiles = { kind: "read", files: { append: [] } }

    constructor(
        private readonly agent: ChatAgent,
        private readonly read: (cwd: string, role: ChatRole) => Promise<RoleFiles> = async (cwd, role) =>
            section((await resolveSettingsAsync(cwd)).role_instructions)[role],
    ) {}

    async refresh(cwd: string): Promise<void> {
        const role = roleOf(this.agent)
        if (!role) return
        try {
            this.files = { kind: "read", files: await this.read(cwd, role) }
        } catch (error) {
            this.files = { kind: "unreadable", error: error instanceof Error ? error.message : String(error) }
        }
    }
}

/** A role's file names, for the note when they can't be read. */
function fileNames(role: ChatRole): string {
    switch (role) {
        case "project_agent":
            return "PROJECT_AGENT.md, APPEND_PROJECT_AGENT.md"
        case "thread":
            return "THREAD.md, APPEND_THREAD.md"
    }
}

/** The heading a parent's chat's role takes: the manager of its item, named by kind when the relations know it. */
export function managerTitle(subject: Extract<FactSubject, { kind: "parent" }>): string {
    const kind = (() => {
        switch (subject.parent) {
            case "epic":
                return "Epic "
            case "task":
                return "parent Task "
            case undefined:
                return ""
        }
    })()
    const named = subject.item.reference ? `${subject.item.reference} ${subject.item.title}` : subject.item.title
    return `Your role: manager of ${kind}${named}`
}

/**
 * Piton's note on what this chat's agent is for. A project's agent or a thread whose own replacing file replaces the
 * role keeps only the preamble; `files` is read only for them.
 */
export function roleContribution(agent: ChatAgent, files: () => RoleInstructionFiles): Contribution {
    const withFiles = (title: string, role: ChatRole) => {
        const read = files()
        switch (read.kind) {
            case "unreadable":
                return piton(
                    title,
                    `${PROJECT}\n\nYour own instructions (${fileNames(role)}) can't be read; tell the user: ${read.error}`,
                )
            case "read":
                return piton(title, read.files.replace ? PROJECT_PREAMBLE : PROJECT)
        }
    }
    switch (agent.kind) {
        case "app":
            return piton("Your role: Piton's Assistant", APP)
        case "parent":
            return piton(managerTitle(agent), PARENT)
        case "project":
            return withFiles("Your role: the project's agent", "project_agent")
        case "thread":
            return withFiles("Your role: a thread of the project's agent", "thread")
    }
}

/** The user's own instructions for the agent's role: its replacing file, then every added one. */
export function roleInstructionsContribution(
    agent: ChatAgent,
    files: () => RoleInstructionFiles,
): Contribution | undefined {
    if (!roleOf(agent)) return undefined
    const read = files()
    switch (read.kind) {
        case "unreadable":
            return undefined
        case "read": {
            const { replace, append } = read.files
            const own = [...(replace ? [replace] : []), ...append]
            return own.length > 0 ? ownInstructions(own) : undefined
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
        id: "role-instructions",
        order: OWN_ORDER,
        title: "Your instructions from the user",
        content: { kind: "userContent", text },
    }
}
