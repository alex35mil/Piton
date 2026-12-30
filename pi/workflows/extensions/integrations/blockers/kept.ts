import * as path from "node:path"

import { type Static, Type } from "typebox"

import type {
    BlockerChange,
    BlockerView,
    ItemBlocker,
    Lifecycle,
    TrackerItemId,
} from "../../../../extensions/__lib/agent.js"
import * as project from "../../../../extensions/__lib/project.js"
import { compile } from "../../../../extensions/__lib/schema.js"
import { type LifecycleState, PROJECT_LOCAL_ROOT } from "../../__lib/domain.js"
import { resolveEntityDirectory } from "../../__lib/entity.js"
import { entityRelations, parseItemId, trackerItemFacts } from "../../__lib/entity-record.js"
import { type KeptStateReport, report } from "../kept-state.js"
import type { RelatedItem, WorkItem } from "./index.js"

// What piton's daemon keeps about blockers (`cli/src/relations/blocker.rs`): the open ones of each started entity, so the
// user sees that its work waits and its agent hears when it doesn't any more. The tracker's relations are reported here
// after each read; one with a local Task is the daemon's alone.

export const WaiveBlockersSchema = Type.Object(
    { entityDir: Type.String({ minLength: 1, description: "The blocked work's directory" }) },
    { additionalProperties: false },
)
export const WaiveBlockersValidator = compile(WaiveBlockersSchema)

/** Records that the user said to go on despite the open blockers. Answers which. */
export async function waiveBlockers(cwd: string, input: Static<typeof WaiveBlockersSchema>) {
    const root = project.resolveRootDir(cwd)
    const directory = resolveEntityDirectory(root, cwd, input.entityDir)
    const kept = await entityRelations(directory).blockers({ kind: "directory", directory }, { kind: "waive" })
    return { waived: kept.map(blockerName) }
}

export const blockerName = (blocker: BlockerView): string =>
    blocker.kind === "tracker_item" ? (blocker.item.reference ?? blocker.item.title) : blocker.title

const LIFECYCLES: Record<LifecycleState, Lifecycle> = {
    backlog: "backlog",
    todo: "todo",
    inProgress: "in_progress",
    inReview: "in_review",
    done: "done",
    canceled: "canceled",
}

function standing({ progress }: RelatedItem): ItemBlocker["standing"] {
    switch (progress.kind) {
        case "board":
            return { kind: "status", lifecycle: LIFECYCLES[progress.lifecycle] }
        case "native":
            return { kind: progress.resolution === "open" ? "open" : "closed" }
    }
}

/** A Linear Project has no reference, as everywhere in Piton: its name is its title. */
export const itemBlocker = (related: RelatedItem): ItemBlocker => ({
    item: trackerItemFacts(
        related.id,
        related.title,
        isProject(related.id) ? undefined : related.reference,
        related.url,
    ),
    standing: standing(related),
})

function isProject(id: TrackerItemId): boolean {
    const item = parseItemId(id)
    return item.provider === "linear" && item.resource === "project"
}

/** The directory of the started entity in this source that's on tracker item `item`, or undefined. */
export async function startedAt(root: string, item: WorkItem): Promise<string | undefined> {
    const reference = (() => {
        switch (item.provider) {
            case "github":
                return { reference: `#${item.issueNumber}` }
            case "linear":
                switch (item.kind) {
                    case "issue":
                        return { reference: item.identifier }
                    case "project":
                        return { item: `linear:project:${item.projectId}` }
                }
        }
    })()
    const started = (await entityRelations(root).workflowEntities()).find((entity) =>
        "item" in reference ? entity.item === reference.item : entity.reference === reference.reference,
    )
    return started && path.join(root, PROJECT_LOCAL_ROOT, started.directory)
}

/** The entity's open blockers after `change`. */
export const keptBlockers = (directory: string, change?: BlockerChange): Promise<BlockerView[]> =>
    entityRelations(directory).blockers({ kind: "directory", directory: path.resolve(directory) }, change)

/**
 * Reports `item`'s blockers as just read on the tracker. Answers what's kept: nothing for an item that hasn't started here, or
 * when the daemon couldn't be told, which never fails the tool.
 */
export async function keepRead(
    root: string,
    item: WorkItem,
    blockers: RelatedItem[],
): Promise<KeptStateReport & { kept?: BlockerView[] }> {
    let kept: BlockerView[] | undefined
    const told = await report(async () => {
        const directory = await startedAt(root, item)
        if (directory) kept = await keptBlockers(directory, { kind: "read", blockers: blockers.map(itemBlocker) })
    })
    return { ...told, ...(kept ? { kept } : {}) }
}
