/** The Linear setup sheet: the team, its statuses matched to Piton's steps, phase, labels' scope, and branch names. */

import type { Option, Setting } from "../../../../extensions/__lib/form.js"
import type { LinearTracker } from "../../integrations/config.js"
import {
    inspectLinearWorkspace,
    LINEAR_STATUS_DEFAULTS,
    type LinearWorkspaceInspection,
    projectStatusesForTeam,
    type StatusProposalEntry,
} from "../../integrations/tracker/linear/workspace.js"
import { ask, providerOptions, repeated, row, type SetupHost, warnings, yesNo } from "./asking.js"
import { branchRow, readBranches, usernameProblem } from "./branches.js"
import { type LinearSheet, STATUS_KEYS, type Tools } from "./progress.js"

type Team = LinearWorkspaceInspection["teams"][number]
type Scope = "issues" | "projects"
type Statuses = LinearSheet["statuses"]
type Chosen = Statuses["issues"]["backlog"] | Statuses["projects"]["backlog"]
type StatusKey = (typeof STATUS_KEYS)[number]
/** What each step starts at: a status, or nothing where the user has to choose. */
type Draft = Record<Scope, Partial<Record<StatusKey, Chosen>>>

const LABELS: Record<StatusKey, string> = {
    backlog: "Backlog",
    todo: "Todo",
    inProgress: "In progress",
    inReview: "In review",
    done: "Done",
    canceled: "Canceled",
}

/** A new status for `key`: the default's kind and color, under `name`. */
const created = (scope: Scope, key: StatusKey, name: string = LINEAR_STATUS_DEFAULTS[scope][key].name) =>
    ({ create: { ...LINEAR_STATUS_DEFAULTS[scope][key], name } }) as Chosen

const nameOf = (chosen: Chosen) => ("existing" in chosen ? chosen.existing : chosen.create.name)

function statusesIn(scope: Scope, team: Team, workspace: LinearWorkspaceInspection): string[] {
    const statuses = scope === "issues" ? team.issueStatuses : projectStatusesForTeam(workspace.projectStatuses, team)
    return statuses.map((status) => status.name)
}

/** The team's proposal, with the statuses the project uses now where they're still there. */
function opening(team: Team, workspace: LinearWorkspaceInspection, current: LinearTracker | undefined): Draft {
    const scoped = (scope: Scope) =>
        Object.fromEntries(
            STATUS_KEYS.flatMap((key) => {
                const saved = current?.statuses[scope][key]
                if (saved && statusesIn(scope, team, workspace).includes(saved)) return [[key, { existing: saved }]]
                const entry = proposed(scope, key, team.statusProposal[scope][key])
                return entry ? [[key, entry]] : []
            }),
        )
    return { issues: scoped("issues"), projects: scoped("projects") }
}

function proposed(scope: Scope, key: StatusKey, entry: StatusProposalEntry): Chosen | undefined {
    if ("existing" in entry) return entry
    // The default's name is taken by a status that doesn't fit: only the user can say what to use.
    return "conflict" in entry ? undefined : created(scope, key)
}

function statusRows(scope: Scope, draft: Draft, existing: string[]): Setting[] {
    const names = [...new Set(existing)]
    return STATUS_KEYS.map((key) => {
        const chosen = draft[scope][key]
        const fresh = chosen && "create" in chosen ? chosen.create.name : LINEAR_STATUS_DEFAULTS[scope][key].name
        const taken = names.some((name) => name.toLowerCase() === fresh.toLowerCase())
        const options: Option[] = [
            ...names.map((name) => ({ id: `existing:${name}`, label: name })),
            ...(taken ? [] : [{ id: "new", label: `New: ${fresh}` }]),
        ]
        const at = chosen === undefined ? undefined : "existing" in chosen ? `existing:${chosen.existing}` : "new"
        return row(key, LABELS[key], options, options.some((option) => option.id === at) ? at : undefined, {
            own: true,
        })
    })
}

export async function askLinearSheet(
    host: SetupHost,
    tools: Tools,
    state: { kept?: LinearSheet; current?: LinearTracker; bound: boolean; problems: string[] },
): Promise<LinearSheet | undefined> {
    const workspace = await inspectLinearWorkspace(
        { credentialEnv: tools.servers.linear!.credentialEnv },
        providerOptions(host),
    )
    const { kept, current } = state
    if (workspace.teams.length === 0) throw new Error("the Linear key reaches no team")
    const wanted = kept?.team ?? current?.team
    let team =
        workspace.teams.find(({ name }) => name === wanted) ??
        (workspace.teams.length === 1 ? workspace.teams[0] : undefined)
    let draft = team ? (kept ? structuredClone(kept.statuses) : opening(team, workspace, current)) : undefined
    let sheet: Pick<LinearSheet, "phase" | "scope" | "branches"> = kept ?? {
        phase: current ? current.phase !== undefined : true,
        scope: current?.phase?.issues.scope ?? Object.values(current?.labels?.groups ?? {})[0]?.scope ?? "workspace",
        branches: undefined as never,
    }
    let problems = state.problems
    while (true) {
        if (!team) {
            const answers = await ask(host, {
                title: `Which team of ${workspace.workspace.name} does this project use?`,
                notes: warnings(problems),
                fields: [
                    {
                        id: "team",
                        kind: "choice",
                        options: workspace.teams.map(({ id, name, key }) => ({ id, label: `${name} (${key})` })),
                    },
                ],
            })
            if (!answers) return undefined
            team = workspace.teams.find(({ id }) => id === answers.choice("team"))!
            draft = opening(team, workspace, undefined)
        }
        const teams = state.bound ? [team] : workspace.teams
        const missing = (["issues", "projects"] as const).flatMap((scope) =>
            STATUS_KEYS.filter((key) => !draft![scope][key]),
        ).length
        const creates = (["issues", "projects"] as const).some((scope) =>
            Object.values(draft![scope]).some((entry) => "create" in entry),
        )
        const notes = [
            missing === 0
                ? "Everything is filled in."
                : missing === 1
                  ? "One status needs your choice."
                  : `${missing} statuses need your choice.`,
            ...(creates ? ["Statuses marked new will be created."] : []),
        ]
        const answers = await ask(host, {
            title: "Match Piton’s steps to your Linear statuses",
            notes: [{ text: notes.join(" ") }, ...warnings(problems)],
            fields: [
                {
                    id: "setup",
                    kind: "settings",
                    settings: [
                        row(
                            "team",
                            "Team",
                            teams.map(({ id, name, key }) => ({ id, label: `${name} (${key})` })),
                            team.id,
                            {
                                ...(state.bound ? { description: "Started work uses it, so it stays" } : {}),
                            },
                        ),
                        branchRow(host.cwd, sheet.branches, "linear"),
                        yesNo("phase", "Show the current phase", sheet.phase, {
                            description: "Planning, Execution, Self-Review, as labels",
                        }),
                        row(
                            "scope",
                            "Create labels for",
                            [
                                { id: "workspace", label: "The whole workspace" },
                                { id: "team", label: "Only the team" },
                            ],
                            sheet.scope,
                        ),
                    ],
                },
                {
                    id: "issues",
                    label: "Issues",
                    kind: "settings",
                    settings: statusRows("issues", draft!, statusesIn("issues", team, workspace)),
                },
                {
                    id: "projects",
                    label: "Projects, which are Epics",
                    kind: "settings",
                    settings: statusRows("projects", draft!, statusesIn("projects", team, workspace)),
                },
            ],
        })
        if (!answers) return undefined
        const branches = readBranches(answers, sheet.branches)
        sheet = {
            phase: answers.option("setup", "phase") === "yes",
            scope: answers.option("setup", "scope") as LinearSheet["scope"],
            branches,
        }
        problems = usernameProblem(branches)
        const next = workspace.teams.find(({ id }) => id === answers.option("setup", "team"))!
        if (next.id !== team.id) {
            // Another team has other statuses: the sheet shows its own.
            team = next
            draft = opening(team, workspace, undefined)
            continue
        }
        for (const scope of ["issues", "projects"] as const)
            for (const key of STATUS_KEYS)
                draft![scope][key] = readStatus(
                    scope,
                    key,
                    draft!,
                    answers.row(scope, key)!,
                    statusesIn(scope, team, workspace),
                )
        for (const scope of ["issues", "projects"] as const) {
            const twice = repeated(STATUS_KEYS.map((key) => nameOf(draft![scope][key]!)))
            if (twice.length > 0)
                problems.push(
                    `${scope === "issues" ? "Two issue steps" : "Two Project steps"} use “${twice[0]}”. Each step needs its own status.`,
                )
        }
        if (problems.length > 0) continue
        return { provider: "linear", team: team.name, statuses: draft as Statuses, ...sheet }
    }
}

/** The row's status. A name that's there already is that status, however it was typed. */
function readStatus(
    scope: Scope,
    key: StatusKey,
    draft: Draft,
    picked: { option: string } | { own: string },
    existing: string[],
): Chosen {
    if ("own" in picked) {
        const name = picked.own.trim()
        const same = existing.find((candidate) => candidate.toLowerCase() === name.toLowerCase())
        return same ? { existing: same } : created(scope, key, name)
    }
    if (picked.option !== "new") return { existing: picked.option.slice("existing:".length) }
    const before = draft[scope][key]
    return before && "create" in before ? before : created(scope, key)
}
