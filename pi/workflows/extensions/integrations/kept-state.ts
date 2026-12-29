import type { Lifecycle, PullState } from "../../../extensions/__lib/agent.js"
import type { LifecycleState } from "../__lib/domain.js"
import { entityItem, type EntityStatus } from "../__lib/entity.js"
import { entityRelations } from "../__lib/entity-record.js"

// The state a workflow tool sets on the tracker or forge, reported to piton's daemon as the tool prepares or records
// the change, so the session's widgets show it without waiting for a live read (`cli/src/agent/relations.rs`). The
// tracker and forge stay the truth: a change the agent doesn't complete is corrected by the daemon's next live read,
// a minute later at most. So a tool reports only once nothing can stop its step any more. A report that fails never
// fails the tool; its result says so in `keptState`.

/** What a report did: nothing to say when it landed, else why it didn't. */
export type KeptStateReport = { keptState?: { state: "notReported"; reason: string } }

/** Runs a report to the daemon, whose failure is an answer. */
export async function report(run: () => Promise<unknown>): Promise<KeptStateReport> {
    try {
        await run()
        return {}
    } catch (error) {
        return { keptState: { state: "notReported", reason: error instanceof Error ? error.message : String(error) } }
    }
}

function keptLifecycle(state: LifecycleState): Lifecycle {
    switch (state) {
        case "backlog":
            return "backlog"
        case "todo":
            return "todo"
        case "inProgress":
            return "in_progress"
        case "inReview":
            return "in_review"
        case "done":
            return "done"
        case "canceled":
            return "canceled"
    }
}

/** The Status an entity's tool is setting. A local Task has no item, so nothing is reported for it. */
export async function reportItemStatus(
    directory: string,
    status: EntityStatus,
    lifecycle: LifecycleState,
): Promise<KeptStateReport> {
    const item = entityItem(status)
    if (!item) return {}
    return report(() => entityRelations(directory).trackerItemStatus(item.id, keptLifecycle(lifecycle)))
}

/** A pull request's state, as a tool opened, merged, or closed it. */
export async function reportPullState(
    directory: string,
    repository: { owner: string; repo: string },
    number: number,
    state: PullState,
): Promise<KeptStateReport> {
    return report(() =>
        entityRelations(directory).pullRequestState(`${repository.owner}/${repository.repo}`, number, state),
    )
}
