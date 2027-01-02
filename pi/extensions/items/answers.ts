/**
 * What piton's daemon answers about items (`cli/src/agent/items/answer.rs`): the schemas the tools declare for what they
 * return, and their types. The words in an answer are the ones the tools take.
 */

import { type Static, Type } from "typebox"

/** What a Task is. */
export const TASK_KINDS = ["feature", "bugfix", "refactor", "chore", "research", "audit"] as const
/** What an agent can make. */
export const KINDS = ["epic", ...TASK_KINDS] as const
export const STATES = ["backlog", "todo", "in_progress", "done", "canceled"] as const
/** Where live work can be moved. */
export const STAGES = ["planning", "implementing", "ready"] as const
/** No Priority, or no parent. */
export const NOT_SET = "not set"

const choice = <const T extends readonly string[]>(values: T, description?: string) =>
    Type.Enum([...values] as T[number][], { type: "string", ...(description ? { description } : {}) })

const State = choice(STATES)
const Kind = choice([...KINDS, "task", "review"] as const, "`task`: nobody said yet which kind of Task it is")

const ListedSchema = Type.Object({
    item: Type.String({ description: "P-12" }),
    title: Type.String(),
    kind: Kind,
    state: State,
    priority: Type.String({ description: `A name, or "${NOT_SET}"` }),
    parent: Type.String({ description: `P-3, or "${NOT_SET}"` }),
    waits: Type.Boolean({ description: "Something that isn't finished blocks it" }),
})

const hold = choice(
    ["waits", "waived", "finished"] as const,
    "waits: the item waits for it. waived: the user said to go on",
)

const BlockerSchema = Type.Union([
    Type.Object({ kind: Type.Literal("item"), item: Type.String(), hold }),
    Type.Object({ kind: Type.Literal("issue"), issue: Type.String(), hold }),
    Type.Object({ kind: Type.Literal("another_project"), hold }),
])

/** An item without its words. */
const facts = {
    ...ListedSchema.properties,
    labels: Type.Array(Type.String()),
    blocked_by: Type.Array(BlockerSchema),
    missing_labels: Type.Array(
        Type.Object({
            group: Type.String(),
            one: Type.Boolean({ description: "It takes only one of them" }),
            labels: Type.Array(Type.String()),
        }),
        { description: "Label groups the project asks for that it has none of" },
    ),
}

export const FoundSchema = Type.Object({
    items: Type.Array(ListedSchema),
    more: Type.Union([Type.Integer(), Type.Null()], {
        description: "How many more there are; null: perhaps some, not counted",
    }),
})

export const ChangedSchema = Type.Object({
    ...facts,
    version: Type.Optional(
        Type.String({
            description: "Of the title and text, only when this call wrote one of them: else read the item",
        }),
    ),
})

export const ItemSchema = Type.Object({
    ...facts,
    version: Type.String({ description: "Of its title and text" }),
    text: Type.String(),
    subtasks: Type.Array(Type.Object({ item: Type.String(), title: Type.String(), state: State })),
    comments: Type.Array(
        Type.Object({
            comment: Type.Integer({ description: "Its place on the item, 1 the oldest" }),
            by: Type.Union([
                Type.Object({ kind: Type.Literal("user") }),
                Type.Object({ kind: Type.Literal("agent") }),
                Type.Object({ kind: Type.Literal("person"), name: Type.String() }),
            ]),
            text: Type.String(),
            version: Type.String(),
        }),
    ),
    attempts: Type.Array(
        Type.Object({
            attempt: Type.Integer(),
            stage: choice([...STAGES, "kept", "dropped"] as const),
            folder: Type.String({ description: "Its work folder, relative to the checkout" }),
            documents: Type.Array(Type.String(), { description: "Paths in the folder, as last saved" }),
        }),
    ),
})

export const CommentedSchema = Type.Object({
    item: Type.String(),
    comment: Type.Integer(),
    version: Type.String(),
})

export type Listed = Static<typeof ListedSchema>
export type Blocker = Static<typeof BlockerSchema>
export type Found = Static<typeof FoundSchema>
export type Changed = Static<typeof ChangedSchema>
export type Item = Static<typeof ItemSchema>
export type Commented = Static<typeof CommentedSchema>
