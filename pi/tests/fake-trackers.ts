/**
 * In-memory GitHub and Linear: what setup reads and writes there, over a `fetch` of their own. The setup suites use
 * them, and so does the dev seed `project-setup` (`cli/tests/fixtures/faux-extension.ts`), whose sessions walk through
 * setup without a real tracker.
 */

import assert from "node:assert/strict"

import type { McpToolCatalog, McpToolMetadata } from "../extensions/__lib/mcp.ts"
import { fixtureToolName } from "./mcp-catalog-fixture.ts"

export interface FakeField {
    databaseId?: number | null
    id: string
    name: string
    dataType: string
    isIssueField?: boolean
    options?: Array<{ id: string; name: string; description: string; color: string }>
}
export interface FakeProject {
    shortDescription: string | null
    id: string
    number: number
    title: string
    url: string
    public: boolean
    closed: boolean
    itemCount: number
    fields: FakeField[]
    repositoryIds: string[]
}

export interface FakeView {
    id: string
    number: number
    name: string
    layout: string
    filter: string
    visibleFieldIds: string[]
    groupBy: FakeField[]
    columns: FakeField[]
    sortBy: Array<{ field: FakeField; direction: string }>
}

export const builtins = ["Title", "Assignees", "Linked pull requests", "Sub-issues progress", "Labels"].map((name) => ({
    id: `builtin-${name}`,
    name,
    dataType: "TEXT",
}))
export const allFields = (project: FakeProject): FakeField[] => [...builtins, ...project.fields]

export class FakeGitHub {
    projects: FakeProject[] = []
    views = new Map<string, FakeView[]>()
    viewWrites: Array<Record<string, any>> = []
    projectWrites: Array<Record<string, unknown>> = []
    initialViewCount = 1
    pageSize = 50
    loseNextViewCreateResponse = false
    loseNextViewUpdateResponse = false
    ignoreViewUpdate = false
    issueFields: Array<Record<string, unknown>> = []
    authorizationHeaders: string[] = []
    deleteProjectFieldAttempts = 0
    loseNextProjectCreateResponse = false
    nextField = 10
    repositoryOwnerType = "Organization"
    // undefined omits the field, as GitHub does when the token can't see merge settings.
    deleteBranchOnMerge: unknown = true
    restRequests: string[] = []
    onBoardCreate?: (project: FakeProject, view: FakeView) => void
    onProjectCreate?: (project: FakeProject) => void
    loseNextViewDeleteResponse = false
    failViewDelete = false
    ignoreViewDelete = false

    readonly fetch = async (input: string | URL | Request, init?: RequestInit): Promise<Response> => {
        const url = String(input)
        const headers = new Headers(init?.headers)
        this.authorizationHeaders.push(headers.get("Authorization") ?? "")
        if (url.endsWith("/graphql")) return this.graphql(String(init?.body ?? ""))
        this.restRequests.push(`${init?.method ?? "GET"} ${url}`)
        if (url.endsWith("/repos/acme/example")) {
            return json({
                node_id: "repo-node",
                name: "example",
                owner: { login: "acme", type: this.repositoryOwnerType },
                ...(this.deleteBranchOnMerge === undefined ? {} : { delete_branch_on_merge: this.deleteBranchOnMerge }),
            })
        }
        const account = /\/users\/([^/]+)$/.exec(url)
        if (account) {
            const type = { alex: "User", acme: "Organization" }[decodeURIComponent(account[1]).toLowerCase()]
            return type ? json({ login: account[1], type }) : json({ message: "Not Found" }, 404)
        }
        // Verified against the personal REST API: numeric owner POST 404; login POST 201.
        const route = /\/(users\/alex|orgs\/acme)\/projectsV2\/(\d+)\/views$/.exec(url)
        if (route && init?.method === "POST") {
            const project = this.projects.find((project) => project.number === Number(route[2]))!
            const fields = details(project).fields.nodes
            const field = (id: number) => {
                assert.equal(typeof id, "number")
                const result = fields.find((field) => field.databaseId === id)
                assert.ok(result, `unknown numeric field ${id}`)
                return result
            }
            const body = JSON.parse(String(init.body))
            const views = this.projectViews(project)
            const view = this.defaultView(project, Math.max(0, ...views.map((view) => view.number)) + 1)
            Object.assign(view, {
                name: body.name,
                layout: `${body.layout.toUpperCase()}_LAYOUT`,
                visibleFieldIds: body.visible_fields.map((id: number) => field(id).id),
                columns: body.vertical_group_by.map(field),
                groupBy: body.group_by.map(field),
                sortBy: body.sort_by.map(([id, direction]: [number, string]) => ({
                    field: field(id),
                    direction: direction.toUpperCase(),
                })),
            })
            views.push(view)
            this.viewWrites.push({ operation: "rest-create", route: route[1], ...body })
            this.onBoardCreate?.(project, view)
            if (this.loseNextViewCreateResponse) {
                this.loseNextViewCreateResponse = false
                return json({ message: "response lost after view creation" }, 500)
            }
            return json({ value: { node_id: view.id, id: view.number, number: view.number, ...body } }, 201)
        }
        if (url.endsWith("/orgs/acme/issue-fields")) {
            if (init?.method === "POST") {
                const body = JSON.parse(String(init.body)) as Record<string, unknown>
                const rawOptions = body.options as Array<Record<string, unknown>> | undefined
                const field = {
                    id: this.issueFields.length + 1,
                    node_id: `issue-field-${this.issueFields.length + 1}`,
                    name: body.name,
                    data_type: body.data_type,
                    options: rawOptions?.map((option, index) => ({
                        ...option,
                        id: index + 1,
                        priority: index + 1,
                    })),
                }
                this.issueFields.push(field)
                return json(field)
            }
            return json(this.issueFields)
        }
        return json({ message: `unexpected request ${init?.method ?? "GET"} ${url}` }, 404)
    }

    private graphql(rawBody: string): Response {
        const body = JSON.parse(rawBody) as { query: string; variables: Record<string, unknown> }
        const { query, variables } = body
        if (query.includes("createProjectV2View(")) {
            const input = variables.input as Record<string, any>
            const project = this.project(input.projectId)
            const views = this.projectViews(project)
            const view = this.defaultView(project, views.length + 1)
            Object.assign(view, {
                name: input.name,
                layout: input.layout,
                visibleFieldIds: input.configuration.visibleFieldIds,
            })
            views.push(view)
            this.viewWrites.push({ operation: "create", ...input })
            if (this.loseNextViewCreateResponse) {
                this.loseNextViewCreateResponse = false
                return graph(undefined, [{ message: "response lost after view creation" }])
            }
            return graph({ createProjectV2View: { projectV2View: { id: view.id } } })
        }
        if (query.includes("updateProjectV2View(")) {
            const input = variables.input as Record<string, any>
            const view = [...this.views.values()].flat().find((view) => view.id === input.viewId)!
            this.viewWrites.push({ operation: "update", ...input })
            if (!this.ignoreViewUpdate)
                Object.assign(view, {
                    name: input.name,
                    layout: input.layout,
                    visibleFieldIds: input.configuration.visibleFieldIds,
                })
            if (this.loseNextViewUpdateResponse) {
                this.loseNextViewUpdateResponse = false
                return graph(undefined, [{ message: "response lost after view update" }])
            }
            return graph({ updateProjectV2View: { projectV2View: { id: view.id } } })
        }
        if (query.includes("deleteProjectV2View(")) {
            this.viewWrites.push({ operation: "delete", viewId: variables.viewId })
            if (this.failViewDelete) return graph(undefined, [{ message: "view deletion forbidden" }])
            if (!this.ignoreViewDelete)
                for (const [projectId, views] of this.views) {
                    this.views.set(
                        projectId,
                        views.filter((view) => view.id !== variables.viewId),
                    )
                }
            if (this.loseNextViewDeleteResponse) {
                this.loseNextViewDeleteResponse = false
                return graph(undefined, [{ message: "response lost after deletion" }])
            }
            return graph({ deleteProjectV2View: { projectV2View: { id: variables.viewId } } })
        }
        if (query.includes("views(first: 50") && !query.includes("createProjectV2(")) {
            const project = this.project(String(variables.projectId))
            return graph({
                node: {
                    views: this.page(
                        this.projectViews(project).map(({ id }) => ({ id })),
                        variables.after,
                    ),
                },
            })
        }
        if (query.includes("... on ProjectV2View")) {
            const project = this.projects.find((project) =>
                this.projectViews(project).some((view) => view.id === variables.viewId),
            )!
            const view = this.projectViews(project).find((view) => view.id === variables.viewId)!
            return graph({
                node: {
                    id: view.id,
                    number: view.number,
                    name: view.name,
                    layout: view.layout,
                    filter: view.filter,
                    project: { id: project.id },
                    configuration: {
                        visibleFields: this.page(
                            view.visibleFieldIds.map((id) => allFields(project).find((field) => field.id === id)),
                            variables.visible,
                        ),
                    },
                    groupByFields: this.page(view.groupBy, variables.groups),
                    verticalGroupByFields: this.page(view.columns, variables.columns),
                    sortByFields: this.page(view.sortBy, variables.sorts),
                },
            })
        }
        if (query.includes("createProjectV2(")) {
            const project: FakeProject = {
                id: `project-${this.projects.length + 1}`,
                number: this.projects.length + 1,
                title: String(variables.title),
                shortDescription: null,
                url: `https://github.com/users/alex/projects/${this.projects.length + 1}`,
                public: false,
                closed: false,
                itemCount: 0,
                fields: [
                    {
                        id: "default-status",
                        name: "Status",
                        dataType: "SINGLE_SELECT",
                        options: options("Todo", "In Progress", "Done"),
                    },
                ],
                repositoryIds: variables.repositoryId ? [String(variables.repositoryId)] : [],
            }
            this.projects.push(project)
            this.onProjectCreate?.(project)
            const initialViews = this.projectViews(project).map(({ id }) => ({ id }))
            if (this.loseNextProjectCreateResponse) {
                this.loseNextProjectCreateResponse = false
                return graph(undefined, [{ message: "response lost after Project creation" }])
            }
            return graph({
                createProjectV2: {
                    projectV2: {
                        ...summary(project),
                        views: { nodes: initialViews, pageInfo: { hasNextPage: false } },
                    },
                },
            })
        }
        if (query.includes("updateProjectV2(")) {
            const project = this.project(String(variables.projectId))
            this.projectWrites.push(variables)
            if ("public" in variables) project.public = variables.public === true
            if ("shortDescription" in variables) project.shortDescription = String(variables.shortDescription)
            return graph({ updateProjectV2: { projectV2: { id: project.id } } })
        }
        if (query.includes("linkProjectV2ToRepository(")) {
            const project = this.project(String(variables.projectId))
            if (!project.repositoryIds.includes(String(variables.repositoryId))) {
                project.repositoryIds.push(String(variables.repositoryId))
            }
            return graph({ linkProjectV2ToRepository: { repository: { id: variables.repositoryId } } })
        }
        if (query.includes("unlinkProjectV2FromRepository(")) {
            const project = this.project(String(variables.projectId))
            project.repositoryIds = project.repositoryIds.filter((id) => id !== variables.repositoryId)
            return graph({ unlinkProjectV2FromRepository: { repository: { id: variables.repositoryId } } })
        }
        if (query.includes("deleteProjectV2Field(")) {
            this.deleteProjectFieldAttempts++
            return graph(undefined, [{ message: "Only custom fields can be deleted." }])
        }
        if (query.includes("updateProjectV2Field(")) {
            const project = this.projects.find((candidate) =>
                candidate.fields.some((field) => field.id === variables.fieldId),
            )
            if (!project) throw new Error(`missing fake field ${String(variables.fieldId)}`)
            const field = project.fields.find((candidate) => candidate.id === variables.fieldId)!
            const rawOptions = variables.options as Array<Record<string, unknown>>
            field.name = String(variables.name)
            field.options = rawOptions.map((option, index) => ({
                id: typeof option.id === "string" ? option.id : `updated-${this.nextField}-${index}`,
                name: String(option.name),
                description: String(option.description),
                color: String(option.color),
            }))
            return graph({ updateProjectV2Field: { projectV2Field: { id: field.id } } })
        }
        if (query.includes("createProjectV2Field(")) {
            const project = this.project(String(variables.projectId))
            const rawOptions = variables.options as Array<Record<string, unknown>> | null
            const field: FakeField = {
                id: `field-${this.nextField++}`,
                name: String(variables.name),
                dataType: String(variables.dataType),
                ...(rawOptions
                    ? {
                          options: rawOptions.map((option, index) => ({
                              id: `option-${this.nextField}-${index}`,
                              name: String(option.name),
                              description: String(option.description),
                              color: String(option.color),
                          })),
                      }
                    : {}),
            }
            project.fields.push(field)
            return graph({ createProjectV2Field: { projectV2Field: { id: field.id } } })
        }
        if (query.includes("repositories(first: 50")) {
            const project = this.project(String(variables.id))
            return graph({
                node: {
                    repositories: {
                        nodes: project.repositoryIds.map((id) => ({ id })),
                        pageInfo: { hasNextPage: false, endCursor: null },
                    },
                },
            })
        }
        if (query.includes("node(id: $id)")) {
            const project = this.project(String(variables.id))
            const result = details(project)
            return graph({ node: { ...result, fields: this.page(result.fields.nodes, variables.after) } })
        }
        if (query.includes("projectsV2(first: 50")) {
            const root = query.includes("organization(login") ? "organization" : "user"
            return graph({
                [root]: {
                    id: root === "organization" ? "org-owner" : "user-owner",
                    projectsV2: {
                        nodes: this.projects.map(summary),
                        pageInfo: { hasNextPage: false, endCursor: null },
                    },
                },
            })
        }
        return graph(undefined, [{ message: "unexpected GraphQL operation" }])
    }

    projectViews(project: FakeProject): FakeView[] {
        if (!this.views.has(project.id))
            this.views.set(
                project.id,
                Array.from({ length: this.initialViewCount }, (_, index) => this.defaultView(project, index + 1)),
            )
        return this.views.get(project.id)!
    }

    private defaultView(project: FakeProject, number: number): FakeView {
        return {
            id: `view-${project.number}-${number}`,
            number,
            name: `View ${number}`,
            layout: "TABLE_LAYOUT",
            filter: "",
            visibleFieldIds: [builtins[0].id],
            groupBy: [],
            columns: [],
            sortBy: [],
        }
    }

    private page<T>(nodes: T[], after: unknown) {
        const start = after ? Number(after) : 0
        const end = Math.min(start + this.pageSize, nodes.length)
        return {
            nodes: nodes.slice(start, end),
            pageInfo: { hasNextPage: end < nodes.length, endCursor: end < nodes.length ? String(end) : null },
        }
    }

    private project(id: string): FakeProject {
        const project = this.projects.find((candidate) => candidate.id === id)
        if (!project) throw new Error(`missing fake Project ${id}`)
        return project
    }
}

export function json(value: unknown, status = 200): Response {
    return new Response(JSON.stringify(value), { status, headers: { "Content-Type": "application/json" } })
}
export function graph(data: unknown, errors?: unknown[]): Response {
    return json({ data, ...(errors ? { errors } : {}) })
}
export function summary(project: FakeProject) {
    return {
        id: project.id,
        number: project.number,
        title: project.title,
        url: project.url,
        public: project.public,
        closed: project.closed,
    }
}
export function details(project: FakeProject) {
    return {
        ...summary(project),
        shortDescription: project.shortDescription,
        items: { totalCount: project.itemCount },
        fields: {
            nodes: allFields(project).map((field, index) => ({
                databaseId: field.databaseId === undefined ? 100 + index : field.databaseId,
                __typename: field.dataType === "SINGLE_SELECT" ? "ProjectV2SingleSelectField" : "ProjectV2Field",
                isIssueField: false,
                ...field,
            })),
            pageInfo: { hasNextPage: false, endCursor: null },
        },
    }
}
export function options(...names: string[]) {
    return names.map((name, index) => ({ id: `default-${index}`, name, description: "", color: "GRAY" }))
}

export interface FakeLabel {
    node_id: string
    name: string
    color: string
    description: string
    archived_at: string | null
    usage: number
}

/** A GitHub REST and GraphQL double covering the repository label calls label setup makes. */
export class FakeGitHubLabels {
    labels: FakeLabel[] = []
    readonly writes: string[] = []
    nextId = 1
    failNextWrite = false
    /** The next write takes effect, but its response is lost. */
    loseNextWriteResponse = false

    add(name: string, extra: Partial<FakeLabel> = {}) {
        this.labels.push({
            node_id: `LA_${this.nextId++}`,
            name,
            color: "1D76DB",
            description: "",
            archived_at: null,
            usage: 0,
            ...extra,
        })
    }

    readonly fetch: typeof fetch = async (input, init) => {
        const url = new URL(String(input))
        const method = init?.method ?? "GET"
        const body = init?.body ? JSON.parse(String(init.body)) : undefined
        const reply = (value: unknown, status = 200) =>
            new Response(value === null ? null : JSON.stringify(value), { status })
        if (url.pathname === "/graphql") {
            const repository: Record<string, unknown> = {}
            for (const [key, name] of Object.entries(body.variables as Record<string, string>)) {
                if (!/^l\d+$/.test(key)) continue
                const label = this.labels.find((candidate) => candidate.name === name)
                repository[key] = label
                    ? { issues: { totalCount: label.usage }, pullRequests: { totalCount: 0 } }
                    : null
            }
            return reply({ data: { repository } })
        }
        const base = "/repos/acme/example/labels"
        if (url.pathname === base && method === "GET") {
            const page = Number(url.searchParams.get("page"))
            return reply(page === 1 ? this.labels : [])
        }
        if (method !== "GET") {
            if (this.failNextWrite) {
                this.failNextWrite = false
                return reply({ message: "Unavailable" }, 503)
            }
            this.writes.push(`${method} ${decodeURIComponent(url.pathname.slice(base.length)) || "/"}`)
        }
        const lost = method !== "GET" && this.loseNextWriteResponse
        if (lost) this.loseNextWriteResponse = false
        if (url.pathname === base && method === "POST") {
            this.add(body.name, { color: body.color, description: body.description })
            return lost ? reply({ message: "response lost" }, 502) : reply(this.labels.at(-1), 201)
        }
        const name = decodeURIComponent(url.pathname.slice(base.length + 1))
        const label = this.labels.find((candidate) => candidate.name === name)
        if (!label) return reply({ message: "Not Found" }, 404)
        if (method === "PATCH") {
            if (body.new_name) label.name = body.new_name
            if (body.color) label.color = body.color
            if (body.description !== undefined) label.description = body.description
            if (body.archived !== undefined) label.archived_at = body.archived ? "2026-11-04T00:00:00Z" : null
            return lost ? reply({ message: "response lost" }, 502) : reply(label)
        }
        if (method === "DELETE") {
            this.labels = this.labels.filter((candidate) => candidate !== label)
            return reply(null, 204)
        }
        return reply({ message: "unexpected request" }, 400)
    }
}

export interface FakeStatus {
    id: string
    name: string
    type: string
    color: string
    position: number
    description?: string
}

/** A stateful Linear double for status setup: team issue statuses, workspace Project statuses, and their creates. */
export class FakeLinearStatuses {
    issues: FakeStatus[] = [
        { id: "s-backlog", name: "Backlog", type: "backlog", color: "#bec2c8", position: 0 },
        { id: "s-todo", name: "Todo", type: "unstarted", color: "#e2e2e2", position: 1 },
        { id: "s-progress", name: "In Progress", type: "started", color: "#f2c94c", position: 2 },
        { id: "s-done", name: "Done", type: "completed", color: "#5e6ad2", position: 3 },
        { id: "s-canceled", name: "Canceled", type: "canceled", color: "#95a2b3", position: 4 },
        { id: "s-duplicate", name: "Duplicate", type: "duplicate", color: "#95a2b3", position: 5 },
    ]
    projects: FakeStatus[] = [
        { id: "p-backlog", name: "Backlog", type: "backlog", color: "#F2994A", position: 0 },
        { id: "p-planned", name: "Planned", type: "planned", color: "#D7D8DB", position: 1 },
        { id: "p-progress", name: "In Progress", type: "started", color: "#F2C94C", position: 2 },
        { id: "p-completed", name: "Completed", type: "completed", color: "#5E6AD2", position: 3 },
        { id: "p-canceled", name: "Canceled", type: "canceled", color: "#8A8F98", position: 4 },
    ]
    viewer = { admin: true, owner: false }
    readonly creates: Array<{ mutation: string; input: Record<string, unknown> }> = []
    /** Rejects the next create with this GraphQL error, after optionally applying it. */
    failNextCreate: { extensions: Record<string, unknown>; applied: boolean } | undefined
    nextId = 1

    readonly fetch = async (_input: string | URL | Request, init?: RequestInit): Promise<Response> => {
        const body = JSON.parse(String(init?.body)) as { query: string; variables: Record<string, unknown> }
        const query = body.query
        if (query.includes("query ViewerRole")) return graph({ viewer: this.viewer })
        if (query.includes("query WorkspaceTeams"))
            return graph({
                teams: {
                    nodes: [{ id: "team-ale", key: "ALE", name: "Alex35mil" }],
                    pageInfo: { hasNextPage: false, endCursor: null },
                },
            })
        if (query.includes("query TeamIssueStatuses")) {
            assert.equal(body.variables.teamId, "team-ale")
            return graph({
                team: { states: { nodes: this.issues, pageInfo: { hasNextPage: false, endCursor: null } } },
            })
        }
        if (query.includes("query IssueStatuses")) {
            const team = { id: "team-ale", key: "ALE", name: "Alex35mil" }
            const nodes = this.issues.map((status) => ({ ...status, team }))
            return graph({ workflowStates: { nodes, pageInfo: { hasNextPage: false, endCursor: null } } })
        }
        if (query.includes("query WorkspaceSetup"))
            return graph({
                viewer: { id: "viewer-1", name: "Alex", displayName: "alex" },
                organization: {
                    id: "org",
                    name: "Acme",
                    urlKey: "acme",
                    projectStatuses: this.projects.map((status) => ({ ...status, team: null })),
                },
            })
        const create = /mutation (IssueStatusCreate|ProjectStatusCreate)/.exec(query)?.[1]
        if (create) {
            const input = body.variables.input as Record<string, unknown>
            this.creates.push({ mutation: create, input })
            const status = {
                id: `new-${this.nextId++}`,
                name: String(input.name),
                type: String(input.type),
                color: String(input.color),
                position: Number(input.position),
            }
            const failure = this.failNextCreate
            this.failNextCreate = undefined
            if (failure && !failure.applied)
                return graph(null, [{ message: "rejected", extensions: failure.extensions }])
            ;(create === "IssueStatusCreate" ? this.issues : this.projects).push(status)
            if (failure) return graph(null, [{ message: "lost", extensions: failure.extensions }])
            return create === "IssueStatusCreate"
                ? graph({ workflowStateCreate: { success: true, workflowState: status } })
                : graph({ projectStatusCreate: { success: true, status } })
        }
        return graph({}, [{ message: `unexpected operation: ${query}` }])
    }

    options() {
        return { fetch: this.fetch, env: { LINEAR_TEST_KEY: "linear-api-key" } }
    }
}

/**
 * A Linear GraphQL double with two teams and a label catalog. With `writes`, it also applies label
 * create, update, delete, restore, and retire mutations to the catalog and records each one.
 */
export function fakeLinear(
    catalog: { issue: Record<string, unknown>[]; project: Record<string, unknown>[] },
    writes?: string[],
): typeof fetch {
    let nextId = 1
    return async (_input, init) => {
        const body = JSON.parse(String(init?.body))
        const query = String(body.query)
        const reply = (data: unknown) => new Response(JSON.stringify({ data }), { status: 200 })
        const mutation = /(issueLabel|projectLabel)(Create|Update|Delete|Restore|Retire)\(/.exec(query)
        if (mutation && writes) {
            const [, kind, verb] = mutation
            const list = kind === "issueLabel" ? catalog.issue : catalog.project
            const { id, input } = body.variables as { id?: string; input?: Record<string, unknown> }
            const label = list.find((node) => node.id === id)
            const name = String(input?.name ?? label?.name)
            writes.push(`${verb} ${name}`)
            if (verb === "Create") {
                const created = linearLabel(`new-${nextId++}`, name, {
                    color: input?.color,
                    description: input?.description,
                    isGroup: input?.isGroup === true,
                    groupType: input?.groupType ?? null,
                    team: input?.teamId ? { id: input.teamId } : null,
                    parent: input?.parentId ? { id: input.parentId } : null,
                })
                list.push(created)
                return reply({ [`${kind}Create`]: { success: true, [kind]: { id: created.id } } })
            }
            if (!label) throw new Error(`fake Linear: no label ${id}`)
            if (verb === "Delete") list.splice(list.indexOf(label), 1)
            if (verb === "Retire") label.retiredAt = "2026-11-05T00:00:00Z"
            if (verb === "Restore") label.retiredAt = null
            if (verb === "Update") {
                const { parentId, ...rest } = input ?? {}
                Object.assign(label, rest, parentId !== undefined ? { parent: parentId ? { id: parentId } : null } : {})
            }
            return reply({ [`${kind}${verb}`]: { success: true } })
        }
        if (query.includes("LabelSetupTeams"))
            return reply({
                teams: {
                    nodes: [
                        { id: "team-ale", key: "ALE", name: "Alex35mil" },
                        { id: "team-ops", key: "OPS", name: "Ops" },
                    ],
                },
            })
        const field = query.includes("issueLabels") ? "issueLabels" : "projectLabels"
        const nodes = field === "issueLabels" ? catalog.issue : catalog.project
        return reply({ [field]: { nodes, pageInfo: { hasNextPage: false, endCursor: null } } })
    }
}

export const linearLabel = (id: string, name: string, extra: Record<string, unknown> = {}) => ({
    id,
    name,
    color: "#8250DF",
    description: "",
    isGroup: false,
    groupType: null,
    retiredAt: null,
    team: null,
    parent: null,
    issues: { nodes: [] },
    projects: { nodes: [] },
    ...extra,
})

const GITHUB_TOOLS = ["issue_read", "projects_write", "issue_write", "add_issue_comment", "update_issue_comment"]
const LINEAR_TOOLS = ["get_issue", "save_issue", "save_project", "save_document", "save_comment"]

/** The tools of the trackers' connected servers, as setup reads them. */
export function catalogFor(servers: { name: string; provider: "github" | "linear" }[]): McpToolCatalog {
    return new Map(
        servers.flatMap(({ name, provider }) =>
            (provider === "github" ? GITHUB_TOOLS : LINEAR_TOOLS).map((tool): [string, McpToolMetadata] => [
                fixtureToolName(name, tool),
                {
                    serverName: name,
                    serverToolName: tool,
                    inputSchema: {},
                    annotations: { readOnlyHint: /read|get/.test(tool) },
                },
            ]),
        ),
    )
}

/** Both trackers with their labels, at one `fetch`: the repository acme/example, and the Linear team ALE. */
export class FakeTrackers {
    readonly github = new FakeGitHub()
    readonly githubLabels = new FakeGitHubLabels()
    readonly linear = new FakeLinearStatuses()
    readonly linearLabels: { issue: Record<string, unknown>[]; project: Record<string, unknown>[] } = {
        issue: [],
        project: [],
    }
    /** Each label written on Linear, in order. */
    readonly linearLabelWrites: string[] = []
    private readonly linearLabelCalls = fakeLinear(this.linearLabels, this.linearLabelWrites)

    /** A GitHub Project in use, with these statuses and priorities. */
    addProject(
        title: string,
        more: { statuses: string[]; priorities?: string[]; items?: number } & Partial<FakeProject>,
    ): FakeProject {
        const { statuses, priorities, items = 0, ...rest } = more
        const number = this.github.projects.length + 1
        const field = (name: string, names: string[]): FakeField => ({
            id: `${name}-${number}`,
            name,
            dataType: "SINGLE_SELECT",
            options: names.map((option) => ({ id: `${name}-${option}`, name: option, description: "", color: "GRAY" })),
        })
        const project: FakeProject = {
            id: `project-${number}`,
            number,
            title,
            shortDescription: null,
            url: `https://github.com/orgs/acme/projects/${number}`,
            public: false,
            closed: false,
            itemCount: items,
            repositoryIds: [],
            fields: [field("Status", statuses), ...(priorities ? [field("Priority", priorities)] : [])],
            ...rest,
        }
        this.github.projects.push(project)
        return project
    }

    readonly fetch: typeof fetch = async (input, init) => {
        const url = String(input)
        const query = init?.body ? String((JSON.parse(String(init.body)) as { query?: unknown }).query ?? "") : ""
        if (url.startsWith("https://api.linear.app/"))
            return /[lL]abel/.test(query) ? this.linearLabelCalls(input, init) : this.linear.fetch(input, init)
        const labels = /\/repos\/acme\/example\/labels/.test(url) || (url.endsWith("/graphql") && /\bl0\b/.test(query))
        return labels ? this.githubLabels.fetch(input, init) : this.github.fetch(input, init)
    }
}
