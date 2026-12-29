import * as path from "node:path"

import { PROJECT_LOCAL_ROOT } from "../../__lib/domain.js"
import { entityRelations, sourceOf } from "../../__lib/entity-record.js"
import { type PlanTask } from "../../__lib/plan-tasks.js"
import type { TrackerConfig } from "../config.js"
import type { KeptStateReport } from "../kept-state.js"
import { reportStage } from "../stage.js"
import type { PlanChildren } from "./issues.js"

// A parent's canceled Tasks that started here. Piton owns their stage, so canceling one moves it, and piton's daemon
// writes the Status; one started in another clone, or never, gets its Status from a step.

/** One of them: its issue's marker, and its directory. */
export interface CanceledHere {
    marker: string
    directory: string
}

const statusNames = (tracker: TrackerConfig) =>
    tracker.provider === "github" ? tracker.fields.status.values : tracker.statuses.issues

/** The Tasks the plan cancels that started here and aren't finished on the tracker. */
export async function canceledHere(
    parent: string,
    tracker: TrackerConfig,
    tasks: PlanTask[],
    children: PlanChildren,
): Promise<CanceledHere[]> {
    const canceled = new Set(tasks.flatMap((task) => (task.issue === "tagged" && task.canceled ? [task.marker] : [])))
    const names = statusNames(tracker)
    const issues: { marker: string; status?: string }[] = children.issues
    const open = issues.filter(
        ({ marker, status }) => canceled.has(marker) && status !== names.done && status !== names.canceled,
    )
    if (!open.length) return []
    const started = (await entityRelations(parent).byDirectory(parent)).children
    return open.flatMap(({ marker }) => {
        const directory = started.find((child) => child.reference === marker)?.directory
        return directory ? [{ marker, directory: path.join(sourceOf(parent), PROJECT_LOCAL_ROOT, directory) }] : []
    })
}

/** The children with those as the tracker will show them, so only their issues' close is left to run. */
export function asCanceled(tracker: TrackerConfig, children: PlanChildren, canceling: CanceledHere[]): PlanChildren {
    const markers = new Set(canceling.map(({ marker }) => marker))
    const status = statusNames(tracker).canceled
    const shown = <C extends { marker: string }>(child: C) => (markers.has(child.marker) ? { ...child, status } : child)
    switch (children.provider) {
        case "github":
            return { ...children, issues: children.issues.map(shown) }
        case "linear":
            return { ...children, issues: children.issues.map(shown) }
    }
}

/** Cancels their work in piton's daemon. */
export async function reportCanceled(canceling: CanceledHere[]): Promise<KeptStateReport> {
    let kept: KeptStateReport = {}
    for (const { directory } of canceling) {
        const reported = await reportStage(directory, { stage: "canceled" })
        if (reported.keptState) kept = reported
    }
    return kept
}
