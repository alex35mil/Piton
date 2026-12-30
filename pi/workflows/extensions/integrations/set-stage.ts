import { type Static, Type } from "typebox"

import { compile } from "../../../extensions/__lib/schema.js"
import { getMcpToolName, type McpToolCatalog } from "../../../extensions/__lib/mcp.js"
import * as project from "../../../extensions/__lib/project.js"
import { recordPlanPassed } from "../__lib/approvals.js"
import { StageSchema } from "../__lib/domain.js"
import { type EntityStatus, readEntityStatus, resolveEntityDirectory } from "../__lib/entity.js"
import { partsDoneRefusal } from "../__lib/parts.js"
import { assertArtifactPersistencePrepared, assertWorkerArtifactsLinked } from "../__lib/project-config.js"
import { readReviewCycle, unfinishedCycleReason } from "../__lib/review-rounds.js"
import type { Ready, Step, Stop } from "../__lib/steps.js"
import { tellFinished } from "../__lib/user-news.js"
import { blockerStep } from "./blockers/index.js"
import { type IntegrationRoles, loadIntegrationRoles } from "./config.js"
import type { KeptStateReport } from "./kept-state.js"
import { reportStage } from "./stage.js"

// `set_stage`: where an entity's work stands, when no other step says so. The daemon keeps the stage and writes the
// tracker's Status worked out from it, so nothing here touches the board. What finishing leaves to run comes back in
// `next`: the issue's close, and the read of what it unblocked.

export const SetStageSchema = Type.Object(
    { entityDir: Type.String({ minLength: 1 }), stage: StageSchema },
    { additionalProperties: false },
)
export const SetStageValidator = compile(SetStageSchema)

export async function setStage(
    cwd: string,
    input: Static<typeof SetStageSchema>,
    tools: McpToolCatalog,
): Promise<Ready | Stop> {
    const root = project.resolveRootDir(cwd)
    assertArtifactPersistencePrepared(root)
    const directory = resolveEntityDirectory(root, cwd, input.entityDir)
    switch (input.stage) {
        case "planning":
            return moved(await reportStage(directory, { stage: "planning" }))
        case "implementing":
            // Implementing after a plan passes its plan gate, once: by the user who approved it, unless publication
            // already recorded the session's gates passing it.
            await recordPlanPassed(directory, "execution")
            return moved(await reportStage(directory, { stage: "implementing" }))
        case "ready": {
            const { notReady, ...kept } = await reportReady(directory)
            return notReady ? { state: "stop", reason: `the work isn't ready: ${notReady}` } : moved(kept)
        }
        case "shipped": {
            assertWorkerArtifactsLinked(root)
            const status = await readEntityStatus(directory)
            const roles = loadIntegrationRoles(root)
            const refusal = shippedRefusal(status, roles)
            if (refusal) return { state: "stop", reason: refusal }
            const kept = await reportStage(directory, { stage: "shipped" })
            await tellFinished(status.entity)
            return moved(
                kept,
                [...closeIssue(status, roles, "completed", tools), ...unblocked(status, roles, directory)],
                "Run next, then list the unblocked items in your report.",
            )
        }
        case "canceled": {
            assertWorkerArtifactsLinked(root)
            const status = await readEntityStatus(directory)
            const kept = await reportStage(directory, { stage: "canceled" })
            return moved(kept, closeIssue(status, loadIntegrationRoles(root), "not_planned", tools))
        }
    }
}

const moved = (kept: KeptStateReport, next: Step[] = [], then?: string): Ready => ({
    ...kept,
    state: "ready",
    next,
    ...(next.length && then ? { then } : {}),
})

/** Reports the result as ready, when its final review finished; else why it isn't. */
export async function reportReady(directory: string): Promise<KeptStateReport & { notReady?: string }> {
    const cycle = readReviewCycle(directory, "final")
    switch (cycle.state) {
        case "none":
        case "awaitingVerification":
            return { notReady: unfinishedCycleReason(cycle, "final") }
        case "finished":
            return reportStage(directory, { stage: "ready" })
    }
}

/**
 * Why this entity can't be set to shipped. A parent completes here, and so does a Task that ships in parts, between parts
 * with a merged one. A whole Task ships through its PR, so only one with no forge to merge it on is finished by hand.
 */
function shippedRefusal(status: EntityStatus, roles: IntegrationRoles): string | undefined {
    switch (status.entity) {
        case "epic":
        case "parentTask":
            return undefined
        case "task":
            if (status.parts) return partsDoneRefusal(status.parts)
            switch (roles.forge.state) {
                case "on":
                    return "a Task ships through its PR: call ship_task, which merges it"
                case "off":
                    return undefined
            }
    }
}

/** What finishing the entity unblocked, when it has tracker relations. */
function unblocked(status: EntityStatus, roles: IntegrationRoles, directory: string): Step[] {
    const step = blockerStep("finish", roles.tracker.state === "on" ? status.tracker : "trackerOff", directory)
    switch (step.state) {
        case "none":
            return []
        case "check":
        case "report":
            return [{ tool: step.tool, arguments: { item: step.item } }]
    }
}

/** The call that closes the entity's GitHub issue. Linear's finished statuses close theirs. */
function closeIssue(
    status: EntityStatus,
    roles: IntegrationRoles,
    reason: "completed" | "not_planned",
    tools: McpToolCatalog,
): Step[] {
    // An umbrella branch's PR closes its parent's issue as it merges, and a plain parent's stays the board's to close.
    if (reason === "completed" && status.entity !== "task") return []
    const record = status.tracker
    if (roles.tracker.state !== "on" || roles.tracker.config.provider !== "github" || record.provider !== "github")
        return []
    return [
        {
            tool: getMcpToolName(roles.tracker.config.mcpServer, "issue_write", tools),
            arguments: {
                method: "update",
                owner: record.repository.owner,
                repo: record.repository.repo,
                issue_number: record.external.issueNumber,
                state: "closed",
                state_reason: reason,
            },
        },
    ]
}
