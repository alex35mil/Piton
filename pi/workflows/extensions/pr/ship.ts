import { type Static, Type } from "typebox"

import { compile, parse } from "../../../extensions/__lib/schema.js"
import { getMcpToolName, type McpToolCatalog } from "../../../extensions/__lib/mcp.js"
import type { ReadRequired, Ready, Step, Stop } from "../__lib/steps.js"
import { sourceUpdateStep } from "../deliverable/source-update.js"
import { incomingPullRequestContext, incomingRevision } from "../integrations/forge/github/incoming-pr-context.js"
import { incomingMergeContext } from "../integrations/forge/github/incoming-pr-merge.js"
import { EvidenceSchema } from "../integrations/resource-ids/tool.js"
import { boardPages, BoardReadsSchema, boardStep, type BoardReadKey } from "./board.js"
import { INCOMING_CHECKOUT_TOOLS } from "./operations.js"

// `ship_incoming_pr`: merge a reviewed incoming PR and finish, as one step, like `ship_task`. Readiness (concerns
// resolved, verification passed, fixes published) is the agent's judgment before the call, and the maintainer's request
// to ship approves the merge. It decides the merge from the reviewed and fresh PR reads, then, once merged, returns
// Project Done, cleanup with its completion proof, the update of the user's checkout, and session analysis. It calls no
// provider.

export const ShipIncomingPrSchema = Type.Object(
    {
        reference: Type.String({ minLength: 1, description: "#NN or the PR URL" }),
        reviewed: Type.Optional(
            Type.Unknown({ description: "The PR read the review round used (its evidence), unchanged" }),
        ),
        reads: Type.Optional(Type.Unknown({ description: "{ pullRequest }, then each read under its `as`" })),
        commitTitle: Type.Optional(
            Type.String({ minLength: 1, description: "The squash commit title, by the commit skill's message rules" }),
        ),
    },
    { additionalProperties: false },
)
export const ShipIncomingPrValidator = compile(ShipIncomingPrSchema)
const ReviewedValidator = compile(EvidenceSchema)
const ReadsValidator = compile(
    Type.Object({ pullRequest: EvidenceSchema, ...BoardReadsSchema.properties }, { additionalProperties: false }),
)

const TITLE = "commitTitle: the squash commit title, by the commit skill's message rules, from the PR's title"

export type ShipIncomingPr = ReadRequired<"pullRequest" | BoardReadKey> | Stop | Ready

export function shipIncomingPr(
    cwd: string,
    input: Static<typeof ShipIncomingPrSchema>,
    tools: McpToolCatalog,
): ShipIncomingPr {
    const context = incomingPullRequestContext(cwd, input.reference, tools)
    const read = context.incomingPullRequest.read
    if (read.state === "unavailable") return { state: "stop", reason: read.reason }
    if (input.reviewed === undefined)
        return {
            state: "stop",
            reason: "pass `reviewed`: the PR read the review round used, so shipping merges the head that was reviewed",
        }
    const reviewed = parse(ReviewedValidator, input.reviewed)
    const pullRead = { tool: read.tool, arguments: read.arguments }
    if (input.reads === undefined)
        return {
            state: "readRequired",
            // The board's pages only locate the PR's item: its Status is read once the PR is merged.
            reads: [{ ...pullRead, as: "pullRequest" }, ...boardPages(context.project, {})],
            ...(input.commitTitle ? {} : { also: [`${TITLE}; leave it out when the PR is already merged`] }),
        }
    const { pullRequest: evidence, ...boardReads } = parse(ReadsValidator, input.reads)

    const decision = incomingMergeContext(
        cwd,
        { operation: "incomingPullRequestMerge", reference: input.reference, reviewedEvidence: reviewed, evidence },
        tools,
    ).merge
    switch (decision.state) {
        case "blocked":
            return { state: "stop", reason: decision.reason }
        case "merge-needed": {
            if (!input.commitTitle) return { state: "readRequired", reads: [], also: [TITLE] }
            const merge: Step = {
                tool: getMcpToolName(context.roles.forge.config.mcpServer, "merge_pull_request", tools),
                arguments: { ...decision.arguments, commit_title: input.commitTitle },
            }
            return {
                state: "ready",
                next: [merge, pullRead],
                then: "Call ship_incoming_pr again with the same reads, the PR read taken after the merge replacing `pullRequest`, to finish. When the merge fails for failed checks or conflicts, stop and report it.",
            }
        }
        case "merged":
            break
    }

    // Merged: Done on the board, then cleanup with its proof, the base in the user's checkout, then session analysis.
    const { base } = incomingRevision(context.roles.forge.config, context.incomingPullRequest, evidence, tools)
    const update = sourceUpdateStep(base.ref)
    const analysis: Step = { tool: "inspect_session_analysis", arguments: {} }
    const cleanup = (completion: Record<string, unknown>): Step => ({
        tool: INCOMING_CHECKOUT_TOOLS.cleanup,
        arguments: { reference: input.reference, evidence, completion },
    })
    const step = boardStep(cwd, input.reference, evidence, boardReads, "shipping", tools)
    switch (step.state) {
        case "none":
            return {
                state: "ready",
                next: [cleanup({ kind: "forgeOnly" }), update, analysis],
                then: "Report what shipped in one line. A failed cleanup keeps the merge: run the calls after it, and report it.",
            }
        case "readRequired":
            return step
        case "blocked":
            return { state: "stop", reason: `Project: ${step.reason}` }
        case "write":
            // A PR missing from the board is added first; the next call reads the new item and sets Done.
            if (step.next[0].arguments.method === "add_project_item")
                return {
                    state: "ready",
                    next: step.next,
                    then: "Run next: it adds the PR to the Project. Then call ship_incoming_pr again with the same reads plus the add call and its response under `added`.",
                }
            return {
                state: "ready",
                next: step.next,
                then: "Run next (Project Done), then call ship_incoming_pr again with the same reads and the item read taken after it as `item`, to clean up.",
            }
        case "settled":
            return {
                state: "ready",
                next: [
                    cleanup({ kind: "project", fieldEvidence: step.statusField, itemEvidence: step.item }),
                    update,
                    analysis,
                ],
                then: "Report what shipped in one line. A failed cleanup keeps the merge and Done: run the calls after it, and report it.",
            }
    }
}
