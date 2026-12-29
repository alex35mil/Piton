import * as path from "node:path"

import {
    askMergeTurn,
    channel,
    leaveMergeQueue,
    type MergeTurn,
    type MergeTurnAskedBy,
    type MergeTurnRequest,
} from "../../../extensions/__lib/agent.js"
import { resolveSettings, section } from "../../../extensions/__lib/settings.js"

// An agent's turn to merge into a branch others ship into too. Piton's daemon keeps the line (`cli/src/merge_queue/`)
// and wakes whoever is next; a step asks for the turn before it looks at the target (`target.ts`), so nobody checks
// against a target that's about to move. A turn approves nothing: the gates and the user do.

/** The delivery that asks: its entity's directory, and the branch it merges into. */
export interface MergingDelivery {
    directory: string
    repository: { owner: string; repo: string }
    target: string
}

/** Others are ahead: nothing to check yet, and the run ends. */
export interface Waiting {
    state: "waiting"
    target: string
    ahead: number
    /** The agent that has the turn. */
    first: string
    then: string
}

/** The daemon's line, as the steps use it. */
export interface MergeQueue {
    ask(request: MergeTurnRequest): Promise<MergeTurn>
    /** Whether it was in line. */
    leave(directory: string): Promise<boolean>
}

let queueOverride: MergeQueue | undefined

/** Replaces the daemon's queue with a test's; `undefined` restores it. */
export function setMergeQueue(queue: MergeQueue | undefined): void {
    queueOverride = queue
}

/**
 * The queue this project's agents use; none when `[workflows] merge_queue = false` turned it off, or outside a session,
 * where no daemon keeps one.
 */
export function mergeQueue(cwd: string): MergeQueue | undefined {
    const workflows = section(resolveSettings(cwd).workflows)
    switch (workflows.state) {
        case "off":
            return undefined
        case "on":
            if (!workflows.merge_queue) return undefined
    }
    if (queueOverride) return queueOverride
    const session = channel()
    switch (session.kind) {
        case "noSession":
            return undefined
        case "session":
            return {
                ask: (request) => askMergeTurn(session, request),
                leave: (directory) => leaveMergeQueue(session, directory),
            }
    }
}

/**
 * Asks for the turn to merge `delivery`: joins the line, or keeps the place it has. `yours` with no queue too: nobody
 * is waited for. Rejects when the daemon can't be asked, so nothing merges past the line.
 */
export async function takeMergeTurn(
    queue: MergeQueue | undefined,
    delivery: MergingDelivery,
    askedBy: MergeTurnAskedBy,
): Promise<{ state: "yours" } | Waiting> {
    if (!queue) return { state: "yours" }
    const turn = await queue.ask({
        directory: path.resolve(delivery.directory),
        repository: `${delivery.repository.owner}/${delivery.repository.repo}`,
        target: delivery.target,
        asked_by: askedBy,
    })
    switch (turn.state) {
        case "yours":
            return turn
        case "waiting":
            return {
                state: "waiting",
                target: delivery.target,
                ahead: turn.ahead,
                first: turn.first,
                then: `Others ship into ${delivery.target} first. Don't take it in, run checks, or poll. Say in one line that this waits its turn, with how many are ahead and who has the turn, and end the run. Piton sends a notice when it's the turn: then call ${askedBy} again; the approval to ship still holds. When the user says not to ship after all, call leave_merge_queue.`,
            }
    }
}

/**
 * The delivery merged: the turn goes to the next. The merge stands whatever comes of it, and the turn also passes on
 * when the run ends, so a daemon that can't be told fails nothing.
 */
export async function releaseMergeTurn(queue: MergeQueue | undefined, directory: string): Promise<void> {
    await queue?.leave(path.resolve(directory)).catch(() => undefined)
}
