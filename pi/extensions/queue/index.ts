import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent"

import {
    channel,
    type PiImage,
    type QueueBoundary,
    type QueueEnded,
    type QueueHandover,
    type QueueLane,
    queueAdd,
    queueNext,
    queueStopped,
    type SessionChannel,
} from "../__lib/agent.js"

/**
 * The command the daemon sends an idle pi (an RPC prompt of it runs it and adds no user message) when other agents'
 * messages wait for it: it asks for them as at a settled run (`cli/src/session/task/handover.rs`).
 */
export const MESSAGES_COMMAND = "piton-messages"

// Piton holds the session's queue (the daemon's `session/queue.rs`), so every client shows each queued message and can
// edit, remove, or switch it until it's delivered. This extension is the hand-off: it takes each message pi would have
// queued and gives it to the daemon, and at each of pi's boundaries it asks the daemon for the one message to deliver
// there and gives it to pi, which delivers it at that same boundary (pi awaits these handlers before it reads its own
// queue). While a queued steer is being edited, the daemon answers a turn's end only once the edit is done, so the agent
// waits there. The daemon may hand other agents' messages instead, as one custom message. Outside a session the daemon
// launched, it does nothing and pi queues as it always does.
export default function queue(pi: ExtensionAPI): void {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            break
    }
    const handoff = new Handoff(pi, session)

    pi.on("input", (event, ctx) => {
        // Only what pi would queue; the hand-offs (`extension`) are pi's to deliver.
        if (!event.streamingBehavior || event.source === "extension") return { action: "continue" }
        handoff.add(event.streamingBehavior === "steer" ? "steer" : "follow_up", event.text, event.images ?? [], ctx)
        return { action: "handled" }
    })
    pi.on("turn_end", (event, ctx) => handoff.boundary("turn_end", endedBy(event.message), ctx))
    pi.on("agent_end", (event, ctx) => handoff.boundary("agent_end", endedBy(event.messages.at(-1)), ctx))
    pi.on("agent_settled", (event, ctx) => handoff.boundary("settled", event.aborted ? "aborted" : "normally", ctx))
    pi.registerCommand(MESSAGES_COMMAND, {
        description: "Piton: take the messages other agents sent this session (the daemon sends it)",
        handler: async (_args, ctx) => {
            // During a run they go at its boundaries, where the daemon hands them over.
            if (ctx.isIdle()) await handoff.boundary("settled", "normally", ctx)
        },
    })
}

/**
 * The two directions of the hand-off, in order. Taking a message answers pi at once (an input handler that waits lets
 * the run pass its boundaries meanwhile), so a boundary first waits for the adds still on their way to the daemon.
 */
export class Handoff {
    private adding: Promise<void> = Promise.resolve()

    constructor(
        private readonly pi: Pick<ExtensionAPI, "sendUserMessage" | "sendMessage">,
        private readonly session: SessionChannel,
        private readonly api: {
            add: typeof queueAdd
            next: typeof queueNext
            stopped: typeof queueStopped
        } = { add: queueAdd, next: queueNext, stopped: queueStopped },
    ) {}

    /** A message pi would have queued in `lane`: the daemon holds it. */
    add(
        lane: QueueLane,
        text: string,
        images: readonly unknown[],
        ctx: Pick<ExtensionContext, "isIdle" | "signal">,
    ): void {
        const pi = this.pi
        this.adding = this.adding.then(async () => {
            try {
                await this.api.add(this.session, lane, text, images as PiImage[])
            } catch {
                // The daemon can't hold it: pi queues it as it would have.
                pi.sendUserMessage(content(text, images as PiImage[]), {
                    deliverAs: lane === "steer" ? "steer" : "followUp",
                    expandPromptTemplates: true,
                })
                return
            }
            // The run settled while the daemon took it: no boundary is coming to ask for it. Asked once this add is done
            // (a boundary waits for the adds before it, this one included).
            if (ctx.isIdle()) void Promise.resolve().then(() => this.boundary("settled", "normally", ctx))
        })
    }

    /**
     * pi reached `boundary`: hands it the message the daemon gives for it, if any. A run the user stopped during a tool
     * ends that turn as any other (its message says `toolUse`), and pi would take a message into the stopped run: only
     * the run's signal tells, so an aborted one counts as `aborted` whatever `ended` says.
     */
    async boundary(
        boundary: QueueBoundary,
        ended: QueueEnded,
        ctx: Pick<ExtensionContext, "isIdle" | "signal">,
    ): Promise<void> {
        await this.adding
        let handover: QueueHandover | undefined
        try {
            handover = await this.next(boundary, ended, ctx.signal)
        } catch {
            return
        }
        if (!handover) return
        // A settled run starts again with it; during a run it goes at this boundary.
        const idle = boundary === "settled" && ctx.isIdle()
        switch (handover.kind) {
            case "user":
                // Skills and prompt templates expand as pi expands a queued message.
                this.pi.sendUserMessage(content(handover.text, handover.images), {
                    deliverAs: idle ? undefined : handover.deliver_as,
                    expandPromptTemplates: true,
                })
                return
            case "messages":
                // Never a user message: nothing in it expands or runs.
                this.pi.sendMessage(
                    {
                        customType: handover.custom_type,
                        content: handover.text,
                        display: true,
                        details: handover.details,
                    },
                    { deliverAs: handover.deliver_as, triggerTurn: true },
                )
                return
        }
    }

    /**
     * The daemon's answer for `boundary`, which can take as long as the user edits a steer. pi answers an abort, and
     * exits, only once this handler returns, and aborts the run's signal for both: the daemon is told, and ends the
     * wait. The answer still counts then, since a message handed over just before the abort is pi's already. A daemon
     * that can't be told isn't waited for.
     */
    private async next(
        boundary: QueueBoundary,
        ended: QueueEnded,
        signal: AbortSignal | undefined,
    ): Promise<QueueHandover | undefined> {
        if (!signal) return this.api.next(this.session, boundary, ended)
        if (signal.aborted) return this.api.next(this.session, boundary, "aborted")
        return new Promise((resolve, reject) => {
            const stopped = () => void this.api.stopped(this.session).catch(reject)
            signal.addEventListener("abort", stopped, { once: true })
            void this.api
                .next(this.session, boundary, ended)
                .then(resolve, reject)
                .finally(() => signal.removeEventListener("abort", stopped))
        })
    }
}

function content(text: string, images: readonly PiImage[]) {
    return images.length > 0 ? [{ type: "text" as const, text }, ...images] : text
}

/** How the turn or run whose last message is `message` ended. */
export function endedBy(message: unknown): QueueEnded {
    const stop = (message as { stopReason?: string } | undefined)?.stopReason
    switch (stop) {
        case "aborted":
            return "aborted"
        case "error":
            return "error"
        case "length":
            return "length"
        default:
            return "normally"
    }
}
