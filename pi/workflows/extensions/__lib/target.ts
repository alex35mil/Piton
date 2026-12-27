import { Type } from "typebox"

import * as Git from "../../../extensions/__lib/git.js"
import { fetchBranch } from "./branch.js"
import type { Stop } from "./steps.js"

// How a delivered branch stands against its target right before its first push (#1008) and before its merge (#1002).
// GitHub reports only textual conflicts and pins only the PR's head, so a target that gained commits the branch was
// never checked with can break on the merge. Which checks the new commits can affect is the agent's judgment: only it knows what a project's checks read.

export const AcceptedTargetSchema = Type.String({
    pattern: "^[a-f0-9]{40,64}$",
    description:
        "After targetMoved: its commit, when none of the required checks reads a changed file, or the user chose to go on without them",
})

/** What waits for the check: the push that opens the PR, or the PR's merge. */
export type TargetCheckpoint = "submission" | "merge"

/** The target has commits the branch lacks: the agent takes them in, or accepts them, before going on. */
export interface TargetMoved {
    state: "targetMoved"
    target: string
    commit: string
    /** The commits the branch lacks, newest first, and the files they changed. */
    commits: Listing
    files: Listing
    then: string
}

/** A list cut to a readable length; `omitted` is how many entries it leaves out. */
interface Listing {
    list: string[]
    omitted?: number
}

export type TargetCheck = { state: "settled" } | TargetMoved | Stop

const MAX_COMMITS = 50
const MAX_FILES = 200
/** How many merges of the target in a row a branch may end in before the user decides about another. */
const MAX_ROUNDS = 3

/** Fetches the target from `origin` and compares the local branch with it; `accepted` is a target commit to go on over. */
export function checkTarget(
    root: string,
    {
        branch,
        target,
        accepted,
        before,
    }: { branch: string; target: string; accepted?: string; before: TargetCheckpoint },
): TargetCheck {
    const commit = fetchBranch(root, target)
    if (!commit) return { state: "stop", reason: `origin has no branch ${target}, the PR's target` }
    const head = `refs/heads/${branch}`
    if (accepted === commit || Git.succeeds(root, ["merge-base", "--is-ancestor", commit, head]))
        return { state: "settled" }
    if (roundsTaken(root, head, commit) >= MAX_ROUNDS)
        return {
            state: "stop",
            reason: `${target} moved again, to ${commit}, after ${branch} took it in ${MAX_ROUNDS} times in a row. Ask the user: take it in and rerun the checks once more, or go on as it is, by calling again with acceptedTarget ${commit}`,
        }
    return {
        state: "targetMoved",
        target,
        commit,
        commits: listing(Git.run(root, ["log", "--format=%h %s", `${head}..${commit}`]).split("\n"), MAX_COMMITS),
        files: listing(
            Git.run(root, ["diff", "--name-only", "--no-renames", "-z", `${head}...${commit}`]).split("\0"),
            MAX_FILES,
        ),
        then: `${held(before)}: ${target} has commits ${branch} was never checked with. A plan or Project Policy check counts when it reads, builds, or runs one of the changed files; when unsure, it counts. When any counts: read conflict resolution (references/deliverable/conflicts.md), take ${target} in, rerun the checks that count, ${goOn(before)} When none counts: call again with acceptedTarget ${commit}, and say so in one line.`,
    }
}

function held(before: TargetCheckpoint): string {
    switch (before) {
        case "submission":
            return "Nothing is pushed yet"
        case "merge":
            return "Nothing is merged yet"
    }
}

/** What follows the rerun checks. */
function goOn(before: TargetCheckpoint): string {
    switch (before) {
        case "submission":
            return "update the completion artifact's verification, and call again with the same inputs. Don't push: submission does."
        case "merge":
            return "push, and call again with a fresh PR read. The request to ship covers the new head, and a merge without conflicts gets no PR comment."
    }
}

/**
 * How many times in a row the branch just took its target in: the merges of the target it ends in. Any other commit,
 * such as a fix a check asked for, ends the count.
 */
function roundsTaken(root: string, head: string, target: string): number {
    const own = Git.run(root, ["rev-list", "--first-parent", "--parents", head, "--not", target]).split("\n")
    const other = own.findIndex((line) => {
        const [, , merged, ...more] = line.split(" ")
        return !merged || more.length > 0 || !Git.succeeds(root, ["merge-base", "--is-ancestor", merged, target])
    })
    return other === -1 ? own.length : other
}

function listing(entries: string[], max: number): Listing {
    const all = entries.filter(Boolean)
    return { list: all.slice(0, max), ...(all.length > max ? { omitted: all.length - max } : {}) }
}
