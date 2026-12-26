/** The last steps: what agents may do without asking, the project's policies, and saving every file in one question. */

import * as fs from "node:fs"
import * as path from "node:path"

import type { Option } from "../../../../extensions/__lib/form.js"
import type { SaveOutcome } from "../../../../extensions/__lib/save.js"
import { clearSettingsCache, repositoryConfigFile } from "../../../../extensions/__lib/settings.js"
import { prepareArtifactPersistence, PROJECT_LOCAL_IGNORE } from "../../__lib/project-config.js"
import { type GitHubForge, type GitHubTracker, loadIntegrationRoles } from "../../integrations/config.js"
import { type ConfigChanges, plannedConfigFiles, workflowChanges } from "../configuration.js"
import { renderIncomingPrIntake } from "../incoming-pr-intake.js"
import { ensureLocalSettingsExclusion } from "../local-settings.js"
import { inspectProjectPermissions, planProjectPermissions } from "../permissions.js"
import { ask, row, type SetupHost, type Snapshot } from "./asking.js"
import type { Progress, Tools } from "./progress.js"
import { providersOf } from "./tools.js"

const POLICIES = ".piton/POLICIES.md"

interface Grant {
    rule: string
    label: string
    description?: string
}

/** What agents do most at each tracker, as rules for its server. A forge alone gets only the reads. */
function grantsFor(tools: Tools): Grant[] {
    return providersOf(tools).flatMap((provider): Grant[] => {
        const server = tools.servers[provider]!.name
        const mcp = (tool: string) => `mcp(${server}, ${tool})`
        const read = {
            rule: mcp("hint: readOnly"),
            label: provider === "github" ? "Read issues and pull requests" : "Read issues and projects",
            description: `Everything ${server} marks as read-only`,
        }
        if (tools.tracker !== provider) return [read]
        switch (provider) {
            case "github":
                return [
                    read,
                    {
                        rule: mcp("projects_write"),
                        label: "Update Project items",
                        description: "Status, phase, and priority",
                    },
                    { rule: mcp("issue_write"), label: "Create and edit issues" },
                    { rule: mcp("add_issue_comment"), label: "Comment on issues" },
                    {
                        rule: mcp("update_issue_comment"),
                        label: "Edit comments",
                        description: "Such as a published plan",
                    },
                ]
            case "linear":
                return [
                    read,
                    { rule: mcp("save_project"), label: "Create and edit projects" },
                    { rule: mcp("save_issue"), label: "Create and edit issues" },
                    {
                        rule: mcp("save_document"),
                        label: "Create and edit documents",
                        description: "Such as a published plan",
                    },
                    { rule: mcp("save_comment"), label: "Comment on issues and projects" },
                ]
        }
    })
}

export type PermissionsAsked =
    | { state: "left" }
    /** Every rule is covered already, or there's none to offer. */
    | { state: "not_asked" }
    /** The rules agreed to, and who they're for; none when the user wants to be asked. */
    | { state: "answered"; permissions: NonNullable<Progress["permissions"]> }

/** Asks which rules to save. `kept` is the user's earlier answer: one with no rules stays that way. */
export async function askPermissions(
    host: SetupHost,
    tools: Tools,
    kept: Progress["permissions"],
): Promise<PermissionsAsked> {
    const grants = grantsFor(tools)
    if (grants.length === 0) return { state: "not_asked" }
    const { rules } = inspectProjectPermissions(host.cwd, { rules: grants.map(({ rule }) => rule) }, host.catalog())
    const open = grants.filter(({ rule }) =>
        rules.some((result) => result.rule === rule && result.status === "available"),
    )
    if (open.length === 0) return { state: "not_asked" }
    const blocked = (rule: string) =>
        rules.find((result) => result.rule === rule)!.tools.filter((tool) => tool.blockers.length > 0).length
    const names = providersOf(tools).map((provider) => (provider === "github" ? "GitHub" : "Linear"))
    const answers = await ask(host, {
        title: `What may agents do on ${names.join(" and ")} without asking?`,
        notes: [
            {
                text: `Each applies to everything your ${names.join(" and ")} key can reach. Submitting and merging still wait for you.`,
            },
        ],
        fields: [
            {
                id: "allow",
                kind: "choices",
                options: open.map(({ rule, label, description }): Option => {
                    const still = blocked(rule)
                    return {
                        id: rule,
                        label: names.length > 1 ? `${label} (${/^mcp\(([^,]+)/.exec(rule)![1]})` : label,
                        description: [
                            description,
                            still > 0 ? `${still} of its tools still ask, by your own rules` : undefined,
                        ]
                            .filter(Boolean)
                            .join(". "),
                    }
                }),
                chosen: open.map(({ rule }) => rule).filter((rule) => !kept || kept.allow.includes(rule)),
            },
            {
                id: "for",
                kind: "settings",
                settings: [
                    row(
                        "target",
                        "Save for",
                        [
                            { id: "local", label: "Only me", description: "Stays out of Git" },
                            { id: "project", label: "Everyone", description: "Committed with the project" },
                        ],
                        kept?.target ?? "local",
                    ),
                ],
            },
        ],
        dismiss: "Always ask me",
    })
    if (host.signal?.aborted) return { state: "left" }
    return {
        state: "answered",
        permissions: answers
            ? { target: answers.option("for", "target") as "project" | "local", allow: answers.several("allow") ?? [] }
            : { target: kept?.target ?? "local", allow: [] },
    }
}

/** The policies' whole text; empty for none. Nothing when the user left. */
export async function askPolicies(
    host: SetupHost,
    snapshot: Snapshot,
    kept: string | undefined,
): Promise<string | undefined> {
    const file = snapshot.files.find((candidate) => candidate.path === POLICIES)
    const now = file?.exists ? file.content : ""
    const answers = await ask(host, {
        title: "Any rules for how agents work here?",
        notes: [
            { text: "For example: “Every change to the API updates docs/api.md.” You can add them later." },
            ...(now ? [{ text: "Left empty, the file stays as it is." }] : []),
        ],
        fields: [{ id: "policies", kind: "text", value: kept || now, placeholder: "Your rules", multiline: true }],
        dismiss: "Skip",
    })
    if (host.signal?.aborted) return undefined
    return answers?.text("policies") ?? ""
}

export interface Saving {
    files: { path: string; content: string }[]
    /** What still has to happen for the fork intake to work. */
    intake?: ReturnType<typeof renderIncomingPrIntake>["prerequisites"]
}

/** Every file setup saves, each once, with its whole new content. */
export function filesToSave(host: SetupHost, snapshot: Snapshot, progress: Progress): Saving {
    const root = snapshot.repositoryRoot
    const tools = progress.tools!
    const sheet = progress.sheet!
    const github = tools.servers.github
    const forge: GitHubForge | undefined =
        tools.forge === "github"
            ? { provider: "github", mcpServer: github!.name, repository: tools.repository! }
            : undefined
    const tracker = progress.applied?.tracker
    const { format, username } = sheet.branches
    const off = { provider: "none" as const }
    const now = rolesNow(host.cwd)
    const workflow = workflowChanges({
        branchFormat: format,
        ...(tracker ? { tracker } : now.tracker ? { tracker: off } : {}),
        ...(forge ? { forge } : now.forge ? { forge: off } : {}),
        ...(username ? { username } : {}),
    })
    const permissions = progress.permissions
    const rules: ConfigChanges =
        permissions && permissions.allow.length > 0
            ? planProjectPermissions(host.cwd, { ...permissions, ask: [] }, host.catalog()).changes
            : { shared: {}, local: {} }
    // One edit per file: the tracker and shared rules are both in config.toml, a username and personal rules both in its .local.
    const merged: ConfigChanges = {
        shared: { ...workflow.shared, ...rules.shared },
        local: { ...workflow.local, ...rules.local },
    }
    const files = plannedConfigFiles(host.cwd, merged).flatMap((edit) => {
        if (edit.content === null) return []
        // Before the question: the daemon writes the files itself at the yes.
        if (edit.sharing === "local") ensureLocalSettingsExclusion(root, repositoryConfigFile("local"))
        return [{ path: edit.path, content: edit.content }]
    })
    const policies = progress.policies?.trim()
    const saved = snapshot.files.find((file) => file.path === POLICIES)
    if (policies && !(saved?.exists && saved.content.trim() === policies)) {
        const text = policies.startsWith("#") ? policies : `# Project Policies\n\n${policies}`
        files.push({ path: path.join(root, POLICIES), content: `${text}\n` })
    }
    if (!progress.private && snapshot.projectLocalIgnore.state === "append") {
        const file = path.join(root, ".gitignore")
        const before = fs.existsSync(file) ? fs.readFileSync(file, "utf-8") : ""
        const gap = before.length > 0 && !before.endsWith("\n") ? "\n" : ""
        files.push({ path: file, content: `${before}${gap}${PROJECT_LOCAL_IGNORE}\n` })
    }
    if (sheet.provider === "github" && sheet.intakeSecret && forge && !progress.private) {
        const rendered = renderIncomingPrIntake({
            forge,
            tracker: tracker as GitHubTracker,
            tokenSecret: sheet.intakeSecret,
        })
        files.push({ path: path.join(root, rendered.file.path), content: rendered.file.content })
        return { files, intake: rendered.prerequisites }
    }
    return { files }
}

/** Which roles are configured now, or turned off here or in a parent folder: only those need turning off. */
function rolesNow(cwd: string): { tracker: boolean; forge: boolean } {
    try {
        const { tracker, forge } = loadIntegrationRoles(cwd)
        return { tracker: tracker.state === "on", forge: forge.state === "on" }
    } catch {
        // An invalid table is replaced either way.
        return { tracker: true, forge: true }
    }
}

export async function saveFiles(host: SetupHost, files: Saving["files"]): Promise<SaveOutcome> {
    // Nothing to ask when every file says it already: the daemon refuses a save without files.
    const outcome: SaveOutcome =
        files.length === 0
            ? { outcome: "saved", files: [] }
            : await host.save({
                  title: "Save this setup?",
                  asker: { kind: "extension", reason: "It’s what you chose in the forms. Nothing is committed." },
                  files,
              })
    if (outcome.outcome === "saved") {
        clearSettingsCache()
        prepareArtifactPersistence(host.cwd)
    }
    return outcome
}
