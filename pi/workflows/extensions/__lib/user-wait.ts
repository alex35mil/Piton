import { channel, openUserRequest, withdrawUserRequest } from "../../../extensions/__lib/agent.js"

// Where the work waits for the user's approval, the step that finds out tells piton's daemon, so the user's devices say
// so when the run ends ("Notifications" in docs/design.md). A step that goes on takes it back: one message can approve
// more than the next gate ("ship it" submits and ships in one run). It's only a notice: a daemon that can't be told
// never fails the step.

/**
 * What the work waits for. `complete` and `completeUmbrella` are an Epic's or a parent Task's `ship` gate, once all its
 * Tasks are closed: with nothing to merge, or with its umbrella branch.
 */
export type UserWait = "plan" | "submit" | "ship" | "complete" | "completeUmbrella"

const HEADLINES: Record<UserWait, string> = {
    plan: "The plan is ready",
    submit: "Ready to submit: commit, push, and open the pull request",
    ship: "Ready to ship: merge the pull request",
    complete: "Every Task is closed: ready to complete",
    completeUmbrella: "Every Task is closed: ready to complete, merging its branch",
}

/** How long a step waits on the daemon for a notice. */
const TIMEOUT_MS = 2000

/** Tells the daemon; replaced in tests. */
export type WaitReporter = (wait: UserWait | undefined) => Promise<void>

async function report(wait: UserWait | undefined): Promise<void> {
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return
        case "session": {
            const signal = AbortSignal.timeout(TIMEOUT_MS)
            if (wait === undefined) return withdrawUserRequest(session, signal)
            return openUserRequest(session, { reason: "approval", headline: HEADLINES[wait] }, signal)
        }
    }
}

let reporter: WaitReporter = report

/** Replaces the daemon with a test's; `undefined` restores it. */
export function setWaitReporter(replacement: WaitReporter | undefined): void {
    reporter = replacement ?? report
}

/** The work waits for the user's approval of `wait`. */
export async function waitForUser(wait: UserWait): Promise<void> {
    await reporter(wait).catch(() => undefined)
}

/** The work goes on: it waits for nothing. */
export async function goOn(): Promise<void> {
    await reporter(undefined).catch(() => undefined)
}
