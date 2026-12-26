/**
 * The labels step: which groups to use, with the labels the tracker already has in place of new ones. A label that's
 * there is used under its own name, color, and description, so nothing about it changes. The rest of the tracker's
 * labels are kept, unless the user picks some to remove.
 */

import type { Field, Option, Setting } from "../../../../extensions/__lib/form.js"
import type { GitHubTracker, LinearTracker, TrackerConfig } from "../../integrations/config.js"
import {
    GATE_GROUP_KEY,
    type GitHubLabelGroup,
    KIND_GROUP_KEY,
    type LabelDefinition,
    type LinearLabelGroup,
    type LinearPhaseGroups,
} from "../../integrations/labels/labels.js"
import { GITHUB_PROJECT_DEFAULTS } from "../github-project.js"
import {
    type CatalogAction,
    type ConflictDecision,
    type Decision,
    type DecisionOption,
    type QuestionDecision,
    type TrackerLabel,
    unknownId,
} from "../label-catalog.js"
import { runLabelSetup } from "../label-setup.js"
import { type Answers, ask, listed, providerOptions, repeated, row, type SetupHost, warnings } from "./asking.js"
import type { Labels, LinearSheet } from "./progress.js"

type Group = GitHubLabelGroup | LinearLabelGroup
type Groups = Record<string, Group>

/** What label setup answers a preview with. */
export interface LabelPlan {
    state: "ready" | "decisions-needed"
    actions: CatalogAction[]
    removals: Extract<CatalogAction, { kind: "retire" | "delete" }>[]
    decisions: Decision[]
    planHash: string
}

interface KindLabel extends LabelDefinition {
    title: string
    /** What a label of another workflow calls the same work. */
    alike: string[]
}

const KIND_LABELS: Record<string, KindLabel> = {
    epic: {
        title: "Epic",
        name: "Kind: Epic",
        color: "#8250DF",
        description: "A multi-deliverable initiative.",
        alike: ["epic"],
    },
    feature: {
        title: "Feature",
        name: "Kind: Feature",
        color: "#0969DA",
        description: "New user-visible or system capability.",
        alike: ["feature", "enhancement"],
    },
    bugfix: {
        title: "Bugfix",
        name: "Kind: Bugfix",
        color: "#CF222E",
        description: "Correction of defective behavior.",
        alike: ["bug", "bugfix"],
    },
    refactor: {
        title: "Refactor",
        name: "Kind: Refactor",
        color: "#BC4C00",
        description: "Behavior-preserving structural improvement.",
        alike: ["refactor", "refactoring"],
    },
    chore: {
        title: "Chore",
        name: "Kind: Chore",
        color: "#57606A",
        description: "Maintenance or operational work.",
        alike: ["chore", "maintenance"],
    },
    research: {
        title: "Research",
        name: "Kind: Research",
        color: "#1A7F37",
        description: "Investigation producing evidence and conclusions.",
        alike: ["research"],
    },
    audit: {
        title: "Audit",
        name: "Kind: Audit",
        color: "#9A6700",
        description: "Evidence-based assessment and recommendations.",
        alike: ["audit"],
    },
}
const GATE_LABEL: LabelDefinition = {
    name: "Gate: Plan",
    color: "#D4A72C",
    description: "Its plan waits for approval before implementation.",
}
/** The colors new groups take, one each in turn. */
const GROUP_COLORS = ["#1D76DB", "#006B75", "#B60205", "#5319E7", "#0E8A16", "#C2410C"]

/** Where the tracker's labels go: a GitHub repository, or a Linear team or workspace. */
export type LabelPlace = { provider: "github" } | { provider: "linear"; scope: LinearSheet["scope"] }

const PHASE_COLOR = "#8250DF"

/** The Phase label groups a Linear project gets when it shows the phase. */
export function phaseGroups(scope: LinearSheet["scope"], current: LinearPhaseGroups | undefined): LinearPhaseGroups {
    if (current?.issues.scope === scope) return current
    const label = (name: string): LabelDefinition => ({ name, color: PHASE_COLOR, description: "" })
    const { planning, execution, selfReview } = GITHUB_PROJECT_DEFAULTS.phase.options
    const group = {
        scope,
        group: label("Phase"),
        values: {
            planning: label(planning.name),
            execution: label(execution.name),
            selfReview: label(selfReview.name),
        },
    }
    return { issues: group, projects: structuredClone(group) }
}

/** The labels an item can carry in place of a new one: in the same place, and not in a group of the tracker's own. */
function usable(catalog: readonly TrackerLabel[], place: LabelPlace): TrackerLabel[] {
    return catalog.filter((label) => {
        if (label.retired || label.isGroup || label.parentId !== null) return false
        return place.provider === "github" || (label.catalog === "issue" && label.scope === place.scope)
    })
}

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase()
const definitionOf = ({ name, color, description }: TrackerLabel): LabelDefinition => ({ name, color, description })

/** The kinds, in the order the form shows them: on Linear an Epic is a Project, so it has no label. */
const kindsFor = (place: LabelPlace) =>
    Object.keys(KIND_LABELS).filter((kind) => place.provider === "github" || kind !== "epic")

function kindGroup(place: LabelPlace, values: Record<string, LabelDefinition>): Group {
    const group = { cardinality: "exactlyOne" as const, values }
    switch (place.provider) {
        case "github":
            return { appliesTo: ["epic", "deliverable"], ...group }
        case "linear":
            return { appliesTo: ["deliverable"], ...group, scope: place.scope }
    }
}

function otherGroup(place: LabelPlace, group: Omit<GitHubLabelGroup, never>): Group {
    switch (place.provider) {
        case "github":
            return group
        case "linear":
            return { ...group, scope: place.scope }
    }
}

/** What the form opens with: the groups kept or saved, else kind and gate, matched to the labels that are there. */
export function openingLabels(catalog: readonly TrackerLabel[], place: LabelPlace, saved: Groups | undefined): Labels {
    if (saved) return { groups: saved, remove: [], answers: {} }
    const there = usable(catalog, place)
    const values = Object.fromEntries(
        kindsFor(place).map((kind) => {
            const { name, color, description, alike } = KIND_LABELS[kind]
            const match =
                there.find((label) => same(label.name, name)) ??
                there.find((label) => alike.some((other) => same(label.name, other)))
            return [kind, match ? definitionOf(match) : { name, color, description }]
        }),
    )
    return {
        groups: {
            [KIND_GROUP_KEY]: kindGroup(place, values),
            [GATE_GROUP_KEY]: gateGroup(place, there),
        },
        remove: [],
        answers: {},
    }
}

function gateGroup(place: LabelPlace, there: readonly TrackerLabel[]): Group {
    const match = there.find((label) => same(label.name, GATE_LABEL.name))
    return otherGroup(place, {
        appliesTo: ["deliverable"],
        cardinality: "zeroOrMore",
        values: { plan: match ? definitionOf(match) : { ...GATE_LABEL } },
    })
}

/** Asks which labels to use. Nothing when the user left. */
export async function askLabels(
    host: SetupHost,
    place: LabelPlace,
    catalog: readonly TrackerLabel[],
    kept: Labels,
    configured: { keep: readonly string[] },
    firstProblems: string[],
): Promise<Labels | undefined> {
    const there = usable(catalog, place)
    // Every group the form ever showed: one turned off can be turned on again.
    let offered: Groups = { ...openingLabels(catalog, place, undefined).groups, ...kept.groups }
    let labels = kept
    let problems = firstProblems
    while (true) {
        const mentioned = new Set(
            Object.values(offered).flatMap((group) =>
                Object.values(group.values).map(({ name }) => name.toLowerCase()),
            ),
        )
        const others = catalog.filter(
            (label) =>
                !label.retired &&
                !label.isGroup &&
                !mentioned.has(label.name.toLowerCase()) &&
                !configured.keep.some((name) => same(name, label.name)),
        )
        const answers = await ask(host, {
            title: "Which labels should Piton use?",
            notes: [{ text: "Labels you already have are matched. The rest will be created." }, ...warnings(problems)],
            fields: labelFields(place, there, offered, labels, others),
        })
        if (!answers) return undefined
        const read = readLabels(answers, place, there, offered, others)
        problems = read.problems
        labels = { ...read.labels, answers: kept.answers }
        offered = { ...offered, ...read.labels.groups }
        // A group just added shows with the others, so it can be checked and another added.
        if (problems.length === 0 && !read.added) return labels
    }
}

function labelFields(
    place: LabelPlace,
    there: readonly TrackerLabel[],
    offered: Groups,
    labels: Labels,
    others: readonly TrackerLabel[],
): Field[] {
    const native = Object.values(labels.groups).some(
        (group) => "nativeGroup" in group && group.nativeGroup !== undefined,
    )
    const groupOptions = Object.entries(offered).map(([key, group]): Option => groupOption(key, group, there))
    const removable: Option[] = others.map((label) => ({
        id: unknownId(label),
        label: label.catalog === "project" ? `${label.name} (Projects)` : label.name,
        description: usage(label),
    }))
    const more: Setting[] = [
        row(
            "add",
            "Another label group",
            [
                { id: "none", label: "None" },
                { id: "add", label: "Add…", reveals: { fields: newGroupFields() } },
            ],
            "none",
        ),
        ...(place.provider === "linear"
            ? [
                  row(
                      "native",
                      "Put each group’s labels in a Linear label group",
                      [
                          { id: "yes", label: "Yes" },
                          { id: "no", label: "No" },
                      ],
                      native ? "yes" : "no",
                  ),
              ]
            : []),
        ...(removable.length > 0
            ? [
                  row(
                      "others",
                      `Your other labels (${removable.length})`,
                      [
                          { id: "keep", label: "Keep them" },
                          {
                              id: "remove",
                              label: "Remove some…",
                              description: "An unused one is deleted; one that’s in use is archived",
                              reveals: {
                                  fields: [
                                      {
                                          id: "remove",
                                          label: "Remove",
                                          kind: "choices" as const,
                                          options: distinctLabels(removable),
                                          chosen: labels.remove.filter((id) =>
                                              removable.some((option) => option.id === id),
                                          ),
                                      },
                                  ],
                              },
                          },
                      ],
                      labels.remove.length > 0 ? "remove" : "keep",
                  ),
              ]
            : []),
    ]
    return [
        {
            id: "groups",
            kind: "choices",
            options: groupOptions,
            chosen: Object.keys(offered).filter((key) => key in labels.groups),
        },
        { id: "more", kind: "settings", settings: more },
    ]
}

/** Two labels of one name (Linear has them per scope) are told apart by their number. */
function distinctLabels(options: Option[]): Option[] {
    const twice = new Set(repeated(options.map((option) => option.label)))
    return options.map((option, at) =>
        twice.has(option.label) ? { ...option, label: `${option.label} (${at + 1})` } : option,
    )
}

const usage = (label: TrackerLabel) =>
    label.usage === 0
        ? "Not used"
        : `On ${label.usage}${label.usageTruncated ? " or more" : ""} item${label.usage === 1 && !label.usageTruncated ? "" : "s"}`

function groupOption(key: string, group: Group, there: readonly TrackerLabel[]): Option {
    const values = Object.entries(group.values)
    const isNew = ({ name }: LabelDefinition) => !there.some((label) => same(label.name, name))
    switch (key) {
        case KIND_GROUP_KEY:
            return {
                id: key,
                label: "Kind of work",
                description: "Every issue gets one",
                reveals: {
                    fields: [
                        {
                            id: "kinds",
                            kind: "settings",
                            settings: values.map(([value, definition]) => kindRow(value, definition, there)),
                        },
                    ],
                },
            }
        case GATE_GROUP_KEY: {
            const [, plan] = values[0]
            return {
                id: key,
                label: "Wait for my approval of a plan",
                description: `${isNew(plan) ? "Creates" : "Uses"} “${plan.name}”, for issues you mark`,
            }
        }
        default:
            return { id: key, label: titleOf(key), description: values.map(([, { name }]) => name).join(", ") }
    }
}

const titleOf = (key: string) => key.charAt(0).toUpperCase() + key.slice(1).replaceAll("-", " ")

function kindRow(kind: string, definition: LabelDefinition, there: readonly TrackerLabel[]): Setting {
    const known = KIND_LABELS[kind]
    const exists = there.some((label) => same(label.name, definition.name))
    const fresh = exists ? known.name : definition.name
    const names = [...new Set(there.map((label) => label.name))]
    const options: Option[] = [
        ...names.map((name) => ({ id: `existing:${name}`, label: name })),
        ...(names.some((name) => same(name, fresh)) ? [] : [{ id: "new", label: `New: ${fresh}` }]),
    ]
    const chosen = exists ? `existing:${names.find((name) => same(name, definition.name))}` : "new"
    return row(kind, known.title, options, chosen, { own: true })
}

function newGroupFields(): Field[] {
    return [
        { id: "group-name", label: "The group’s name", kind: "text", placeholder: "Area", required: true },
        { id: "group-labels", label: "Its labels", kind: "text", placeholder: "API, Web, Docs", required: true },
        {
            id: "group",
            kind: "settings",
            settings: [
                row(
                    "count",
                    "Per issue",
                    [
                        { id: "zeroOrMore", label: "Any number" },
                        { id: "oneOrMore", label: "One or more" },
                        { id: "exactlyOne", label: "Exactly one" },
                        { id: "zeroOrOne", label: "One at most" },
                    ],
                    "zeroOrMore",
                ),
                row(
                    "items",
                    "On",
                    [
                        { id: "both", label: "Epics and Tasks" },
                        { id: "deliverable", label: "Tasks" },
                        { id: "epic", label: "Epics" },
                    ],
                    "both",
                ),
            ],
        },
    ]
}

/** A key the configuration takes: lowercase letters, digits, and dashes, starting with a letter. */
const keyOf = (name: string) =>
    name
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^[^a-z]+|-+$/g, "")

function readLabels(
    answers: Answers,
    place: LabelPlace,
    there: readonly TrackerLabel[],
    offered: Groups,
    others: readonly TrackerLabel[],
): { labels: Omit<Labels, "answers">; problems: string[]; added: boolean } {
    const problems: string[] = []
    const groups: Groups = Object.fromEntries(
        Object.entries(structuredClone(offered)).filter(([key]) => answers.several("groups")!.includes(key)),
    )
    const kind = groups[KIND_GROUP_KEY]
    if (kind)
        for (const [value, definition] of Object.entries(kind.values)) {
            const known = KIND_LABELS[value]
            const own = answers.own("kinds", value)
            const option = answers.option("kinds", value)
            const wanted = own ?? (option?.startsWith("existing:") ? option.slice("existing:".length) : undefined)
            const match = wanted === undefined ? undefined : there.find((label) => same(label.name, wanted))
            if (match) kind.values[value] = same(match.name, definition.name) ? definition : definitionOf(match)
            else {
                const before = there.some((label) => same(label.name, definition.name)) ? known.name : definition.name
                kind.values[value] = { name: own ?? before, color: known.color, description: known.description }
            }
        }
    const added = answers.option("more", "add") === "add"
    if (added) {
        const title = answers.text("group-name")!
        const key = keyOf(title)
        const names = listed(answers.text("group-labels"))
        const values: Record<string, LabelDefinition> = {}
        const color = GROUP_COLORS[Object.keys(offered).length % GROUP_COLORS.length]
        for (const name of names) {
            const match =
                there.find((label) => same(label.name, `${title}: ${name}`)) ??
                there.find((label) => same(label.name, name))
            const value = keyOf(name)
            if (!value || value in values) problems.push(`“${name}” needs a name of its own that starts with a letter.`)
            else values[value] = match ? definitionOf(match) : { name: `${title}: ${name}`, color, description: "" }
        }
        if (!key || key in offered || key === "phase")
            problems.push(`A label group can’t be called “${title}”: it’s taken, or doesn’t start with a letter.`)
        const items = answers.option("group", "items")
        if (problems.length === 0)
            groups[key] = otherGroup(place, {
                appliesTo: items === "both" ? ["epic", "deliverable"] : [items as "epic" | "deliverable"],
                cardinality: answers.option("group", "count") as Group["cardinality"],
                values,
            })
    }
    const native = answers.option("more", "native")
    if (native)
        for (const [key, group] of Object.entries(groups)) {
            const linear = group as LinearLabelGroup
            if (native === "no") delete linear.nativeGroup
            else
                linear.nativeGroup ??= {
                    name: titleOf(key),
                    color: Object.values(group.values)[0].color,
                    description: "",
                }
        }
    const twice = repeated(
        Object.values(groups).flatMap((group) => Object.values(group.values).map(({ name }) => name)),
    )
    if (twice.length > 0) problems.push(`“${twice[0]}” is used twice. Each kind and value needs its own label.`)
    const remove = answers.option("more", "others") === "remove" ? (answers.several("remove") ?? []) : []
    return {
        labels: { groups, remove: remove.filter((id) => others.some((label) => unknownId(label) === id)) },
        problems,
        added,
    }
}

/** `tracker` with the labels asked for, and the lists its configuration already has. */
export function withLabels(tracker: TrackerConfig, labels: Labels): TrackerConfig {
    return { ...tracker, labels: { ...tracker.labels, groups: labels.groups } } as TrackerConfig
}

/** Plans the labels; every label setup doesn't know is kept or removed as the form said. */
async function preview(host: SetupHost, credentialEnv: string, tracker: TrackerConfig, labels: Labels) {
    const input = { credentialEnv, tracker: withLabels(tracker, labels) as GitHubTracker & LinearTracker }
    let answers = labels.answers
    while (true) {
        const plan = (await runLabelSetup(
            { operation: "preview", ...input, answers },
            providerOptions(host),
        )) as unknown as LabelPlan
        const settled = Object.fromEntries(plan.decisions.flatMap((decision) => settledAnswer(decision, labels.remove)))
        if (Object.keys(settled).length === 0) return { plan, answers }
        answers = { ...answers, ...settled }
    }
}

/** The answer a decision has without asking: what the form said about other labels, and nothing changed otherwise. */
function settledAnswer(decision: Decision, remove: readonly string[]): [string, DecisionOption][] {
    switch (decision.kind) {
        case "unknownLabel":
            return [[decision.id, remove.includes(decision.id) ? "remove" : "keep"]]
        case "unknownRetiredLabel":
            return [[decision.id, "leaveRetired"]]
        case "managedRetired":
        case "managedMissing":
        case "groupTypeNarrowing":
        case "misplacedLabel":
        case "singleSelectMerge":
        case "conflict":
            return []
    }
}

const OPTION_LABELS: Record<DecisionOption, string> = {
    remove: "Remove it",
    keep: "Keep it",
    leaveRetired: "Leave it archived",
    restoreKeep: "Restore and keep it",
    delete: "Delete it",
    restore: "Restore it",
    recreate: "Create it again",
    proceed: "Go on",
    adopt: "Move it into place",
    replace: "Replace it with a new one",
}

export type Settled =
    | { kind: "ready"; plan: LabelPlan; labels: Labels }
    /** Nothing the user can answer settles these: the label form has to change. */
    | { kind: "conflicts"; problems: string[] }
    | { kind: "left" }

/** The labels' plan, once the user answered what only they can decide. */
export async function settleLabels(
    host: SetupHost,
    credentialEnv: string,
    tracker: TrackerConfig,
    labels: Labels,
): Promise<Settled> {
    let current = labels
    while (true) {
        let answers
        let plan
        try {
            ;({ plan, answers } = await preview(host, credentialEnv, tracker, current))
        } catch (error) {
            // An answer to a decision that isn't asked anymore: ask again from the start.
            if (Object.keys(current.answers).length === 0) throw error
            current = { ...current, answers: {} }
            continue
        }
        current = { ...current, answers }
        if (plan.decisions.length === 0) return { kind: "ready", plan, labels: current }
        const conflicts = plan.decisions.filter(
            (decision): decision is ConflictDecision => decision.kind === "conflict",
        )
        if (conflicts.length > 0)
            return {
                kind: "conflicts",
                problems: conflicts.map(({ message, resolution }) => `${message}. ${resolution}`),
            }
        const questions = plan.decisions as QuestionDecision[]
        const reply = await ask(host, {
            title:
                questions.length === 1
                    ? "One label needs your decision"
                    : `${questions.length} labels need your decision`,
            fields: questions.map((question, at) => ({
                id: `decision-${at}`,
                label: question.message,
                kind: "choice",
                options: question.options.map((option) => ({ id: option, label: OPTION_LABELS[option] })),
            })),
        })
        if (!reply) return { kind: "left" }
        const given = Object.fromEntries(
            questions.map((question, at) => [question.id, reply.choice(`decision-${at}`)!]),
        )
        current = { ...current, answers: { ...current.answers, ...given } }
    }
}

/** The tracker's labels as they are now. */
export async function readCatalog(
    host: SetupHost,
    credentialEnv: string,
    tracker: TrackerConfig,
): Promise<TrackerLabel[]> {
    const target =
        tracker.provider === "github"
            ? { provider: "github" as const, credentialEnv, repository: tracker.repository }
            : { provider: "linear" as const, credentialEnv, team: tracker.team }
    const { catalog } = await runLabelSetup({ operation: "inspect", target }, providerOptions(host))
    return catalog as TrackerLabel[]
}

/** Applies exactly the plan the user approved, and returns the tracker with its labels. */
export async function applyLabels(
    host: SetupHost,
    credentialEnv: string,
    tracker: TrackerConfig,
    labels: Labels,
    approvedPlanHash: string,
): Promise<TrackerConfig> {
    const input = { credentialEnv, tracker: withLabels(tracker, labels) as GitHubTracker & LinearTracker }
    const applied = await runLabelSetup(
        { operation: "apply", ...input, answers: labels.answers, approvedPlanHash },
        providerOptions(host),
    )
    return applied.configuration as TrackerConfig
}
