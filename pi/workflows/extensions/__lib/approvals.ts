import * as fs from "node:fs"
import * as path from "node:path"

import { type Gates, sessionGates } from "../../../extensions/__lib/agent.js"
import type { Approval, Gate } from "./domain.js"
import { readEntity, saveEntity } from "./entity.js"
import { goOn } from "./user-wait.js"

// Who passed each of an entity's gates: the user, or the session's gates (not waiting, chosen by whoever started the
// session). Kept on the entity's record so a resume, a review, or the user can tell that a merge happened unasked. The
// record's shape is `ApprovalSchema` in `domain.ts`, which the entity schema reads.

/**
 * The approvals with `approval` recorded. A gate passed again later (a part's submit after an earlier ship) adds an entry;
 * a retry of the step that just passed it (the same gate as the newest entry) doesn't.
 */
export function withApproval(approvals: readonly Approval[] | undefined, approval: Approval): Approval[] {
    const kept = approvals ?? []
    return kept.at(-1)?.gate === approval.gate ? [...kept] : [...kept, approval]
}

/** Who passed `gate` under `gates`: the session's gates when they don't wait there, else the user who asked. */
export function approver(gate: Gate, gates: Gates): Approval["by"] {
    return gates[gate] ? "user" : "session"
}

/**
 * Records that the entity in `directory` passed `gate` now, and by whom, from the session's gates as they are now.
 * Returns who, for the reply to name. The work no longer waits for the user there.
 */
export async function recordApproval(directory: string, gate: Gate, at: Date = new Date()): Promise<Approval["by"]> {
    const by = approver(gate, await sessionGates())
    await goOn()
    const entity = await readEntity(directory)
    const approvals = withApproval(entity.status.approvals, { gate, by, at: at.toISOString() })
    if (approvals.length !== (entity.status.approvals?.length ?? 0))
        await saveEntity(entity, { ...entity.status, approvals })
    return by
}

/**
 * Records a Task's plan gate once, when it's passed: by the session when its first publication found it open
 * (`session`), else by the user when execution starts after the plan waited. A local Task has no publication and no
 * label, so execution records whoever its session's gates say. A Task with no plan (the direct path) has no plan gate.
 */
export async function recordPlanPassed(directory: string, passed: "published" | "execution"): Promise<void> {
    if (!fs.existsSync(path.join(directory, "plan.md"))) return
    const entity = await readEntity(directory)
    const status = entity.status
    if (status.entity !== "task") return
    if (status.approvals?.some((approval) => approval.gate === "plan")) return
    const by: Approval["by"] =
        passed === "published"
            ? "session"
            : status.tracker.provider === "local"
              ? approver("plan", await sessionGates())
              : "user"
    await saveEntity(entity, {
        ...status,
        approvals: withApproval(status.approvals, { gate: "plan", by, at: new Date().toISOString() }),
    })
}
