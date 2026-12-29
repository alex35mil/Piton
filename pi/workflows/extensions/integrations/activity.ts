import { type Static, Type } from "typebox"

import { compile } from "../../../extensions/__lib/schema.js"
import { getMcpToolName, type McpToolCatalog } from "../../../extensions/__lib/mcp.js"
import * as project from "../../../extensions/__lib/project.js"
import { ActivitySchema, type LifecycleState } from "../__lib/domain.js"
import { readEntityStatus, resolveEntityDirectory } from "../__lib/entity.js"
import { assertArtifactPersistencePrepared } from "../__lib/project-config.js"
import type { Ready } from "../__lib/steps.js"
import { loadIntegrationRoles } from "./config.js"
import { type KeptStateReport, reportItemStatus } from "./kept-state.js"
import { assertEntityTracker } from "./policy.js"
import { requireTrackerItem } from "./records.js"
import { reportStage } from "./stage.js"
import { planLifecycleMutation, type ProviderMutation } from "./tracker-fields.js"
import { recordPlanPassed } from "../__lib/approvals.js"

// `set_activity`: what the agent is doing now, planning or implementing. Both happen In Progress, so it returns that Status
// write, which also takes submitted work back from In Review, and tells piton's daemon the stage.

export const SetActivitySchema = Type.Object(
    { entityDir: Type.String({ minLength: 1 }), activity: ActivitySchema },
    { additionalProperties: false },
)
export const SetActivityValidator = compile(SetActivitySchema)

export async function setActivity(
    cwd: string,
    input: Static<typeof SetActivitySchema>,
    tools: McpToolCatalog,
): Promise<Ready> {
    const board = await boardStatus(cwd, input.entityDir, "inProgress", tools)
    // Implementing after a plan passes its plan gate, once: by the user who approved it, unless publication already recorded
    // the session's gates passing it.
    if (input.activity === "implementing") await recordPlanPassed(board.directory, "execution")
    const stage = await reportStage(board.directory, { stage: input.activity })
    return { state: "ready", next: board.next, ...stage, ...(await board.report()) }
}

/** A step's Status write: the call to run, and telling piton's daemon, once nothing can stop the step any more. */
export interface BoardStatus {
    directory: string
    next: ProviderMutation[]
    report: () => Promise<KeptStateReport>
}

/** The Status write for `lifecycle`. A local Task, and a tracker that's off, have no board: nothing to write or tell. */
export async function boardStatus(
    cwd: string,
    entityDir: string,
    lifecycle: LifecycleState,
    tools: McpToolCatalog,
): Promise<BoardStatus> {
    const root = project.resolveRootDir(cwd)
    assertArtifactPersistencePrepared(root)
    const directory = resolveEntityDirectory(root, cwd, entityDir)
    const status = await readEntityStatus(directory)
    const roles = loadIntegrationRoles(root)
    if (status.tracker.provider === "local" || roles.tracker.state !== "on")
        return { directory, next: [], report: async () => ({}) }
    const tracker = roles.tracker.config
    assertEntityTracker(status, tracker)
    const item = { entity: status.entity, tracker: requireTrackerItem(status.tracker, "the Status write") }
    return {
        directory,
        next: [
            planLifecycleMutation(tracker, item, lifecycle, (server, operation) =>
                getMcpToolName(server, operation, tools),
            ),
        ],
        report: () => reportItemStatus(directory, status, lifecycle),
    }
}
