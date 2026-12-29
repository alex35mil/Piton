import * as fs from "node:fs"
import * as path from "node:path"

import { type Static, Type } from "typebox"

import { compile, parse } from "../../../extensions/__lib/schema.js"
import * as Git from "../../../extensions/__lib/git.js"
import { getMcpToolName, mcpResponseValue, requireMcpTool, type McpToolCatalog } from "../../../extensions/__lib/mcp.js"
import * as project from "../../../extensions/__lib/project.js"
import { sessionGates } from "../../../extensions/__lib/agent.js"
import {
    type Delivery,
    type EntityStatus,
    readEntityStatus,
    requireDelivery,
    resolveEntityDirectory,
} from "../__lib/entity.js"
import { assertWorkerArtifactsLinked } from "../__lib/project-config.js"
import type { Read, ReadRequired, Ready, Step, Stop } from "../__lib/steps.js"
import { mergeQueue, takeMergeTurn, type Waiting } from "../__lib/merge-turn.js"
import { AcceptedTargetSchema, checkTarget, type TargetMoved } from "../__lib/target.js"
import { activityWrites, missingLabelFacts } from "../integrations/activity.js"
import { loadIntegrationRoles } from "../integrations/config.js"
import { beginPullRequestCreation, pendingPullRequestCreation } from "../integrations/creation.js"
import { pullRequestListing } from "../integrations/forge/github/find-pull-request.js"
import { renderEntityProviderBody } from "../integrations/publication/provider-body.js"
import { isResourceIdsKind, readCachedResourceIds } from "../integrations/resource-ids/resource-ids.js"
import { EvidenceSchema } from "../integrations/resource-ids/tool.js"
import { recordApproval } from "../__lib/approvals.js"
import { resolveResourceIdsContext, type ProviderEvidence } from "../integrations/resource-ids/operations.js"

// `submit_task`: open the delivery's PR in one step. It saves the PR intent (after the checks the separate tools run:
// a finished final review, no intent already, the forge), renders the body from the completion artifact, and returns
// the push, the create with its record, and In Review with Phase cleared. When shipping follows at once, it first takes
// the turn to merge (`../__lib/merge-turn.ts`), and nothing is saved while the target has commits the branch lacks and
// nobody accepted (`../__lib/target.ts`), so they're taken in before the only push. When it doesn't, the target is
// `ship_task`'s to check: it moves again before then. Without a merge queue every submission checks it. Committing
// stays with the agent and the commit skill, before this call. Called again with the intent saved and no PR recorded,
// it asks for the PRs on the intent's head and target and returns the same create (none), the found PR's record (one
// that matches), or a stop.

export const SubmitTaskSchema = Type.Object(
    {
        entityDir: Type.String({ minLength: 1 }),
        reads: Type.Optional(Type.Unknown({ description: "Each read readRequired asks for, under its `as`" })),
        partTitle: Type.Optional(
            Type.String({
                minLength: 1,
                pattern: "^[^\\r\\n]+$",
                description: "A part's PR title: what this part does",
            }),
        ),
        shipNext: Type.Optional(
            Type.Boolean({ description: "true when the user asked to ship: shipping follows at once" }),
        ),
        acceptedTarget: Type.Optional(AcceptedTargetSchema),
        labels: Type.Optional(Type.Unknown({ description: "Linear: { catalog, applied }, the issue's label facts" })),
    },
    { additionalProperties: false },
)
export const SubmitTaskValidator = compile(SubmitTaskSchema)
const ReadsValidator = compile(
    Type.Object(
        {
            issue: Type.Optional(EvidenceSchema),
            pullRequests: Type.Optional(Type.Array(EvidenceSchema, { minItems: 1 })),
        },
        { additionalProperties: false },
    ),
)

/** `issue` titles a new PR; `pullRequests` holds every page of the PRs on a saved intent's head and target. */
export type SubmitTask = ReadRequired<"issue" | "pullRequests"> | Waiting | TargetMoved | Stop | Ready

/**
 * Whether shipping is already approved: the user asked for it, or it's a parent's umbrella branch, which only completing
 * the parent submits.
 */
function shipApproved(input: Static<typeof SubmitTaskSchema>, delivery: Delivery): boolean {
    switch (delivery.kind) {
        case "umbrella":
            return true
        case "task":
        case "part":
            return input.shipNext ?? false
    }
}

/** What follows a submission: shipping when it's approved, else the ship gate decides whether it waits for "ship it". */
function afterSubmit(input: Static<typeof SubmitTaskSchema>, delivery: Delivery): string {
    return shipApproved(input, delivery)
        ? "Then ship now, without asking again."
        : 'Then call inspect_delivery_gate with ship: on continue, ship now; otherwise stop there: shipping needs "ship it".'
}

/** How the report names a submission the session's gates approved. */
function submittedBy(by: "user" | "session"): string {
    switch (by) {
        case "session":
            return ", and that the session's gates submitted it without asking"
        case "user":
            return ""
    }
}

/** The page size of the PR list a repeat call reads: a shorter page is the last. */
const PULL_REQUEST_PAGE = 100

/** GitHub's answer to a PR create for a branch it hasn't registered yet, right after the push. */
const UNREGISTERED_HEAD = "PullRequest.head (invalid)"

export async function submitTask(
    cwd: string,
    input: Static<typeof SubmitTaskSchema>,
    tools: McpToolCatalog,
): Promise<SubmitTask> {
    const root = project.resolveRootDir(cwd)
    // The PR intent and its IDs must land in the source checkout's artifacts, never a worker's own copy.
    assertWorkerArtifactsLinked(root)
    const directory = resolveEntityDirectory(root, cwd, input.entityDir)
    const status = await readEntityStatus(directory)
    const delivery = requireDelivery(status, "Submission")
    const roles = loadIntegrationRoles(root)
    if (roles.forge.state !== "on")
        return { state: "stop", reason: "the forge is off: the work stays in local commits, and there's no PR to open" }
    const given = input.reads === undefined ? {} : parse(ReadsValidator, input.reads)
    const labels = missingLabelFacts(status, roles, input.labels)
    if (delivery.forge)
        return repeatSubmission(cwd, input, given.pullRequests ?? [], labels, directory, delivery, tools)

    // The PR title comes from a fresh read of the tracker issue, so a retitle since the start is kept. A part takes its
    // own title, and a local Task or a tracker that's off has no issue to read.
    const titled = delivery.kind === "part" || status.tracker.provider === "local" || roles.tracker.state !== "on"
    // Everything the submission needs is asked for together, before any intent is saved.
    const reads = titled || given.issue ? [] : [issueRead(status, roles, tools)]
    const also = [
        ...(delivery.kind === "part" && !input.partTitle
            ? ["partTitle: the part's PR title, saying what this part does"]
            : []),
        ...labels,
    ]
    if (reads.length || also.length) return { state: "readRequired", reads, ...(also.length ? { also } : {}) }

    // Before the board writes, which report In Review to piton's daemon, and before the intent.
    const queue = mergeQueue(root)
    if (!queue || shipApproved(input, delivery) || !(await sessionGates()).ship) {
        const turn = await takeMergeTurn(
            queue,
            { directory, repository: roles.forge.config.repository, target: delivery.target },
            "submit_task",
        )
        switch (turn.state) {
            case "waiting":
                return turn
            case "yours":
                break
        }
        const target = checkTarget(root, {
            branch: delivery.branch,
            target: delivery.target,
            accepted: input.acceptedTarget,
            before: "submission",
        })
        switch (target.state) {
            case "targetMoved":
            case "stop":
                return target
            case "settled":
                break
        }
    }

    const board = await activityWrites(cwd, input.entityDir, "inReview", null, input.labels, tools)
    switch (board.state) {
        case "ready":
            break
        case "readRequired":
        case "stop":
            return board
    }

    const body = await pullRequestBody(cwd, input.entityDir, directory)
    if (body === undefined)
        return { state: "stop", reason: "the completion artifact (result.md or report.md) is missing" }

    let begun
    try {
        begun = await beginPullRequestCreation(
            cwd,
            input.entityDir,
            {
                ...(given.issue ? { evidence: given.issue as ProviderEvidence } : {}),
                ...(input.partTitle ? { partTitle: input.partTitle } : {}),
            },
            tools,
        )
    } catch (error) {
        return { state: "stop", reason: error instanceof Error ? error.message : String(error) }
    }

    const by = await recordApproval(directory, "submit")
    return {
        state: "ready",
        next: [pushStep(input.entityDir, delivery), createStep(input.entityDir, begun.mutation, body), ...board.next],
        then: `Report the PR in one line with its URL${begun.title.state === "updated" ? ", and that its title follows the issue's new title" : ""}${submittedBy(by)}. ${afterSubmit(input, delivery)}${input.acceptedTarget ? ` Pass ship_task the same acceptedTarget, ${input.acceptedTarget}.` : ""}`,
    }
}

/**
 * A call with the PR intent already saved: a repeat before the create ran, or after its outcome was lost. Complete
 * pages of the PRs on the intent's head and target decide: none proves the create never ran, so the same create
 * follows; one open PR that matches every rule is recorded; anything else stops for the user. `labels` names the label
 * facts still missing, asked for with the pages.
 */
async function repeatSubmission(
    cwd: string,
    input: Static<typeof SubmitTaskSchema>,
    pages: ProviderEvidence[],
    labels: string[],
    directory: string,
    delivery: Delivery,
    tools: McpToolCatalog,
): Promise<SubmitTask> {
    const context = await resolveResourceIdsContext(cwd, input.entityDir, "github-pull-request")
    if (context.scope.kind !== "github-pull-request") throw new Error("unreachable: the PR intent is saved")
    const scope = context.scope
    const recorded = await readCachedResourceIds(context.directory, scope)
    if (recorded && isResourceIdsKind(recorded, "github-pull-request"))
        return {
            state: "stop",
            reason: `the Task's PR is already recorded: ${recorded.value.url}. When it merged and the work goes on (its issue reopened), call reopen_task_in_parts with its pull_request_read get and ship the rest as the next part`,
        }

    const listed = pages.flatMap((page, index) => {
        // Each page is the list this step asks for: the intent's head and target, every state, in order.
        requireMcpTool(page.tool, scope.mcpServer, "list_pull_requests", tools, "PR list evidence")
        const args = page.arguments
        if (
            args.owner !== scope.repository.owner ||
            args.repo !== scope.repository.repo ||
            args.head !== `${scope.repository.owner}:${scope.head}` ||
            args.base !== scope.target ||
            args.state !== "all" ||
            args.perPage !== PULL_REQUEST_PAGE ||
            args.page !== index + 1
        )
            throw new Error("a PR list page isn't the read submit_task asked for: pass the reads exactly as returned")
        const value = mcpResponseValue(page.response)
        if (!Array.isArray(value)) throw new Error("a list_pull_requests page must be a list")
        return value as Record<string, unknown>[]
    })
    const lastFull =
        pages.length > 0 && (mcpResponseValue(pages.at(-1)!.response) as unknown[]).length === PULL_REQUEST_PAGE
    const reads: Read<"pullRequests">[] =
        pages.length === 0 || lastFull
            ? [
                  {
                      tool: getMcpToolName(scope.mcpServer, "list_pull_requests", tools),
                      arguments: {
                          ...scope.repository,
                          head: `${scope.repository.owner}:${scope.head}`,
                          base: scope.target,
                          state: "all",
                          perPage: PULL_REQUEST_PAGE,
                          page: pages.length + 1,
                      },
                      as: "pullRequests",
                      list: true,
                  },
              ]
            : []
    if (reads.length || labels.length)
        return { state: "readRequired", reads, ...(labels.length ? { also: labels } : {}) }

    const board = await activityWrites(cwd, input.entityDir, "inReview", null, input.labels, tools)
    switch (board.state) {
        case "ready":
            break
        case "readRequired":
        case "stop":
            return board
    }
    const listing = pullRequestListing(scope, listed, Git.run(cwd, ["rev-parse", `refs/heads/${scope.head}`]))
    switch (listing.state) {
        case "absent": {
            const body = await pullRequestBody(cwd, input.entityDir, directory)
            if (body === undefined)
                return { state: "stop", reason: "the completion artifact (result.md or report.md) is missing" }
            const create = await pendingPullRequestCreation(cwd, input.entityDir, tools)
            return {
                state: "ready",
                next: [pushStep(input.entityDir, delivery), createStep(input.entityDir, create, body), ...board.next],
                then: `No PR was opened yet, so this is the same create. Report the PR in one line with its URL. ${afterSubmit(input, delivery)}`,
            }
        }
        case "found":
            return {
                state: "ready",
                next: [
                    {
                        tool: getMcpToolName(scope.mcpServer, "pull_request_read", tools),
                        arguments: { method: "get", ...scope.repository, pullNumber: listing.pullRequest.number },
                        record: { tool: "record_resource_ids", arguments: { entityDir: input.entityDir } },
                    },
                    ...board.next,
                ],
                then: `The PR was already open: report it in one line, ${listing.pullRequest.url}. ${afterSubmit(input, delivery)}`,
            }
        case "conflict":
            return {
                state: "stop",
                reason: `the branch already has PRs that aren't this one's open PR, so creating again could duplicate it. Ask the user which to use: ${listing.pullRequests
                    .map(
                        (found) =>
                            `${found.url} (${found.state}${found.mismatches.length ? `; differs in ${found.mismatches.join(", ")}` : ""})`,
                    )
                    .join("; ")}`,
            }
    }
}

/** The PR body, rendered from the completion artifact; undefined when there's none yet. */
async function pullRequestBody(cwd: string, entityDir: string, directory: string): Promise<string | undefined> {
    const artifact = ["result.md", "report.md"]
        .map((name) => path.join(directory, name))
        .find((file) => fs.existsSync(file))
    if (!artifact) return undefined
    return renderEntityProviderBody(cwd, {
        entityDir,
        destination: "pullRequest",
        source: fs.readFileSync(artifact, "utf8"),
    })
}

function pushStep(entityDir: string, delivery: Delivery): Step {
    return delivery.kind === "umbrella"
        ? { tool: "push_umbrella_branch", arguments: { parentDir: entityDir } }
        : { tool: "bash", arguments: { command: `git push origin ${delivery.branch}` } }
}

function createStep(
    entityDir: string,
    mutation: { tool: string; arguments: Record<string, unknown> },
    body: string,
): Step {
    return {
        tool: mutation.tool,
        arguments: { ...mutation.arguments, body },
        record: { tool: "record_resource_creation", arguments: { entityDir } },
        retry: { when: UNREGISTERED_HEAD, attempts: 3 },
    }
}

function issueRead(status: EntityStatus, roles: ReturnType<typeof loadIntegrationRoles>, tools: McpToolCatalog) {
    const record = status.tracker
    if (roles.tracker.state !== "on") throw new Error("unreachable: the tracker is on")
    const server = roles.tracker.config.mcpServer
    const resolve = (operation: string) => getMcpToolName(server, operation, tools)
    switch (record.provider) {
        case "github":
            return {
                tool: resolve("issue_read"),
                arguments: { method: "get", ...record.repository, issue_number: record.external.issueNumber },
                as: "issue" as const,
            }
        case "linear":
            switch (record.resource) {
                case "issue":
                    return {
                        tool: resolve("get_issue"),
                        arguments: { id: record.external.issueId },
                        as: "issue" as const,
                    }
                case "project":
                    return {
                        tool: resolve("get_project"),
                        arguments: { query: record.external.projectId },
                        as: "issue" as const,
                    }
            }
            break
        case "local":
            break
    }
    throw new Error("unreachable: a local Task has no issue to read")
}
