import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"

import { registerIncomingCheckout } from "./checkout.js"
import { startPrReview, StartPrReviewSchema, StartPrReviewValidator } from "./start.js"
import { shipIncomingPr, ShipIncomingPrSchema, ShipIncomingPrValidator } from "./ship.js"
import { observeMcpTools } from "../../../extensions/__lib/mcp.js"
import { parse } from "../../../extensions/__lib/schema.js"
import { workflowTools } from "../__lib/tools.js"

export default function (pi: ExtensionAPI): void {
    const mcpTools = observeMcpTools(pi)
    registerIncomingCheckout(pi, mcpTools)
    const prTools = workflowTools(pi, "pull_requests")
    // Deferred: shipping runs rarely, so its declaration stays out of every session's.
    prTools.registerTool({
        name: "ship_incoming_pr",
        label: "ship_incoming_pr",
        description:
            "Merge a reviewed incoming PR and finish, after its readiness is confirmed and the maintainer asked to ship: returns the merge, then Project Done, cleanup with its completion proof, and session analysis. Takes the review round's PR read as `reviewed`. Calls no provider.",
        parameters: ShipIncomingPrSchema,
        async execute(_id, params, _signal, _onUpdate, ctx) {
            const result = shipIncomingPr(ctx.cwd, parse(ShipIncomingPrValidator, params), mcpTools)
            return { content: [{ type: "text" as const, text: JSON.stringify(result) }], details: result }
        },
    })
    prTools.registerTool({
        name: "start_pr_review",
        label: "start_pr_review",
        description: "Start an incoming PR's private review: returns the fetch and the evidence reads.",
        parameters: StartPrReviewSchema,
        async execute(_id, params, _signal, _onUpdate, ctx) {
            const result = startPrReview(ctx.cwd, parse(StartPrReviewValidator, params), mcpTools)
            return { content: [{ type: "text" as const, text: JSON.stringify(result) }], details: result }
        },
    })
}
