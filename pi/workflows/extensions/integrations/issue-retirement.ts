import * as path from "node:path"

import { type Static, Type } from "typebox"

import { compile, parse } from "../../../extensions/__lib/schema.js"
import { getMcpToolName, mcpResponsePayload, type McpToolCatalog } from "../../../extensions/__lib/mcp.js"
import * as project from "../../../extensions/__lib/project.js"
import { assertArtifactPersistencePrepared } from "../__lib/project-config.js"
import { readEntityStatus, resolveEntityDirectory } from "../__lib/entity.js"
import { inConfiguredTeam, loadIntegrationRoles, requireTracker } from "./config.js"
import { requireProviderCall } from "./provider-evidence.js"
import { isResourceIdsKind, readCachedResourceIds } from "./resource-ids/resource-ids.js"
import { EvidenceSchema } from "./resource-ids/tool.js"

// A Linear Task issue whose Project replaced it, when it became an Epic: canceled, with a comment that
// links the Project. GitHub keeps the same issue, so nothing there is retired.

export const LinearIssueRetirementSchema = Type.Object(
    {
        entityDir: Type.String({ minLength: 1, description: "The Epic the issue was converted to" }),
        issue: Type.Union([EvidenceSchema], {
            description: "A fresh get_issue read of the converted issue, by the UUID the Epic records",
        }),
    },
    { additionalProperties: false },
)
export const LinearIssueRetirementValidator = compile(LinearIssueRetirementSchema)
export type LinearIssueRetirementInput = Static<typeof LinearIssueRetirementSchema>

interface ProviderCall {
    tool: string
    arguments: Record<string, unknown>
}

export interface LinearIssueRetirement {
    issue: string
    /** The calls to run, in order: the cancel when the issue isn't retired yet, then the comment. */
    calls: ProviderCall[]
}

/** The calls that retire an Epic's converted Linear issue. Validates the read against `convertedFrom`; runs nothing. */
export async function prepareLinearIssueRetirement(
    cwd: string,
    input: LinearIssueRetirementInput,
    tools: McpToolCatalog,
): Promise<LinearIssueRetirement> {
    parse(LinearIssueRetirementValidator, input)
    const root = project.resolveRootDir(cwd)
    assertArtifactPersistencePrepared(root)
    const tracker = requireTracker(loadIntegrationRoles(root), "issue retirement")
    if (tracker.provider !== "linear") throw new Error("only a Linear Task issue is retired: GitHub keeps the issue")
    const directory = resolveEntityDirectory(root, cwd, input.entityDir)
    const status = await readEntityStatus(directory)
    if (status.entity !== "epic" || !status.convertedFrom)
        throw new Error(`${input.entityDir} is no Epic converted from a Linear issue`)
    if (status.tracker.provider !== "linear" || status.tracker.resource !== "project")
        throw new Error("a converted Epic is a Linear Project")
    const { issueId, identifier } = status.convertedFrom
    requireProviderCall(
        input.issue,
        { server: tracker.mcpServer, operation: "get_issue", expected: { id: issueId } },
        tools,
        "converted issue",
    )
    const issue = mcpResponsePayload(input.issue.response)
    if (issue.uuid !== issueId) throw new Error(`the read is for another issue, not ${identifier}`)
    if (!inConfiguredTeam(tracker, issue)) throw new Error(`${identifier} isn't in the configured team ${tracker.team}`)

    const projectUrl = await projectUrlOf(directory, tracker.mcpServer, tracker.team, status.tracker.external.projectId)
    const call = (operation: string, args: Record<string, unknown>): ProviderCall => ({
        tool: getMcpToolName(tracker.mcpServer, operation, tools),
        arguments: args,
    })
    const retired = statusName(issue) === tracker.statuses.issues.canceled
    return {
        issue: identifier,
        calls: [
            ...(retired ? [] : [call("save_issue", { id: issueId, state: tracker.statuses.issues.canceled })]),
            call("save_comment", {
                issueId,
                body: `This Task became an Epic: [${status.title}](${projectUrl}). Its plan and discussion continue there.`,
            }),
        ],
    }
}

function statusName(issue: Record<string, unknown>): string | undefined {
    const status = issue.status ?? issue.state
    if (typeof status === "string") return status
    const name = (status as { name?: unknown } | null | undefined)?.name
    return typeof name === "string" ? name : undefined
}

async function projectUrlOf(directory: string, mcpServer: string, team: string, projectId: string): Promise<string> {
    const ids = await readCachedResourceIds(directory, {
        entity: path.basename(directory),
        kind: "linear-project",
        mcpServer,
        team,
        projectId,
    })
    if (!ids || !isResourceIdsKind(ids, "linear-project"))
        throw new Error("the Epic's Project URL isn't recorded; record its Resource IDs from a get_project read first")
    return ids.value.url
}
