/**
 * `pick_variant`: the agent needs the user to pick one of a mockup's variants. piton's daemon asks it as a question
 * (`cli/src/agent/preview_picks.rs`), which the user answers in the Review Panel or on the question's card, and the
 * comments they wrote on the mockup come with the choice. The run waits for it. The answer is about the design only: it
 * approves nothing.
 */

import type { AgentToolResult, ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import { type PickedVariant, pickVariant, type SessionChannel } from "../__lib/agent.js"
import { PICK_VARIANT_TOOL } from "../__lib/form.js"
import { NAME_LIMIT, oneLine } from "./names.js"

/** The choice in words, for the agent. */
function chosen(choice: PickedVariant): string {
    return "variant" in choice
        ? `The user picked "${choice.variant}".`
        : `The user picked none of the variants as it is. What they want: ${choice.own}`
}

/** What the result keeps beside its text. */
type PickDetails = { outcome: "picked"; choice: PickedVariant } | { outcome: "skipped" } | { outcome: "closed" }

export function registerPickVariantTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    pick: typeof pickVariant = pickVariant,
): void {
    pi.registerTool({
        name: PICK_VARIANT_TOOL,
        label: "pick variant",
        description:
            "Ask the user to pick one of the variants of a mockup you showed with show_mockup, when you can't go on without their choice. It asks about the mockup's newest revision, your run waits however long they take, and the result has the variant they picked, or what they want instead, with the comments they wrote on it and a picture of each part. When you can go on, don't ask: their comments reach you when they send them. The answer decides the design only: it never approves running, submitting, or merging anything.",
        parameters: Type.Object({
            title: Type.String({
                minLength: 1,
                maxLength: NAME_LIMIT,
                description: "The mockup's title, as you showed it",
            }),
            question: Type.String({
                minLength: 1,
                description: "What they decide, in one short plain line (Which layout should I build?)",
            }),
        }),
        async execute(_id, params, signal): Promise<AgentToolResult<PickDetails>> {
            const request = { title: oneLine(params.title), question: oneLine(params.question) }
            const outcome = await pick(session, request, signal)
            const text = (text: string) => ({ type: "text" as const, text })
            switch (outcome.kind) {
                case "refused":
                    throw new Error(outcome.message)
                case "picked": {
                    const { choice, comments } = outcome
                    return {
                        content: [text(chosen(choice)), ...(comments ? [text(comments.text), ...comments.images] : [])],
                        details: { outcome: "picked", choice },
                    }
                }
                case "skipped":
                    return {
                        content: [
                            text(
                                "The user didn't pick one. Go on with your best judgment and say what you assumed, or end the turn if you can't go on without their choice. Don't ask again.",
                            ),
                        ],
                        details: { outcome: "skipped" },
                    }
                case "closed":
                    return {
                        content: [text("The question closed without an answer: the run was cancelled.")],
                        details: { outcome: "closed" },
                    }
            }
        },
    })
}
