import { channel, tellUser, type UserNews } from "../../../extensions/__lib/agent.js"
import type { EntityStatus } from "./entity.js"

// An Epic's or a parent Task's work usually ends in a run one of its Tasks' messages started, which notifies no one by
// itself. So the step that finishes it tells piton's daemon, and the user's devices say so when the run ends
// ("Notifications" in docs/design.md). It's only a notice: a daemon that can't be told never fails the step.

/** How long a step waits on the daemon for a notice. */
const TIMEOUT_MS = 2000

/** Tells the daemon; replaced in tests. */
export type NewsReporter = (news: UserNews) => Promise<void>

async function report(news: UserNews): Promise<void> {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session":
            return tellUser(session, news, AbortSignal.timeout(TIMEOUT_MS))
    }
}

let reporter: NewsReporter = report

/** Replaces the daemon with a test's; `undefined` restores it. */
export function setNewsReporter(replacement: NewsReporter | undefined): void {
    reporter = replacement ?? report
}

/** The whole of `entity`'s work is Done. A Task with no Tasks of its own isn't news: its shipping is told already. */
export async function tellFinished(entity: EntityStatus["entity"]): Promise<void> {
    const headline = finished(entity)
    if (headline === undefined) return
    await reporter({ headline }).catch(() => undefined)
}

function finished(entity: EntityStatus["entity"]): string | undefined {
    switch (entity) {
        case "epic":
            return "The Epic is finished"
        case "parentTask":
            return "The Task is finished, with all its subtasks"
        case "task":
            return undefined
    }
}
