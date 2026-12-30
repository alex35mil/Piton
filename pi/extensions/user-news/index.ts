/**
 * User News Extension
 *
 * `tell_user`: the agent has something important for the user that needs nothing from them, in a line and a little
 * context, and piton's daemon tells the user's devices when the run ends (`cli/src/session/user_news.rs`). What needs
 * the user is `request_user`'s (`user-request`). The workflows say themselves when an Epic or a parent Task is finished
 * (`pi/workflows/extensions/__lib/user-news.ts`). Outside a session piton's daemon launched, nothing is registered.
 */

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent"
import { Type } from "typebox"

import { channel, type SessionChannel, tellUser, type UserNews } from "../__lib/agent.js"

export const USER_NEWS_TOOL = "tell_user"

export function registerUserNewsTool(
    pi: Pick<ExtensionAPI, "registerTool">,
    session: SessionChannel,
    tell: typeof tellUser = tellUser,
): void {
    pi.registerTool({
        name: USER_NEWS_TOOL,
        label: "tell user",
        description:
            "Send the user important news that needs nothing from them, as a notification: a result that changes their plans, a risk or a problem they'd want to know of now. Use it in a run another agent's message started, where a plain reply doesn't notify them; a run they started notifies them by itself. Call it once, right before your final message of the turn. Not for routine progress, for what they were told already, or when you need something from them (use request_user). A workflow step that finishes an Epic or a parent Task sends its own.",
        parameters: Type.Object({
            headline: Type.String({ minLength: 1, description: "What happened, in one short plain line" }),
            context: Type.Optional(
                Type.String({
                    description: "What they must know about it without opening the session, in a sentence or two",
                }),
            ),
        }),
        async execute(_id, params, signal) {
            const news = params as UserNews
            await tell(session, news, signal)
            return {
                content: [{ type: "text" as const, text: "The user hears it when this turn ends." }],
                details: news,
            }
        },
    })
}

export default function userNews(pi: ExtensionAPI): void {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            registerUserNewsTool(pi, session)
    }
}
