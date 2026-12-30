import * as cp from "node:child_process"
import * as path from "node:path"

import { readEntityStatus } from "../workflows/extensions/__lib/entity.ts"
import { planAcceptance } from "../workflows/extensions/__lib/plan-tasks.ts"
import { writeEntityStatus } from "./fake-daemon.ts"

/** Records an Epic's relation and Task list in `source` as accepted, as accept_plan_tasks leaves it. */
export async function acceptTaskList(epicDirectory: string, source: string): Promise<void> {
    const status = await readEntityStatus(epicDirectory)
    if (status.entity !== "epic") throw new Error(`not an Epic: ${epicDirectory}`)
    await writeEntityStatus(epicDirectory, { ...status, accepted: planAcceptance(source, "epic") })
}

/**
 * Gives an Epic the umbrella branch accepting an umbrella plan would: `git branch <name> <base>`, recorded with it,
 * with its plan's `**Branch relation:**` and `**Umbrella branch:**` lines for `source` to carry.
 */
export async function umbrellaEpic(
    root: string,
    epicDirectory: string,
    name = `${path.basename(epicDirectory)}`,
): Promise<string> {
    const status = await readEntityStatus(epicDirectory)
    if (status.entity !== "epic") throw new Error(`not an Epic: ${epicDirectory}`)
    cp.execFileSync("git", ["branch", name, status.base], { cwd: root })
    await writeEntityStatus(epicDirectory, { ...status, umbrella: { name } })
    return `**Branch relation:** \`umbrella\`\n**Umbrella branch:** \`${name}\`\n`
}

const label = (name: string) => ({ name, color: "#8250DF", description: "" })

export const kindLabelNames = {
    epic: "Kind: Epic",
    feature: "Kind: Feature",
    bugfix: "Kind: Bugfix",
    research: "Kind: Research",
    refactor: "Kind: Refactor",
    audit: "Kind: Audit",
    chore: "Kind: Chore",
}

/** The `kind` group with one label per workflow kind, named from `names`. */
export function kindGroup(names: Record<keyof typeof kindLabelNames, string> = kindLabelNames) {
    return {
        appliesTo: ["epic", "deliverable"] as ("epic" | "deliverable")[],
        cardinality: "exactlyOne" as const,
        values: Object.fromEntries(Object.entries(names).map(([key, name]) => [key, label(name)])),
    }
}

export function kindLabels(names?: Record<keyof typeof kindLabelNames, string>) {
    return { groups: { kind: kindGroup(names) } }
}

/** The Linear `kind` group: Deliverables only, since a Linear Epic is a Project. */
export function linearKindGroup(scope: "workspace" | "team" = "workspace") {
    const { epic: _epic, ...values } = kindGroup().values
    return {
        appliesTo: ["deliverable"] as ("epic" | "deliverable")[],
        cardinality: "exactlyOne" as const,
        values,
        scope,
    }
}

const statuses = {
    backlog: "Backlog",
    todo: "Todo",
    inProgress: "In Progress",
    inReview: "In Review",
    done: "Done",
    canceled: "Canceled",
}

// A minimal valid tracker for fixtures that only exercise the forge. It's a Linear
// tracker, so incoming-PR work sees no GitHub Project board.
export function minimalTracker() {
    return {
        provider: "linear" as const,
        mcpServer: "linear",
        team: "Engineering",
        statuses: { issues: { ...statuses }, projects: { ...statuses } },
    }
}
