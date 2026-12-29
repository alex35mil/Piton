import * as fs from "node:fs"
import * as path from "node:path"

import { type Static, Type } from "typebox"

import { compile, parse } from "../../../../extensions/__lib/schema.js"
import type { McpToolCatalog } from "../../../../extensions/__lib/mcp.js"
import * as project from "../../../../extensions/__lib/project.js"
import { type EntityStatus, readEntityStatus, resolveEntityDirectory } from "../../__lib/entity.js"
import type { Read, ReadRequired, Ready, Step, Stop } from "../../__lib/steps.js"
import { getMcpToolName, mcpResponsePayload } from "../../../../extensions/__lib/mcp.js"
import { loadIntegrationRoles } from "../config.js"
import { sessionGates } from "../../../../extensions/__lib/agent.js"
import {
    decideGate,
    type GateOutcome,
    gateInstruction,
    linearGateLabels,
    planGate,
    planGateConfigured,
} from "../gate.js"
import type { GitHubApiOptions } from "../github/api.js"
import { LinearLabelInputSchema } from "../labels/selection.js"
import { requireProviderCall } from "../provider-evidence.js"
import { requireTrackerItem, trackerPlanPublication } from "../records.js"
import { recordPlanPassed } from "../../__lib/approvals.js"
import { EvidenceSchema } from "../resource-ids/tool.js"
import { publishedPlanLookups } from "./published-plan.js"
import { trackerPublication } from "./tracker-publication.js"

// `publish_plan`: publish the entity's current plan in one step. It reads the plan file itself, and returns the
// create or update with the record call that must follow it, so a prepared publication is never left unposted (#411).
// Pending state, tokens, notes, and recovery stay with the publication operation it wraps. Called again before its
// create ran (a first publication or a plan-update note left pending), it asks for the reads that show whether the
// create landed, and returns the same create, nothing to run, or a stop: the provider's state decides, never the call.

export const PublishPlanSchema = Type.Object(
    {
        entityDir: Type.String({ minLength: 1 }),
        summary: Type.Optional(
            Type.String({
                minLength: 1,
                description: "For a published plan that changed: the one-line plan-update note",
            }),
        ),
        reads: Type.Optional(Type.Unknown({ description: "Every read readRequired asks for, under its `as`" })),
        labels: Type.Optional(Type.Unknown({ description: "Linear: { catalog, applied }, the issue's label facts" })),
    },
    { additionalProperties: false },
)
export const PublishPlanValidator = compile(PublishPlanSchema)
const ReadsValidator = compile(
    Type.Object(
        {
            published: Type.Optional(Type.Array(EvidenceSchema, { minItems: 1 })),
            labels: Type.Optional(EvidenceSchema),
        },
        { additionalProperties: false },
    ),
)
const LinearLabelsValidator = compile(LinearLabelInputSchema)

/**
 * Every read of the published plan (comment pages, or the Linear document and its parent) goes under `published`; a
 * Task's first publication in a project with a plan gate also reads the issue under `labels`.
 */
export type PublishPlan = ReadRequired<"published" | "labels"> | Stop | Ready<{ gate: GateOutcome } | undefined>

/** What a first publication's reply says after it, with the plan gate for a Task. */
function firstThen(status: EntityStatus, gate: GateOutcome | undefined): string {
    return sentences(
        "Report the publication in one line, with its URL. When the record reports a failed pin, say so in that line and never retry it.",
        retitleOffer(status),
        gate && planGateThen(gate),
    )
}

/**
 * What a Task's published plan says about its issue's title, which its PR takes (`submit_task`). It quotes no title: the
 * recorded one follows a retitle only at submission. A parent's plan has none.
 */
function retitleOffer(status: EntityStatus): string | undefined {
    switch (status.entity) {
        case "epic":
        case "parentTask":
            return undefined
        case "task":
            break
    }
    const offer =
        "When the issue's current title no longer says what the plan does, propose a new one to the user, since the PR takes it, and continue without waiting: no answer keeps the title. Once they agree,"
    switch (status.parent.kind) {
        case "none":
            return `${offer} change the issue's title.`
        case "epic":
        case "task":
            return `${offer} retitle the Task in its parent's Task list, and when the user accepts that list, change the issue's title too.`
    }
}

const sentences = (...parts: (string | undefined)[]): string => parts.filter((part) => part !== undefined).join(" ")

function planGateThen(gate: GateOutcome): string {
    return gateInstruction(
        gate,
        'keep Planning and ask the user to approve the plan, unless they said "just do it"',
        "call set_activity with implementing and continue into implementation",
    )
}

const RECORD = "record_tracker_publication"

export async function publishPlan(
    cwd: string,
    input: Static<typeof PublishPlanSchema>,
    tools: McpToolCatalog,
    github: GitHubApiOptions,
): Promise<PublishPlan> {
    const root = project.resolveRootDir(cwd)
    const directory = resolveEntityDirectory(root, cwd, input.entityDir)
    const status = await readEntityStatus(directory)
    const file = path.join(directory, status.entity === "epic" ? "epic.md" : "plan.md")
    if (!fs.existsSync(file))
        return { state: "stop", reason: `${path.basename(file)} doesn't exist yet: write the plan first` }
    const source = fs.readFileSync(file, "utf8")
    const entityDir = input.entityDir
    const record = (): Step["record"] => ({ tool: RECORD, arguments: { entityDir } })

    const given = input.reads === undefined ? {} : parse(ReadsValidator, input.reads)
    // The saved state picks the path: a pending first publication or note is recovered from the reads; otherwise reads
    // are a published plan's current content, for an update. An unpublished plan has nothing to compare against, so
    // `published` reads passed with its first publication are ignored.
    const tracker = requireTrackerItem(status.tracker, "plan publication")
    const publication = trackerPlanPublication(tracker).state
    const reads = publication === "unpublished" && tracker.planAnnouncement === undefined ? undefined : given.published

    // A Task's first publication reports the plan gate: the issue's fresh label, read before anything is posted, else
    // the session's gates. Updates don't: an approved plan doesn't wait again.
    const roles = loadIntegrationRoles(root)
    const firstOfTask = status.entity === "task" && publication !== "published"
    const labelled = firstOfTask && roles.tracker.state === "on" && planGateConfigured(roles.tracker.config)
    // What decides the gate and recovers a pending first publication is asked for together, before either happens.
    const needed: Read<"published" | "labels">[] =
        publication === "pending" && !given.published && roles.tracker.state === "on"
            ? publishedPlanLookups(tracker, roles.tracker.config.mcpServer, tools).map((lookup) => ({
                  ...lookup,
                  as: "published" as const,
                  list: true as const,
              }))
            : []
    if (needed.length && !labelled) return { state: "readRequired", reads: needed }
    let gate: GateOutcome | undefined
    // No label to read (the project configures no plan gate label): the session decides.
    if (firstOfTask && !labelled) gate = decideGate("plan", await sessionGates(), { kind: "unconfigured" })
    if (labelled && roles.tracker.state === "on") {
        const gates = await sessionGates()
        const config = roles.tracker.config
        switch (tracker.provider) {
            case "github": {
                const read = {
                    tool: getMcpToolName(config.mcpServer, "issue_read", tools),
                    arguments: { method: "get", ...tracker.repository, issue_number: tracker.external.issueNumber },
                }
                if (!given.labels) needed.unshift({ ...read, as: "labels" })
                if (!given.labels || needed.length) return { state: "readRequired", reads: needed }
                requireProviderCall(
                    given.labels,
                    { server: config.mcpServer, operation: "issue_read", expected: read.arguments },
                    tools,
                    "issue labels",
                )
                const names = ((mcpResponsePayload(given.labels.response).labels ?? []) as unknown[]).map((label) =>
                    typeof label === "string" ? label : String((label as { name?: unknown }).name ?? ""),
                )
                gate = planGate(config, gates, { provider: "github", names })
                break
            }
            case "linear":
                if (input.labels === undefined || needed.length)
                    return {
                        state: "readRequired",
                        reads: needed,
                        ...(input.labels === undefined
                            ? {
                                  also: [
                                      "labels: the issue's label catalog and its applied label IDs, with complete pagination",
                                  ],
                              }
                            : {}),
                    }
                if (!LinearLabelsValidator.check(input.labels))
                    throw new Error("publish_plan labels: pass { catalog, applied }")
                gate = planGate(config, gates, linearGateLabels(input.labels))
                break
        }
    }
    const gateFacts = gate ? { facts: { gate } } : {}
    // An open plan gate is passed by the session's gates, once every read is in; one that waits is passed when the
    // user's approval starts the implementation (`set_activity`).
    const passGate = async () => {
        if (gate?.gate === "continue") await recordPlanPassed(directory, "published")
    }

    const pending = publication === "pending" || tracker.planAnnouncement?.state === "announcing"
    if (reads && pending) {
        const recovered = await trackerPublication(
            cwd,
            { entityDir, action: "recover", source, pages: reads },
            tools,
            github,
        )
        switch (recovered.state) {
            case "mutation-needed":
                // Complete reads without it prove the create never landed: the same create is safe.
                await passGate()
                return {
                    state: "ready",
                    next: [{ ...recovered.mutation, record: record() }],
                    then: firstThen(status, gate),
                    ...gateFacts,
                }
            case "identified":
                await passGate()
                return {
                    state: "ready",
                    next: [],
                    then: sentences(
                        `The plan was already published: report it in one line with its URL, ${recovered.url}${"pin" in recovered && recovered.pin.state === "failed" ? ", and that pinning it failed (never retry it)" : ""}.`,
                        retitleOffer(status),
                        gate && planGateThen(gate),
                    ),
                    ...gateFacts,
                }
            case "announced":
                return { state: "ready", next: [], then: "The plan-update note was already posted; nothing to run." }
            case "recovery-read-required":
                return {
                    state: "readRequired",
                    reads: recovered.lookups.map((lookup) => ({ ...lookup, as: "published" as const, list: true })),
                }
            case "blocked":
                return { state: "stop", reason: recovered.reason }
            case "published":
            case "reads-required":
            case "parts-update":
            case "unchanged":
            case "recovery-required":
                return { state: "stop", reason: `unexpected publication state ${recovered.state} from recovery` }
        }
    }
    await passGate()
    const result = reads
        ? await trackerPublication(
              cwd,
              {
                  entityDir,
                  action: "prepareUpdate",
                  source,
                  reads,
                  ...(input.summary ? { announcement: { summary: input.summary } } : {}),
              },
              tools,
              github,
          )
        : await trackerPublication(cwd, { entityDir, action: "prepare", source }, tools, github)

    switch (result.state) {
        case "mutation-needed":
            // A first publication, an update, or a note left pending: the record returns the next call when there is
            // one (the plan-update note after an update), which the agent runs and records the same way.
            return "announcement" in result
                ? {
                      state: "ready",
                      next: [{ ...result.mutation, record: record() }],
                      then: sentences(
                          "The record returns the plan-update note as `mutation`: post it and record it the same way. Report the update in one line.",
                          retitleOffer(status),
                      ),
                  }
                : {
                      state: "ready",
                      next: [{ ...result.mutation, record: record() }],
                      then: firstThen(status, gate),
                      ...gateFacts,
                  }
        case "reads-required":
            return {
                state: "readRequired",
                reads: result.lookups.map((lookup) => ({ ...lookup, as: "published" as const, list: true })),
                also: ["summary: a one-line plan-update note saying what changed and why"],
            }
        case "parts-update":
            return {
                state: "ready",
                next: [result.mutation],
                then: "Nothing to record: only the Parts section changed.",
            }
        case "unchanged":
            return { state: "ready", next: [], then: "The published plan is current." }
        case "recovery-required":
            // Called again before its create ran, or after an outcome was lost: the reads show which.
            return {
                state: "readRequired",
                reads: result.lookups.map((lookup) => ({ ...lookup, as: "published" as const, list: true })),
            }
        // Record, recovery, and announcement results come from the record and recover tools, never from prepare.
        case "published":
        case "announced":
        case "identified":
        case "recovery-read-required":
        case "blocked":
            return { state: "stop", reason: `unexpected publication state ${result.state} from prepare` }
    }
}
