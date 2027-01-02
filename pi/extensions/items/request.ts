/**
 * The `item` request on the channel to piton's daemon (`cli/src/agent/items.rs`): one operation for each tool. The daemon
 * looks up every name in the session's own project and answers from what Piton keeps, at once.
 */

import { send, type SessionChannel } from "../__lib/agent.js"
import type { Changed, Commented, Found, Item, KINDS, STAGES, STATES, TASK_KINDS } from "./answers.js"
type State = (typeof STATES)[number]
type Stage = (typeof STAGES)[number]

/** What each operation takes. */
export interface ItemOps {
    find: { query?: string; states?: State[]; parent?: string }
    read: { item: string }
    create: {
        title: string
        kind: (typeof KINDS)[number]
        text?: string
        users_own_words?: boolean
        state?: "backlog" | "todo"
        priority?: string
        parent?: string
        labels?: string[]
        blocked_by?: string[]
        on_users_word?: boolean
    }
    change: {
        item: string
        version?: string
        title?: string
        text?: string
        users_own_words?: boolean
        kind?: (typeof TASK_KINDS)[number]
        state?: State
        priority?: string
        parent?: string
        add_labels?: string[]
        remove_labels?: string[]
        add_blocked_by?: string[]
        remove_blocked_by?: string[]
        place?: { side: "above" | "below"; item: string }
        on_users_word?: boolean
    }
    comment: { item: string; text: string; users_own_words?: boolean }
    edit_comment: { item: string; comment: number; version: string; text: string; users_own_words?: boolean }
    stage: { item: string; attempt?: number; stage: Stage }
    waive: { item: string; on_users_word: boolean }
}

/** What each operation answers. */
export interface ItemAnswers {
    find: Found
    read: Item
    create: Changed
    change: Changed
    comment: Commented
    edit_comment: Commented
    stage: Changed
    waive: Changed
}

export type ItemOp = keyof ItemOps

type ItemLine = { type: "item_answer"; answer: unknown } | { type: "item_refused"; message: string }

/** Asks the daemon; a refusal rejects with its words, which say what to do next. Replaceable in tests. */
export type AskItems = <Op extends ItemOp>(op: Op, input: ItemOps[Op], signal?: AbortSignal) => Promise<ItemAnswers[Op]>

/** Asks through a session's channel. */
export function askItems(session: SessionChannel): AskItems {
    return <Op extends ItemOp>(op: Op, input: ItemOps[Op], signal?: AbortSignal) =>
        send<ItemLine, ItemAnswers[Op]>(
            session,
            { type: "item", op: { action: op, ...input } },
            (line) => {
                switch (line.type) {
                    case "item_answer":
                        return { done: line.answer as ItemAnswers[Op] }
                    case "item_refused":
                        throw new Error(line.message)
                }
            },
            signal,
        )
}
