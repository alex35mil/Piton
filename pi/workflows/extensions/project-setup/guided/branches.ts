/** Branch names: the row every setup sheet has, and what it's saved as. */

import type { Option, Setting } from "../../../../extensions/__lib/form.js"
import { resolveSettings, section } from "../../../../extensions/__lib/settings.js"
import { type Answers, row } from "./asking.js"
import type { Branches } from "./progress.js"

/** The format and the username the project has now, from any level of its configuration. */
export function currentBranches(cwd: string): Partial<Branches> {
    try {
        return section(resolveSettings(cwd)["workflows.branches"])
    } catch {
        return {}
    }
}

/** The row, as examples of a name. The username is asked only when no configuration has one. */
export function branchRow(cwd: string, chosen: Branches | undefined, tracker: "github" | "linear" | "none"): Setting {
    const now = currentBranches(cwd)
    const example = tracker === "linear" ? "eng-12-fix-login" : "12-fix-login"
    const username = chosen?.username ?? now.username
    const options: Option[] = [
        ...(tracker === "linear"
            ? [{ id: "tracker", label: "Linear’s own", description: "The branch name Linear gives an issue" }]
            : []),
        { id: "identifier-title", label: example },
        {
            id: "username/identifier-title",
            label: `${username ?? "you"}/${example}`,
            ...(username
                ? {}
                : {
                      reveals: {
                          fields: [{ id: "username", label: "Your name in branches", kind: "text", required: true }],
                      },
                  }),
        },
    ]
    const wanted = chosen?.format ?? now.format
    const first = options.some((option) => option.id === wanted) ? wanted : options[0].id
    return row("branches", "Branch names", options, first)
}

/** What the row says. The username is kept only when it was asked: it's saved as the user's own setting. */
export function readBranches(answers: Answers, chosen: Branches | undefined): Branches {
    const format = answers.option("setup", "branches") as Branches["format"]
    const username = answers.text("username") ?? (format.startsWith("username") ? chosen?.username : undefined)
    return { format, ...(username ? { username } : {}) }
}

/** Why a username can't be part of a branch's name. */
export function usernameProblem(branches: Branches): string[] {
    return branches.username && !/^[^\s/]+$/.test(branches.username)
        ? [`“${branches.username}” can’t start a branch name: leave out spaces and slashes.`]
        : []
}
