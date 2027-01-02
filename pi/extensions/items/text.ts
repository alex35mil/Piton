/** An answer about items as the model reads it. Scripts get the answer itself. */

import { DEFAULT_MAX_BYTES, formatSize, truncateHead } from "@earendil-works/pi-coding-agent"

import { type Blocker, type Changed, type Commented, type Found, type Item, type Listed, NOT_SET } from "./answers.js"

/** What blocks an item, by the name `remove_blocked_by` takes; something in another project has none. */
function blockerText(blocker: Blocker): string {
    switch (blocker.kind) {
        case "item":
            return `${blocker.item} (${blocker.hold})`
        case "issue":
            return `${blocker.issue} (${blocker.hold})`
        case "another_project":
            return `something in another project (${blocker.hold})`
    }
}

function authorText(by: Item["comments"][number]["by"]): string {
    switch (by.kind) {
        case "user":
            return "the user"
        case "agent":
            return "an agent"
        case "person":
            return `${by.name}, on the tracker`
    }
}

/** `P-12 Fix login: bugfix, todo, High, under P-3, waits`. */
function line(item: Listed): string {
    const facts = [
        item.kind,
        item.state,
        ...(item.priority === NOT_SET ? [] : [item.priority]),
        ...(item.parent === NOT_SET ? [] : [`under ${item.parent}`]),
        ...(item.waits ? ["waits"] : []),
    ]
    return `${item.item} ${item.title}: ${facts.join(", ")}`
}

export function foundText({ items, more }: Found): string {
    const rest =
        more === 0
            ? []
            : [`${more === null ? "There may be more" : `${more} more`}: narrow it with query, states, or parent.`]
    if (items.length === 0) return "No items match."
    return [...items.map(line), ...rest].join("\n")
}

function missingText(item: Changed): string[] {
    return item.missing_labels.map(
        ({ group, one, labels }) =>
            `It has no label of the group ${group} yet: add ${one ? "one" : "one or more"} of ${labels.join(", ")}.`,
    )
}

function factLines(item: Changed): string[] {
    return [
        line(item),
        ...(item.labels.length ? [`Labels: ${item.labels.join(", ")}`] : []),
        ...(item.blocked_by.length ? [`Blocked by: ${item.blocked_by.map(blockerText).join(", ")}`] : []),
        ...missingText(item),
        ...(item.version === undefined ? [] : [`Version: ${item.version}`]),
    ]
}

/** What an item is after a change: `done` says what was done. */
export function changedText(done: string, item: Changed): string {
    return `${done} ${factLines(item).join("\n")}`
}

export function commentedText(done: string, { item, comment, version }: Commented): string {
    return `${done} comment ${comment} on ${item}. Version: ${version}`
}

/** The whole item, its comments last, so a long one loses its newest comments and not its text. */
export function itemText(item: Item): string {
    const attempts = item.attempts.flatMap((attempt) => [
        `Attempt ${attempt.attempt}: ${attempt.stage}, files in ${attempt.folder}`,
        ...attempt.documents.map((path) => `- ${path}`),
    ])
    const comments = item.comments.flatMap((comment) => [
        "",
        `Comment ${comment.comment}, by ${authorText(comment.by)} (version ${comment.version}):`,
        comment.text,
    ])
    const text = [
        ...factLines(item),
        ...attempts,
        ...(item.subtasks.length
            ? ["Under it:", ...item.subtasks.map((task) => `- ${task.item} ${task.title}: ${task.state}`)]
            : []),
        "",
        item.text || "(no text)",
        ...comments,
    ].join("\n")
    const shown = truncateHead(text)
    return shown.truncated
        ? `${shown.content}\n\n[Cut at ${formatSize(DEFAULT_MAX_BYTES)}: a codemode script gets all of it.]`
        : text
}
