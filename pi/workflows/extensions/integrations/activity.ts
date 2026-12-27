import { type Static, Type } from "typebox"

import { compile } from "../../../extensions/__lib/schema.js"
import { getMcpToolName, type McpToolCatalog } from "../../../extensions/__lib/mcp.js"
import * as project from "../../../extensions/__lib/project.js"
import { type LifecycleState, type Phase, PhaseSchema } from "../__lib/domain.js"
import { type EntityStatus, readEntityStatus, resolveEntityDirectory } from "../__lib/entity.js"
import { assertArtifactPersistencePrepared } from "../__lib/project-config.js"
import type { ReadRequired, Ready, Stop } from "../__lib/steps.js"
import { loadIntegrationRoles, type TrackerConfig } from "./config.js"
import { reportItemState } from "./kept-state.js"
import { activityState, LinearPhaseInputSchema, linearPhaseFacts, planActivityWrites, trackerPhase } from "./phase.js"
import { assertEntityTracker } from "./policy.js"
import { requireTrackerItem } from "./records.js"
import { recordPlanPassed } from "../__lib/approvals.js"

// `set_activity`: the board writes for what the agent is doing now. Planning, implementing, and self-reviewing all
// happen In Progress, so the step writes Status and Phase together as absolute values: no read of the current Phase,
// and corrections on submitted work return to In Progress with the same call.

export const SetActivitySchema = Type.Object(
    {
        entityDir: Type.String({ minLength: 1 }),
        activity: PhaseSchema,
        labels: Type.Optional(
            Type.Unknown({ description: "Linear: { catalog, applied }, the item's label facts, as readRequired asks" }),
        ),
    },
    { additionalProperties: false },
)
export const SetActivityValidator = compile(SetActivitySchema)
const LabelFactsValidator = compile(LinearPhaseInputSchema)

/** `set_activity` asks only for the Linear label facts, an input the agent passes, never a read under a key. */
export type SetActivity = ReadRequired<never> | Stop | Ready

export async function setActivity(
    cwd: string,
    input: Static<typeof SetActivitySchema>,
    tools: McpToolCatalog,
): Promise<SetActivity> {
    const result = await activityWrites(cwd, input.entityDir, "inProgress", input.activity, input.labels, tools)
    // Execution after a plan passes its plan gate, once: by the user who approved it, unless publication already
    // recorded the session's gates passing it.
    if (result.state === "ready" && input.activity === "execution") {
        const root = project.resolveRootDir(cwd)
        await recordPlanPassed(resolveEntityDirectory(root, cwd, input.entityDir), "execution")
    }
    return result
}

/**
 * What a step still needs for the board's writes, as `also` lines: Linear's label facts when Phase is configured, since
 * a Phase is a label there. A step that asks for reads names them with its first ones.
 */
export function missingLabelFacts(
    status: EntityStatus,
    roles: ReturnType<typeof loadIntegrationRoles>,
    labels: unknown,
): string[] {
    if (labels !== undefined || status.tracker.provider === "local" || roles.tracker.state !== "on") return []
    return phaseIsLabel(roles.tracker.config)
        ? [
              "labels: the item's label catalog (the configured Phase group and its children) and its applied label IDs, with complete pagination",
          ]
        : []
}

const phaseIsLabel = (tracker: TrackerConfig) =>
    tracker.provider === "linear" && trackerPhase(tracker).state === "configured"

/**
 * The Status-and-Phase writes for an entity: `lifecycle`, and `activity` while In Progress. `submit_task` and
 * `ship_task` use it for In Review and Done, which clear Phase. Once the writes are ready, the state they set is
 * reported to piton's daemon (`kept-state.ts`); a report that fails says so in the reply and changes nothing else.
 */
export async function activityWrites(
    cwd: string,
    entityDir: string,
    lifecycle: LifecycleState,
    activity: Phase | null,
    labels: unknown,
    tools: McpToolCatalog,
): Promise<SetActivity> {
    const root = project.resolveRootDir(cwd)
    assertArtifactPersistencePrepared(root)
    const directory = resolveEntityDirectory(root, cwd, entityDir)
    const status = await readEntityStatus(directory)
    // A local Task has no tracker item, and a tracker that's off has no board: nothing to write.
    if (status.tracker.provider === "local") return { state: "ready", next: [] }
    const roles = loadIntegrationRoles(root)
    if (roles.tracker.state !== "on") return { state: "ready", next: [] }
    const tracker = roles.tracker.config
    assertEntityTracker(status, tracker)
    const item = { entity: status.entity, tracker: requireTrackerItem(status.tracker, "set_activity") }
    const resolveTool = (server: string, operation: string) => getMcpToolName(server, operation, tools)
    const missing = missingLabelFacts(status, roles, labels)
    if (missing.length) return { state: "readRequired", reads: [], also: missing }
    let facts
    if (phaseIsLabel(tracker)) {
        if (!LabelFactsValidator.check(labels)) throw new Error("set_activity labels: pass { catalog, applied }")
        const native = linearPhaseFacts(labels)
        if (native.provider !== "linear") throw new Error("unreachable: Linear label facts")
        facts = native
    }
    const next = planActivityWrites(tracker, item, lifecycle, activity, resolveTool, facts)
    const reported = await reportItemState(directory, status, activityState(tracker, lifecycle, activity))
    return { state: "ready", next, ...reported }
}
