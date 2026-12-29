import * as path from "node:path"

import { type Static, Type } from "typebox"

import * as project from "../../../extensions/__lib/project.js"
import { compile } from "../../../extensions/__lib/schema.js"
import { readEntityStatus, requireDelivery, resolveEntityDirectory } from "../__lib/entity.js"
import { mergeQueue, takeMergeTurn, type Waiting } from "../__lib/merge-turn.js"
import type { Stop } from "../__lib/steps.js"
import { loadIntegrationRoles } from "../integrations/config.js"

// The merge queue's own tools (`../__lib/merge-turn.ts`). The shipping steps ask for the turn themselves;
// `take_merge_turn` is for work that must have it before a step runs: a conflict's resolution, whose merge and checks
// come before `ship_task` is called again. `leave_merge_queue` is for when the user says not to ship after all.

export const MergeQueueSchema = Type.Object(
    { entityDir: Type.String({ minLength: 1, description: "The Task's or the parent's directory" }) },
    { additionalProperties: false },
)
export const MergeQueueValidator = compile(MergeQueueSchema)

export type TakenTurn = { state: "yours"; target: string; then: string } | Waiting | Stop

export async function takeTurn(cwd: string, input: Static<typeof MergeQueueSchema>): Promise<TakenTurn> {
    const root = project.resolveRootDir(cwd)
    const directory = resolveEntityDirectory(root, cwd, input.entityDir)
    const delivery = requireDelivery(await readEntityStatus(directory), "Shipping")
    const forge = loadIntegrationRoles(root).forge
    if (forge.state !== "on") return { state: "stop", reason: "the forge is off: there's no PR to merge" }
    const { target } = delivery
    const turn = await takeMergeTurn(
        mergeQueue(root),
        { directory, repository: forge.config.repository, target },
        "take_merge_turn",
    )
    switch (turn.state) {
        case "waiting":
            return turn
        case "yours":
            return {
                state: "yours",
                target,
                then: `Fetch ${target} and go on in this run: the turn passes to the next agent when the run ends without a merge.`,
            }
    }
}

export async function leaveQueue(
    cwd: string,
    input: Static<typeof MergeQueueSchema>,
): Promise<{ state: "left" | "notInLine" }> {
    const directory = resolveEntityDirectory(project.resolveRootDir(cwd), cwd, input.entityDir)
    const left = await mergeQueue(cwd)?.leave(path.resolve(directory))
    return { state: left ? "left" : "notInLine" }
}
