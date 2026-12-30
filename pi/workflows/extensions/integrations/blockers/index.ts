import { type Static, Type } from "typebox"

import { compile } from "../../../../extensions/__lib/schema.js"
import * as project from "../../../../extensions/__lib/project.js"
import type { BlockerView, TrackerItem, TrackerItemId } from "../../../../extensions/__lib/agent.js"
import { LINEAR_IDENTIFIER_PATTERN, type LifecycleState, PROJECT_LOCAL_ROOT } from "../../__lib/domain.js"
import { resolveEntityDirectory } from "../../__lib/entity.js"
import { entityRelations, parseItemId } from "../../__lib/entity-record.js"
import { loadIntegrationRoles, requireTracker, type TrackerConfig } from "../config.js"
import { type KeptStateReport, report } from "../kept-state.js"
import type { EntityTracker } from "../records.js"
import { githubBlockers } from "./github.js"
import { itemBlocker, keepRead, keptBlockers, startedAt } from "./kept.js"
import { linearBlockers } from "./linear.js"

const OneLineSchema = Type.String({ minLength: 1, pattern: "^[^\\r\\n]+$" })

// A work item by its tracker reference, never a local directory: queued work has none.
export const WorkItemSchema = Type.Union([
    Type.Object(
        {
            issue: Type.String({
                minLength: 1,
                pattern: "^[^\\r\\n]+$",
                description: "A GitHub issue as `#12`, or a Linear issue identifier such as `ENG-12`",
            }),
        },
        { additionalProperties: false },
    ),
    Type.Object(
        { project: Type.Union([OneLineSchema], { description: "A Linear Epic: its Project UUID. Linear only." }) },
        { additionalProperties: false },
    ),
])
export type WorkItemInput = Static<typeof WorkItemSchema>

// Either side of a relation, which may also be a local Task: only its directory names it.
export const BlockableSchema = Type.Union([
    WorkItemSchema,
    Type.Object(
        { task: Type.String({ minLength: 1, description: "A local Task's directory; it has no tracker item" }) },
        { additionalProperties: false },
    ),
])
export type BlockableInput = Static<typeof BlockableSchema>

export const ReadBlockersSchema = Type.Object(
    { item: Type.Union([BlockableSchema], { description: "The work item whose blockers to read" }) },
    { additionalProperties: false },
)
export const ReadBlockersValidator = compile(ReadBlockersSchema)
export const ReadBlockedItemsSchema = Type.Object(
    { item: Type.Union([WorkItemSchema], { description: "The work item whose blocked items to read" }) },
    { additionalProperties: false },
)
export const ReadBlockedItemsValidator = compile(ReadBlockedItemsSchema)
export const BlockerRelationSchema = Type.Object(
    {
        item: Type.Union([BlockableSchema], { description: "The blocked work item" }),
        blocker: Type.Union([BlockableSchema], { description: "The work item that blocks it" }),
    },
    { additionalProperties: false },
)
export const BlockerRelationValidator = compile(BlockerRelationSchema)
export type BlockerRelationInput = Static<typeof BlockerRelationSchema>

/** A work item on the configured tracker. */
export type WorkItem =
    | { provider: "github"; issueNumber: number }
    | { provider: "linear"; kind: "issue"; identifier: string }
    | { provider: "linear"; kind: "project"; projectId: string }

/**
 * Where a related item stands, read fresh. `board`: its tracker Status maps to a configured lifecycle value.
 * `native`: it's off the board (not in the GitHub Project, or a Status the configuration doesn't name), so the
 * provider's own state decides.
 */
export type ItemProgress =
    | { kind: "board"; lifecycle: LifecycleState }
    | { kind: "native"; status: string | null; resolution: "open" | "completed" | "canceled" }

/** A related item: its address (null when it's outside the configured repository), and what it shows. */
export interface RelatedItem {
    id: TrackerItemId
    item: WorkItemInput | null
    reference: string
    title: string
    url: string
    progress: ItemProgress
}

/** The one definition of an open blocker: anything not Done or Canceled. */
export function blockerState(progress: ItemProgress): "open" | "closed" {
    switch (progress.kind) {
        case "board":
            switch (progress.lifecycle) {
                case "done":
                case "canceled":
                    return "closed"
                case "backlog":
                case "todo":
                case "inProgress":
                case "inReview":
                    return "open"
            }
            break
        case "native":
            switch (progress.resolution) {
                case "completed":
                case "canceled":
                    return "closed"
                case "open":
                    return "open"
            }
    }
    throw new Error("unreachable: every progress has a state")
}

export type BlockerRefusal = "self" | "projectOnGitHub" | "mixedLinear" | "conflict" | "notLocal" | "notStarted"

/** A relation the tracker can't hold, or one that would replace another relation. */
export class BlockerRelationError extends Error {
    constructor(
        readonly reason: BlockerRefusal,
        message: string,
    ) {
        super(message)
        this.name = "BlockerRelationError"
    }
}

/** What a provider adapter does. Each write reads first, so a rerun after an uncertain outcome finishes. */
export interface BlockerProvider {
    /** The item itself. */
    read(item: WorkItem): Promise<RelatedItem>
    /** The items that block `item`. */
    blockers(item: WorkItem): Promise<RelatedItem[]>
    /** The items `item` blocks. */
    blocked(item: WorkItem): Promise<RelatedItem[]>
    add(item: WorkItem, blocker: WorkItem): Promise<"added" | "exists">
    remove(item: WorkItem, blocker: WorkItem): Promise<"removed" | "absent">
}

export interface BlockerOptions {
    projectTrusted: boolean
    fetch?: typeof fetch
    env?: NodeJS.ProcessEnv
}

/** A local Task that blocks. */
export interface LocalBlocker {
    item: { task: string }
    title: string
}
type Blocker = RelatedItem | LocalBlocker

/** `waived`: the open blockers the user said to go on despite, which nobody asks about again. */
export type BlockersRead = KeptStateReport &
    (
        | { state: "clear"; closed: RelatedItem[] }
        | { state: "waived"; waived: Blocker[]; closed: RelatedItem[] }
        | { state: "blocked"; open: Blocker[]; waived?: Blocker[]; closed: RelatedItem[] }
    )

export interface BlockedItemsRead {
    // Open items this one blocks whose blockers are all closed now.
    unblocked: RelatedItem[]
    // Open items this one blocks that still wait on something.
    stillBlocked: Array<{ item: RelatedItem; open: RelatedItem[] }>
}

export async function readBlockers(cwd: string, item: BlockableInput, options: BlockerOptions): Promise<BlockersRead> {
    if ("task" in item) {
        const root = project.resolveRootDir(cwd)
        const directory = await localTask(root, cwd, item.task)
        return blockersRead([], await keptBlockers(directory))
    }
    const { root, tracker, provider } = connect(cwd, "read_blockers", options)
    const address = workItem(tracker, item)
    const blockers = await provider.blockers(address)
    const { kept, ...told } = await keepRead(root, address, blockers)
    return { ...told, ...blockersRead(blockers, kept) }
}

/**
 * The tracker's blockers with what the daemon keeps of a started entity's: its waivers, the local Tasks that block it, and
 * which are finished by their own stage before the tracker shows it. Without that, the tracker's read decides.
 */
function blockersRead(read: RelatedItem[], kept: BlockerView[] | undefined): BlockersRead {
    const held: Record<BlockerView["hold"], Blocker[]> = { waits: [], waived: [] }
    const closed: RelatedItem[] = []
    for (const blocker of read) {
        const view = kept?.find((view) => view.kind === "tracker_item" && view.item.id === blocker.id)
        if (view) held[view.hold].push(blocker)
        else if (kept || blockerState(blocker.progress) === "closed") closed.push(blocker)
        else held.waits.push(blocker)
    }
    for (const view of kept ?? []) {
        switch (view.kind) {
            case "task":
                held[view.hold].push({
                    item: { task: `${PROJECT_LOCAL_ROOT}/${view.directory}` },
                    title: view.title,
                })
                break
            case "tracker_item":
                // A local Task's: it has no relations on the tracker to read.
                if (!read.some((blocker) => blocker.id === view.item.id)) held[view.hold].push(keptItem(view.item))
                break
        }
    }
    const { waits: open, waived } = held
    if (open.length) return { state: "blocked", open, ...(waived.length ? { waived } : {}), closed }
    return waived.length ? { state: "waived", waived, closed } : { state: "clear", closed }
}

function keptAddress({ id, reference }: TrackerItem): WorkItemInput | null {
    const item = parseItemId(id)
    if (item.provider === "linear" && item.resource === "project") return { project: item.id }
    return reference ? { issue: reference } : null
}

/** A tracker item that blocks a local Task, as the daemon keeps it: open by its last check. */
const keptItem = (item: TrackerItem): RelatedItem => ({
    id: item.id,
    item: keptAddress(item),
    reference: item.reference ?? item.title,
    title: item.title,
    url: item.url ?? "",
    progress: { kind: "native", status: null, resolution: "open" },
})

/** The directory of local Task `raw`; an entity with a tracker item is named by that. */
async function localTask(root: string, cwd: string, raw: string): Promise<string> {
    const directory = resolveEntityDirectory(root, cwd, raw)
    const { owner } = await entityRelations(directory).byDirectory(directory)
    if (owner.kind === "tracked")
        throw new BlockerRelationError(
            "notLocal",
            `${raw} is on the tracker; name it by its item, ${owner.item.reference ?? owner.item.title}`,
        )
    return directory
}

export async function readBlockedItems(
    cwd: string,
    item: WorkItemInput,
    options: BlockerOptions,
): Promise<BlockedItemsRead> {
    const { tracker, provider } = connect(cwd, "read_blocked_items", options)
    const result: BlockedItemsRead = { unblocked: [], stillBlocked: [] }
    for (const blocked of await provider.blocked(workItem(tracker, item))) {
        // A finished item waits on nothing, and an item outside the repository isn't this workflow's.
        if (blockerState(blocked.progress) === "closed" || !blocked.item) continue
        const read = splitBlockers(await provider.blockers(workItem(tracker, blocked.item)))
        switch (read.state) {
            case "clear":
                result.unblocked.push(blocked)
                break
            case "blocked":
                result.stillBlocked.push({ item: blocked, open: read.open })
                break
        }
    }
    return result
}

export async function addBlocker(
    cwd: string,
    { item, blocker }: BlockerRelationInput,
    options: BlockerOptions,
): Promise<KeptStateReport & { state: "added" | "exists" }> {
    if ("task" in item || "task" in blocker) {
        const local = await localRelation(cwd, "add_blocker", { item, blocker }, options)
        const before = await keptBlockers(local.blocked)
        const after = await keptBlockers(local.blocked, {
            kind: "add",
            blocker:
                local.blocker.kind === "task"
                    ? { kind: "directory", directory: local.blocker.directory }
                    : { kind: "tracker_item", read: itemBlocker(local.blocker.read) },
        })
        return { state: after.length > before.length ? "added" : "exists" }
    }
    const { root, tracker, provider } = connect(cwd, "add_blocker", options)
    const [blocked, by] = pair(tracker, item, blocker)
    const state = await provider.add(blocked, by)
    return { state, ...(await refreshKept(root, provider, blocked)) }
}

/** Reads `item`'s relations again after a write, for the daemon. A failure never fails the write. */
export async function refreshKept(root: string, provider: BlockerProvider, item: WorkItem): Promise<KeptStateReport> {
    return report(async () => {
        if (!(await startedAt(root, item))) return
        const { keptState } = await keepRead(root, item, await provider.blockers(item))
        if (keptState) throw new Error(keptState.reason)
    })
}

/** A relation the tracker can't hold, since one side is a local Task: the blocked work's directory, and the blocker. */
async function localRelation(
    cwd: string,
    operation: string,
    { item, blocker }: BlockerRelationInput,
    options: BlockerOptions,
): Promise<{ blocked: string; blocker: { kind: "task"; directory: string } | { kind: "item"; read: RelatedItem } }> {
    const root = project.resolveRootDir(cwd)
    const startedWork = async (item: WorkItemInput) => {
        const directory = await startedAt(root, workItem(requireTracker(loadIntegrationRoles(root), operation), item))
        if (directory) return directory
        throw new BlockerRelationError(
            "notStarted",
            "the tracker can't hold a relation with a local Task, and Piton keeps one only for work that has started here",
        )
    }
    const blocked = "task" in item ? await localTask(root, cwd, item.task) : await startedWork(item)
    if ("task" in blocker)
        return { blocked, blocker: { kind: "task", directory: await localTask(root, cwd, blocker.task) } }
    const { tracker, provider } = connect(cwd, operation, options)
    return { blocked, blocker: { kind: "item", read: await provider.read(workItem(tracker, blocker)) } }
}

export async function removeBlocker(
    cwd: string,
    { item, blocker }: BlockerRelationInput,
    options: BlockerOptions,
): Promise<KeptStateReport & { state: "removed" | "absent" }> {
    if ("task" in item || "task" in blocker) {
        const local = await localRelation(cwd, "remove_blocker", { item, blocker }, options)
        const before = await keptBlockers(local.blocked)
        const after = await keptBlockers(local.blocked, {
            kind: "remove",
            blocker:
                local.blocker.kind === "task"
                    ? { kind: "directory", directory: local.blocker.directory }
                    : { kind: "tracker_item", item: local.blocker.read.id },
        })
        return { state: after.length < before.length ? "removed" : "absent" }
    }
    const { root, tracker, provider } = connect(cwd, "remove_blocker", options)
    const [blocked, by] = pair(tracker, item, blocker)
    const state = await provider.remove(blocked, by)
    return { state, ...(await refreshKept(root, provider, blocked)) }
}

function splitBlockers(
    blockers: RelatedItem[],
): { state: "clear"; closed: RelatedItem[] } | { state: "blocked"; open: RelatedItem[]; closed: RelatedItem[] } {
    const open = blockers.filter((blocker) => blockerState(blocker.progress) === "open")
    const closed = blockers.filter((blocker) => blockerState(blocker.progress) === "closed")
    return open.length ? { state: "blocked", open, closed } : { state: "clear", closed }
}

function connect(cwd: string, operation: string, options: BlockerOptions) {
    const root = project.resolveRootDir(cwd)
    const tracker = requireTracker(loadIntegrationRoles(root), operation)
    return { root, tracker, provider: blockerProvider(root, tracker, options) }
}

/** The relation adapter for the configured tracker. */
export function blockerProvider(root: string, tracker: TrackerConfig, options: BlockerOptions): BlockerProvider {
    switch (tracker.provider) {
        case "github":
            return githubBlockers(root, tracker, options)
        case "linear":
            return linearBlockers(root, tracker, options)
    }
}

function pair(tracker: TrackerConfig, blocked: WorkItemInput, by: WorkItemInput): [WorkItem, WorkItem] {
    const item = workItem(tracker, blocked)
    const blocker = workItem(tracker, by)
    if (sameItem(item, blocker)) throw new BlockerRelationError("self", "an item can't block itself")
    if (item.provider === "linear" && blocker.provider === "linear" && item.kind !== blocker.kind)
        throw new BlockerRelationError(
            "mixedLinear",
            "Linear relates issues to issues and Projects to Projects; a Task issue and an Epic Project can't block each other",
        )
    return [item, blocker]
}

function sameItem(left: WorkItem, right: WorkItem): boolean {
    switch (left.provider) {
        case "github":
            return right.provider === "github" && left.issueNumber === right.issueNumber
        case "linear":
            if (right.provider !== "linear") return false
            switch (left.kind) {
                case "issue":
                    return right.kind === "issue" && left.identifier === right.identifier
                case "project":
                    return right.kind === "project" && left.projectId === right.projectId
            }
    }
}

/** Validates an item against the configured tracker at the boundary. */
export function workItem(tracker: TrackerConfig, input: WorkItemInput): WorkItem {
    if ("project" in input) {
        switch (tracker.provider) {
            case "github":
                throw new BlockerRelationError(
                    "projectOnGitHub",
                    "a GitHub Epic is an issue; address it as `#N`, not as a project",
                )
            case "linear":
                return { provider: "linear", kind: "project", projectId: input.project }
        }
    }
    switch (tracker.provider) {
        case "github": {
            const number = /^#([1-9][0-9]*)$/.exec(input.issue)?.[1]
            if (!number) throw new Error(`a GitHub issue is \`#N\` in the configured repository, not ${input.issue}`)
            return { provider: "github", issueNumber: Number(number) }
        }
        case "linear":
            if (!new RegExp(LINEAR_IDENTIFIER_PATTERN).test(input.issue))
                throw new Error(`a Linear issue is its identifier, such as ENG-12, not ${input.issue}`)
            return { provider: "linear", kind: "issue", identifier: input.issue }
    }
}

/**
 * The blocker step a lifecycle point needs, returned by the tool the agent already calls there, so the check doesn't
 * depend on prose the agent may skim. A local Task's blockers are Piton's; the report of what it unblocks needs the tracker,
 * and Piton tells those agents itself.
 */
export type BlockerStep =
    | { state: "check"; tool: "read_blockers"; item: BlockableInput; then: string }
    | { state: "report"; tool: "read_blocked_items"; item: WorkItemInput; then: string }
    | { state: "none"; reason: string }

/** An initialized entity's own work item, from its tracker record; none for a local Task. */
export function entityWorkItem(tracker: EntityTracker): WorkItemInput | undefined {
    switch (tracker.provider) {
        case "local":
            return undefined
        case "github":
            return { issue: `#${tracker.external.issueNumber}` }
        case "linear":
            switch (tracker.resource) {
                case "issue":
                    return { issue: tracker.external.identifier }
                case "project":
                    return { project: tracker.external.projectId }
            }
    }
}

/** The `read_blockers` call for a started entity's own item, as a step tool's `next` runs it. */
export function blockerCheckCall(tracker: EntityTracker): {
    tool: "read_blockers"
    arguments: { item: WorkItemInput }
} {
    const item = entityWorkItem(tracker)
    if (!item) throw new Error("unreachable: a started entity on the tracker has a tracker item")
    return { tool: "read_blockers", arguments: { item } }
}

export function blockerStep(
    point: "start" | "finish",
    tracker: EntityTracker | "trackerOff",
    directory: string,
): BlockerStep {
    if (tracker === "trackerOff") return { state: "none", reason: "The tracker is off: there are no relations." }
    const item = entityWorkItem(tracker)
    switch (point) {
        case "start":
            return {
                state: "check",
                tool: "read_blockers",
                item: item ?? { task: directory },
                then: "Before planning or implementing: on `blocked`, name each open blocker and ask whether to continue anyway; when the user says so, call waive_blockers.",
            }
        case "finish":
            if (!item) return { state: "none", reason: "This Task is local: it has no tracker relations." }
            return {
                state: "report",
                tool: "read_blocked_items",
                item,
                then: "Once the item is Done, list its `unblocked` items in your report. A failed read is reported in one line and undoes nothing.",
            }
    }
}

/** A configured lifecycle value with this Status name, or none. */
export function configuredLifecycle(
    values: Record<LifecycleState, string>,
    status: string,
): LifecycleState | undefined {
    return (Object.entries(values) as Array<[LifecycleState, string]>).find(([, name]) => name === status)?.[0]
}
