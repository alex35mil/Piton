import { type Static, Type } from "typebox"

import { channel, updateSource, type SourceUpdate } from "../../../extensions/__lib/agent.js"
import { compile } from "../../../extensions/__lib/schema.js"
import type { Step } from "../__lib/steps.js"

// `update_source_branch`: after a merge, the user's own checkout (the source a worker was cloned from) still has the
// branch as it was. piton's daemon brings it up to date, since a worker's session can't, and asks the user about
// protected files in this session. The merge stands whatever comes of it, so every outcome is a result, never an error.

export const SOURCE_UPDATE_TOOL = "update_source_branch"

export const SourceUpdateSchema = Type.Object(
    { branch: Type.String({ minLength: 1, description: "The branch the PR merged into" }) },
    { additionalProperties: false },
)
export const SourceUpdateValidator = compile(SourceUpdateSchema)

/** The call a shipping step returns after its cleanup. */
export function sourceUpdateStep(branch: string): Step {
    return { tool: SOURCE_UPDATE_TOOL, arguments: { branch } }
}

export type SourceBranchUpdate = SourceUpdate | { kind: "skipped"; reason: string }

/** What to tell the user about an outcome. */
function report(update: SourceBranchUpdate, branch: string): string {
    switch (update.kind) {
        case "current":
        case "updated":
            return `Say in one line that ${branch} is up to date in the user's checkout.`
        case "gone":
            return `Nothing to report: origin no longer has ${branch}.`
        case "left":
            return `Say in one line that ${branch} was left as it is in the user's checkout, and why.`
        case "not_tracked":
            return `Say in one line that ${branch} wasn't updated in the user's checkout: Piton updates only the default branch and branches its workflow records name as a base.`
        case "failed":
            return `Say in one line that ${branch} wasn't updated in the user's checkout, and why. The merge stands. Call this tool again alone when the user asks.`
        case "skipped":
            return "Say in one line that the user's checkout wasn't updated, and why."
    }
}

export async function updateSourceBranch(
    input: Static<typeof SourceUpdateSchema>,
    signal?: AbortSignal,
): Promise<{ branch: string; update: SourceBranchUpdate; next: string }> {
    const { branch } = input
    const session = channel()
    const update = await (async (): Promise<SourceBranchUpdate> => {
        switch (session.kind) {
            case "noSession":
                return { kind: "skipped", reason: "this session doesn't run under piton's daemon" }
            case "session":
                return updateSource(session, branch, signal)
        }
    })()
    return { branch, update, next: report(update, branch) }
}
