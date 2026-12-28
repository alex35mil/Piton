/**
 * User Request Extension
 *
 * `request_user`: the agent says why it stops for the user, in a line and a little context, and piton's daemon tells
 * the user's devices when the run ends (`cli/src/session/user_request.rs`). It asks nothing and waits for nothing: the
 * user's answer arrives as the next message. The workflows say the same where the work waits for an approval
 * (`pi/workflows/extensions/__lib/user-wait.ts`). Outside a session piton's daemon launched, nothing is registered.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import {
    channel,
    openUserRequest,
    type SessionChannel,
    USER_REQUEST_REASONS,
    type UserRequest,
} from "../__lib/agent.js"

export const USER_REQUEST_TOOL = "request_user"

export function registerUserRequestTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    open: typeof openUserRequest = openUserRequest,
): void {
    pi.registerTool({
        name: USER_REQUEST_TOOL,
        label: "request user",
        description:
            "Say why you're stopping when you can't go on without the user: they may be away, and get this as a notification. Call it once, right before your final message of the turn, then end the turn; their answer arrives as the next message. Not for progress, for work that's simply finished, for news that needs nothing from them (use tell_user), while you can still go on, or when a few concrete answers settle it now (use ask). A workflow step that waits for the user's approval sends its own.",
        parameters: Type.Object({
            reason: Type.Enum([...USER_REQUEST_REASONS], {
                type: "string",
                description:
                    "decision: they choose. approval: they allow something. blocked: something only they can fix. review: they look at finished work before you go on",
            }),
            headline: Type.String({ minLength: 1, description: "What you need, in one short plain line" }),
            context: Type.Optional(
                Type.String({
                    description: "What they must know to answer without opening the session, in a sentence or two",
                }),
            ),
        }),
        async execute(_id, params, signal) {
            const request = params as UserRequest
            await open(session, request, signal)
            return {
                content: [
                    {
                        type: "text" as const,
                        text: "The user hears it when this turn ends. Write your final message now and end the turn.",
                    },
                ],
                details: request,
            }
        },
    })
}

export default function userRequest(pi: ExtensionAPI): void {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            registerUserRequestTool(pi, session)
    }
}
