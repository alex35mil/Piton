/**
 * What setup creates at the tracker: one approval that shows every change of the exact plans, applying those plans and
 * nothing else, and the step only the user can do on GitHub. Each plan keeps its own hash; applying one plans again and
 * refuses when it isn't the approved one.
 */

import type { ApprovalOutcome } from "../../../../extensions/__lib/approval.js"
import type { Note } from "../../../../extensions/__lib/form.js"
import type { GitHubTracker, LinearTracker, TrackerConfig } from "../../integrations/config.js"
import { type GitHubProjectPlan, runGitHubProjectSetup, trackerConfigFor } from "../github-project.js"
import type { CatalogAction } from "../label-catalog.js"
import { applyLinearStatusSetup, previewLinearStatusSetup, type StatusPlan } from "../linear-statuses.js"
import { ask, providerOptions, type SetupHost } from "./asking.js"
import { applyLabels, type LabelPlan, phaseGroups } from "./labels.js"
import type { Applied, GitHubSheet, Labels, LinearSheet, Progress, Tools } from "./progress.js"

type TrackerSheet = GitHubSheet | LinearSheet

/** The tracker's own plan: a GitHub Project's, or Linear statuses'. None when it's applied already. */
export type TrackerPlan =
    | { provider: "github"; plan: GitHubProjectPlan }
    | { provider: "linear"; plan: Extract<StatusPlan, { state: "ready" }> & { planHash: string } }

export type Planned =
    | {
          kind: "ready"
          tracker: TrackerConfig
          plan?: TrackerPlan
      }
    /** What the sheet has to change first. */
    | { kind: "blocked"; problems: string[] }

/**
 * A new Project has no number until it exists. The label plan doesn't depend on it, nor does its hash, so the preview
 * plans with this one, and applying takes the real one.
 */
const NUMBER_TO_COME = 1

/** Plans the tracker, without its labels. `saved` is the project's own tracker, whose label lists stay. */
export async function planTracker(
    host: SetupHost,
    tools: Tools,
    sheet: TrackerSheet,
    applied: Applied | undefined,
    saved: TrackerConfig | undefined,
): Promise<Planned> {
    if (applied) return { kind: "ready", tracker: applied.tracker }
    switch (sheet.provider) {
        case "github": {
            const plan = (await runGitHubProjectSetup(
                { operation: "preview", specification: sheet.specification },
                providerOptions(host),
            )) as unknown as GitHubProjectPlan
            if (plan.state === "blocked") return { kind: "blocked", problems: plan.conflicts }
            const tracker = (plan.trackerConfig ??
                trackerConfigFor(sheet.specification, NUMBER_TO_COME)) as unknown as GitHubTracker
            return { kind: "ready", tracker: withSavedLabels(tracker, saved), plan: { provider: "github", plan } }
        }
        case "linear": {
            const input = {
                credentialEnv: tools.servers.linear!.credentialEnv,
                team: sheet.team,
                statuses: sheet.statuses,
            }
            const plan = await previewLinearStatusSetup(input, providerOptions(host))
            if (plan.state === "blocked") return { kind: "blocked", problems: plan.problems }
            const before = saved?.provider === "linear" && saved.team === sheet.team ? saved : undefined
            const tracker: LinearTracker = {
                provider: "linear",
                mcpServer: tools.servers.linear!.name,
                team: sheet.team,
                statuses: plan.statuses,
                ...(sheet.phase ? { phase: phaseGroups(sheet.scope, before?.phase) } : {}),
            }
            return { kind: "ready", tracker: withSavedLabels(tracker, saved), plan: { provider: "linear", plan } }
        }
    }
}

/** The labels a project already manages stay part of its tracker, when it's still the same place. */
function withSavedLabels(tracker: TrackerConfig, saved: TrackerConfig | undefined): TrackerConfig {
    const samePlace =
        saved?.provider === "github" && tracker.provider === "github"
            ? same(saved.repository.owner, tracker.repository.owner) &&
              same(saved.repository.repo, tracker.repository.repo)
            : saved?.provider === "linear" && tracker.provider === "linear" && saved.team === tracker.team
    return samePlace && saved?.labels ? ({ ...tracker, labels: saved.labels } as TrackerConfig) : tracker
}

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase()

const quoted = (names: readonly string[]) => names.map((name) => `“${name}”`).join(", ")

/** The tracker plan's changes in plain words, each of them. */
function trackerChanges(planned: TrackerPlan): { changes: string[]; notes: Note[] } {
    switch (planned.provider) {
        case "github":
            return githubChanges(planned.plan)
        case "linear": {
            const { creates, permissionWarning } = planned.plan
            return {
                changes: creates.map(({ scope, name, type, color, description }) => {
                    const where =
                        scope === "projects" ? "Project status, for the whole workspace" : "Issue status, for the team"
                    return `${where}: “${name}” (${type}, ${color}) “${description}”`
                }),
                notes: [
                    ...(creates.length > 0 ? [{ text: "Linear can archive a status later, but not delete it." }] : []),
                    ...(permissionWarning ? [{ text: permissionWarning, tone: "warning" as const }] : []),
                ],
            }
        }
    }
}

function githubChanges(plan: GitHubProjectPlan): { changes: string[]; notes: Note[] } {
    const notes: Note[] = []
    const { specification } = plan
    const fieldNames = (names: readonly { name: string }[]) => names.map(({ name }) => name).join(", ")
    const changes = plan.actions.map((action): string => {
        switch (action.kind) {
            case "create-project": {
                const { visibility, title, owner } = action.details
                if (visibility === "public")
                    notes.push({ text: "Everyone will be able to see the Project.", tone: "warning" })
                return `${visibility === "public" ? "Public" : "Private"} Project “${title}”, owned by ${owner.login}`
            }
            case "set-project-description": {
                const { current, desired } = action.details
                return current
                    ? `Its short description becomes “${desired}”, instead of “${current}”`
                    : `Its short description: “${desired}”`
            }
            case "set-project-visibility":
                if (action.details.visibility === "public")
                    notes.push({ text: "Everyone will be able to see the Project.", tone: "warning" })
                return `The Project becomes ${action.details.visibility}`
            case "associate-repository":
                return `Listed in the repository ${specification.repository.owner}/${specification.repository.repo}`
            case "remove-repository-association":
                return `No longer listed in the repository ${specification.repository.owner}/${specification.repository.repo}`
            case "configure-native-status":
                return `Statuses, in “${action.details.name}”: ${fieldNames(action.details.options ?? [])}`
            case "update-native-status":
                return `The statuses in “${action.details.existing.name}” become: ${fieldNames(action.details.desired.options ?? [])}`
            case "create-project-field":
                return `Field “${action.details.name}”: ${fieldNames(action.details.options ?? [])}`
            case "create-issue-field":
                notes.push({
                    text: `Every repository of ${specification.repository.owner} gets the field “${action.details.name}”.`,
                    tone: "warning",
                })
                return `Organization field “${action.details.name}” of ${specification.repository.owner}: ${fieldNames(action.details.options)}`
            case "configure-initial-view":
                return `View “${action.details.name}” (${action.details.layout})${showing(action.details.fields)}`
            case "create-board-view": {
                const { view, columns, priority, optionOrder } = action.details
                return `Board “${view.name}”: a column per ${columns}, sorted by ${priority} (${optionOrder.join(", ")}), no swimlanes${showing(view.fields)}`
            }
            case "delete-created-default-view":
                return "The empty view GitHub adds to a new Project is deleted, once the Board is checked"
            case "update-project-view": {
                const { current, desired } = action.details
                return `View “${current.name}” (${current.layout}) becomes “${desired.name}” (${desired.layout})${showing(desired.fields)}`
            }
        }
    })
    return { changes, notes }
}

const showing = (fields: readonly { name: string }[]) =>
    fields.length > 0 ? `, showing ${fields.map(({ name }) => name).join(", ")}` : ""

/** The label plan's changes: the new ones in one line per place, every other one by itself. */
function labelChanges(plan: LabelPlan): { changes: string[]; notes: Note[] } {
    const created = new Map<string, string[]>()
    const rest: string[] = []
    const place = ({ catalog, scope }: Extract<CatalogAction, { kind: "create" }>) =>
        catalog === "repository" ? "Labels" : `${catalog === "issue" ? "Issue" : "Project"} labels, for the ${scope}`
    for (const action of plan.actions)
        switch (action.kind) {
            case "create": {
                const group = action.groupType ? " (a label group)" : ""
                created.set(place(action), [...(created.get(place(action)) ?? []), `${action.definition.name}${group}`])
                break
            }
            case "update":
            case "restore":
            case "retire":
            case "delete":
                rest.push(action.description)
        }
    const inUse = plan.removals.filter((removal) => removal.usage > 0)
    return {
        changes: [
            ...[...created].map(([where, names]) => `${where}: ${names.join(", ")}`),
            ...rest,
            ...plan.removals.map((removal) => removal.description),
        ],
        notes:
            plan.removals.length === 0
                ? []
                : [
                      {
                          text:
                              inUse.length === 0
                                  ? `Removes labels nothing uses: ${quoted(plan.removals.map(({ name }) => name))}.`
                                  : `Removes labels, ${quoted(inUse.map(({ name }) => name))} from items that have ${inUse.length === 1 ? "it" : "them"}.`,
                          tone: "loss",
                      },
                  ],
    }
}

/** Every change of both plans, as the approval shows them. */
export function changesOf(planned: TrackerPlan | undefined, labels: LabelPlan | undefined) {
    const parts = [planned && trackerChanges(planned), labels && labelChanges(labels)].filter(
        (part) => part !== undefined,
    )
    return { changes: parts.flatMap((part) => part.changes), notes: parts.flatMap((part) => part.notes) }
}

/** Whether the plans only add something: nothing that's there changes or goes. */
function onlyCreates(planned: TrackerPlan | undefined, labels: LabelPlan | undefined): boolean {
    const adds = planned?.provider !== "github" || planned.plan.specification.project.mode === "new"
    return (
        adds &&
        (labels?.removals ?? []).length === 0 &&
        (labels?.actions ?? []).every((action) => action.kind === "create")
    )
}

/** Asks for the plans' changes. Approving covers exactly what's shown. */
export function approveChanges(
    host: SetupHost,
    provider: "github" | "linear",
    planned: TrackerPlan | undefined,
    labels: LabelPlan | undefined,
): Promise<ApprovalOutcome> {
    const { changes, notes } = changesOf(planned, labels)
    const name = provider === "github" ? "GitHub" : "Linear"
    const creates = onlyCreates(planned, labels)
    return host.approve({
        title: creates ? `Create this on ${name}?` : `Make these changes on ${name}?`,
        asker: { kind: "extension", reason: "It’s what you chose in the forms. Nothing else changes there." },
        subject: { kind: "text", text: changes.map((change) => `• ${change}`).join("\n") },
        notes,
        allow: creates ? "Create" : "Make changes",
    })
}

/** Applies the approved tracker plan. `saved` is the tracker the project had: a Project it didn't have needs the step on GitHub. */
export async function applyTracker(
    host: SetupHost,
    tools: Tools,
    sheet: TrackerSheet,
    planned: TrackerPlan,
    tracker: TrackerConfig,
    saved: TrackerConfig | undefined,
): Promise<Applied> {
    switch (planned.provider) {
        case "github": {
            const { specification } = sheet as GitHubSheet
            const { plan } = planned
            const had =
                saved?.provider === "github" &&
                specification.project.mode !== "new" &&
                saved.project.number === specification.project.number &&
                same(saved.project.owner, specification.projectOwner.login)
            if (plan.actions.length === 0)
                return {
                    tracker,
                    labels: false,
                    ...(had ? {} : { project: { url: plan.project!.url, manualSteps: plan.manualSteps } }),
                }
            const result = (await runGitHubProjectSetup(
                { operation: "apply", specification, approvedPlanHash: plan.planHash },
                providerOptions(host),
            )) as unknown as {
                trackerConfig: GitHubTracker
                project: { url: string }
                manualSteps: GitHubProjectPlan["manualSteps"]
            }
            return {
                tracker: withSavedLabels(result.trackerConfig, tracker),
                labels: false,
                ...(had ? {} : { project: { url: result.project.url, manualSteps: result.manualSteps } }),
            }
        }
        case "linear": {
            const { team, statuses } = sheet as LinearSheet
            if (planned.plan.creates.length > 0)
                await applyLinearStatusSetup(
                    {
                        credentialEnv: tools.servers.linear!.credentialEnv,
                        team,
                        statuses,
                        approvedPlanHash: planned.plan.planHash,
                    },
                    providerOptions(host),
                )
            return { tracker, labels: false }
        }
    }
}

export async function applyLabelPlan(
    host: SetupHost,
    credentialEnv: string,
    applied: Applied,
    labels: Labels,
    plan: LabelPlan,
): Promise<Applied> {
    const tracker = await applyLabels(host, credentialEnv, applied.tracker, labels, plan.planHash)
    return { ...applied, tracker, labels: true }
}

/** The settings only GitHub's page has. The Status default is the one Piton relies on. */
export async function askManualStep(
    host: SetupHost,
    applied: Applied,
    deletesMergedBranches: boolean,
): Promise<Progress["manual"]> {
    const { url, manualSteps } = applied.project!
    const step = (setting: string) => manualSteps.find((candidate) => candidate.setting === setting)
    const status = step("defaultStatus")!
    const repository = step("defaultRepository")
    const others = manualSteps.filter((candidate) => candidate !== status && candidate !== repository)
    const { status: field } = (applied.tracker as GitHubTracker).fields
    const answers = await ask(host, {
        title: "Set the default status on GitHub",
        notes: [
            {
                text: `GitHub only lets you do this one by hand: in the Project’s settings, open the field “${field.field}”, set its default value to “${status.desired}”, then save.`,
            },
            ...(repository
                ? [
                      {
                          text: `In the same settings, set the default repository to “${repository.desired}”, so new issues go there.`,
                      },
                  ]
                : []),
        ],
        details: [
            ...(others.length > 0
                ? [{ title: "Worth a look in the view", lines: others.map(({ instructions }) => instructions) }]
                : []),
            ...(deletesMergedBranches
                ? []
                : [
                      {
                          title: "Optional: delete merged branches",
                          lines: [
                              "In the repository’s Settings → General → Pull Requests, turn on “Automatically delete head branches”. It needs an admin.",
                          ],
                      },
                  ]),
        ],
        link: `${url}/settings`,
        send: "Done, it’s set",
        dismiss: "Skip",
    })
    if (host.signal?.aborted) return undefined
    return answers ? "confirmed" : "skipped"
}
