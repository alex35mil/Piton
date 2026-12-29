import "./host-runtime.ts"
import { writeProjectConfig } from "./config-fixture.ts"
import { installFakeDaemon } from "./fake-daemon.ts"

import assert from "node:assert/strict"
import * as cp from "node:child_process"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { relations, setRelationTransport } from "../extensions/__lib/agent.ts"
import {
    addBlocker,
    BlockerRelationError,
    blockerState,
    blockerStep,
    type LocalBlocker,
    type RelatedItem,
    readBlockedItems,
    readBlockers,
    removeBlocker,
    type ItemProgress,
} from "../workflows/extensions/integrations/blockers/index.ts"
import { startedAt, waiveBlockers } from "../workflows/extensions/integrations/blockers/kept.ts"

const statuses = {
    backlog: "Backlog",
    todo: "Todo",
    inProgress: "In Progress",
    inReview: "In Review",
    done: "Done",
    canceled: "Canceled",
}

function repo(tracker: "github" | "linear" | "none") {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "blockers-"))
    cp.execFileSync("git", ["init", "-qb", "main"], { cwd: root })
    fs.mkdirSync(path.join(root, ".piton"))
    writeProjectConfig(root, {
        branchFormat: "identifier-title",
        ...(tracker === "github"
            ? {
                  tracker: {
                      provider: "github",
                      mcpServer: "github",
                      repository: { owner: "example", repo: "app" },
                      project: { owner: "example", ownerType: "user", number: 3 },
                      fields: {
                          status: { field: "Status", values: statuses },
                          priority: { scope: "project", field: "Priority", values: ["High"] },
                      },
                  },
              }
            : tracker === "linear"
              ? {
                    tracker: {
                        provider: "linear",
                        mcpServer: "linear",
                        team: "Engineering",
                        statuses: { issues: statuses, projects: statuses },
                    },
                }
              : {}),
    })
    fs.writeFileSync(
        path.join(root, ".piton/mcp.json"),
        JSON.stringify({
            mcpServers: {
                github: { url: "https://api.githubcopilot.com/mcp/", headers: { Authorization: "Bearer ${GH_KEY}" } },
                linear: { url: "https://mcp.linear.app/mcp", headers: { Authorization: "Bearer ${LINEAR_KEY}" } },
            },
        }),
    )
    return root
}

/** The blockers with a tracker item. */
const onTracker = (blockers: Array<RelatedItem | LocalBlocker>) =>
    blockers.flatMap((blocker) => ("id" in blocker ? [blocker] : []))

type Graphql = (query: string, variables: Record<string, unknown>) => unknown
function api(answer: Graphql) {
    const requests: Array<{ query: string; variables: Record<string, unknown>; authorization: string }> = []
    return {
        requests,
        options: {
            projectTrusted: true,
            env: { GH_KEY: "github-key", LINEAR_KEY: "linear-key" } as NodeJS.ProcessEnv,
            fetch: (async (_url: string, init: RequestInit) => {
                const { query, variables } = JSON.parse(String(init.body))
                requests.push({
                    query,
                    variables,
                    authorization: (init.headers as Record<string, string>).Authorization,
                })
                return Response.json({ data: answer(query, variables) })
            }) as unknown as typeof fetch,
        },
    }
}

const page = <T>(nodes: T[], after: unknown, size = 1) => {
    const start = typeof after === "string" ? Number(after) : 0
    const hasNextPage = start + size < nodes.length
    return {
        nodes: nodes.slice(start, start + size),
        pageInfo: { hasNextPage, endCursor: hasNextPage ? String(start + size) : null },
    }
}

// A fake GitHub dependency graph: `edges` holds [blocked, blocker] issue numbers.
function fakeGitHub(
    issues: Record<number, Partial<{ status: string | null; state: string; stateReason: string; repo: string }>>,
) {
    const edges: Array<[number, number]> = []
    const node = (number: number) => {
        const issue = issues[number] ?? {}
        return {
            id: `I_${number}`,
            number,
            title: `Issue ${number}`,
            url: `https://github.com/example/app/issues/${number}`,
            state: issue.state ?? "OPEN",
            stateReason: issue.stateReason ?? null,
            repository: { nameWithOwner: issue.repo ?? "example/app" },
            projectItems: {
                nodes:
                    issue.status === null
                        ? []
                        : [
                              {
                                  project: { number: 3, owner: { login: "Example" } },
                                  fieldValueByName: issue.status ? { name: issue.status } : null,
                              },
                          ],
            },
        }
    }
    const fake = api((query, variables) => {
        const number = variables.number as number
        const idOf = (id: unknown) => Number(String(id).replace("I_", ""))
        if (query.includes("addBlockedBy")) {
            edges.push([idOf(variables.issueId), idOf(variables.blockingIssueId)])
            return { addBlockedBy: { issue: { id: variables.issueId } } }
        }
        if (query.includes("removeBlockedBy")) {
            const at = edges.findIndex(
                ([blocked, blocker]) =>
                    blocked === idOf(variables.issueId) && blocker === idOf(variables.blockingIssueId),
            )
            edges.splice(at, 1)
            return { removeBlockedBy: { issue: { id: variables.issueId } } }
        }
        if (!query.includes("blockedBy(") && !query.includes("blocking("))
            return { repository: { issue: node(number) } }
        assert.equal(variables.statusField, "Status")
        if (query.includes("blockedBy("))
            return {
                repository: {
                    issue: {
                        blockedBy: page(
                            edges.filter(([blocked]) => blocked === number).map(([, blocker]) => node(blocker)),
                            variables.after,
                        ),
                    },
                },
            }
        if (query.includes("blocking("))
            return {
                repository: {
                    issue: {
                        blocking: page(
                            edges.filter(([, blocker]) => blocker === number).map(([blocked]) => node(blocked)),
                            variables.after,
                        ),
                    },
                },
            }
        throw new Error("unreachable: the fake answers every query")
    })
    return { ...fake, edges }
}

describe("blocked-by relations", () => {
    it("treats only Done and Canceled as closed, on the board or off it", () => {
        const cases: Array<[ItemProgress, "open" | "closed"]> = [
            [{ kind: "board", lifecycle: "backlog" }, "open"],
            [{ kind: "board", lifecycle: "todo" }, "open"],
            [{ kind: "board", lifecycle: "inProgress" }, "open"],
            [{ kind: "board", lifecycle: "inReview" }, "open"],
            [{ kind: "board", lifecycle: "done" }, "closed"],
            [{ kind: "board", lifecycle: "canceled" }, "closed"],
            [{ kind: "native", status: null, resolution: "open" }, "open"],
            [{ kind: "native", status: "Shipped", resolution: "completed" }, "closed"],
            [{ kind: "native", status: null, resolution: "canceled" }, "closed"],
        ]
        for (const [progress, state] of cases) assert.equal(blockerState(progress), state, JSON.stringify(progress))
    })

    it("names the blocker step for each tracker item, and none without relations", () => {
        const planComment = { state: "unpublished" } as const
        const planDocument = { state: "unpublished" } as const
        const github = {
            provider: "github",
            repository: { owner: "example", repo: "app" },
            external: { issueNumber: 7 },
            planComment,
        } as const
        const issue = {
            provider: "linear",
            resource: "issue",
            external: { issueId: "uuid", identifier: "ENG-7" },
            planDocument,
        } as const
        const project = {
            provider: "linear",
            resource: "project",
            external: { projectId: "p-uuid", createdAt: "2026-10-01T09:00:00.000Z" },
            planDocument,
        } as const
        const step = (point: "start" | "finish", tracker: Parameters<typeof blockerStep>[1]) => {
            const result = blockerStep(point, tracker, "tasks/t")
            return result.state === "none" ? result.state : [result.tool, result.item]
        }
        assert.deepEqual(step("start", github), ["read_blockers", { issue: "#7" }])
        assert.deepEqual(step("finish", issue), ["read_blocked_items", { issue: "ENG-7" }])
        assert.deepEqual(step("start", project), ["read_blockers", { project: "p-uuid" }])
        const local = { provider: "local", createdAt: "2026-10-01T09:00:00.000Z" } as const
        assert.deepEqual(step("start", local), ["read_blockers", { task: "tasks/t" }], "Piton keeps those")
        assert.equal(step("finish", local), "none")
        assert.equal(step("finish", "trackerOff"), "none")
    })

    it("reads, adds, and removes GitHub issue dependencies with the board's lifecycle", async () => {
        const root = repo("github")
        try {
            const github = fakeGitHub({
                1: { status: "In Progress" },
                2: { status: "Done" },
                // Off the board: the issue's own state decides.
                3: { status: null, state: "CLOSED", stateReason: "NOT_PLANNED" },
                4: { status: null },
                // On the board with no Status, and in another repository.
                5: { status: undefined, state: "CLOSED", stateReason: "COMPLETED", repo: "other/lib" },
                9: { status: "Todo" },
            })
            const { options } = github
            for (const blocker of [1, 2, 3, 4])
                assert.deepEqual(
                    await addBlocker(root, { item: { issue: "#9" }, blocker: { issue: `#${blocker}` } }, options),
                    {
                        state: "added",
                    },
                )
            // A rerun after an uncertain outcome finishes without a second write.
            const writes = () => github.requests.filter((request) => request.query.includes("BlockedBy(input")).length
            const before = writes()
            assert.deepEqual(await addBlocker(root, { item: { issue: "#9" }, blocker: { issue: "#1" } }, options), {
                state: "exists",
            })
            assert.equal(writes(), before)
            github.edges.push([9, 5])

            const read = await readBlockers(root, { issue: "#9" }, options)
            assert.equal(read.state, "blocked")
            if (read.state !== "blocked") return
            assert.deepEqual(
                onTracker(read.open).map((item) => [item.reference, item.progress]),
                [
                    ["#1", { kind: "board", lifecycle: "inProgress" }],
                    ["#4", { kind: "native", status: null, resolution: "open" }],
                ],
            )
            assert.deepEqual(
                read.closed.map((item) => [item.reference, item.item, item.progress]),
                [
                    ["#2", { issue: "#2" }, { kind: "board", lifecycle: "done" }],
                    ["#3", { issue: "#3" }, { kind: "native", status: null, resolution: "canceled" }],
                    ["other/lib#5", null, { kind: "native", status: null, resolution: "completed" }],
                ],
            )
            // Every page was read: one blocker per page.
            assert.equal(
                github.requests.filter((request) => request.query.includes("blockedBy(")).at(-1)?.variables.after,
                "4",
            )
            assert.ok(github.requests.every((request) => request.authorization === "Bearer github-key"))

            assert.deepEqual(await removeBlocker(root, { item: { issue: "#9" }, blocker: { issue: "#4" } }, options), {
                state: "removed",
            })
            assert.deepEqual(await removeBlocker(root, { item: { issue: "#9" }, blocker: { issue: "#4" } }, options), {
                state: "absent",
            })
            assert.deepEqual(github.edges, [
                [9, 1],
                [9, 2],
                [9, 3],
                [9, 5],
            ])
        } finally {
            fs.rmSync(root, { recursive: true, force: true })
        }
    })

    it("keeps a started Task's blockers in the daemon, with waivers and local Tasks", async () => {
        const root = fs.realpathSync(repo("github"))
        try {
            const github = fakeGitHub({ 1: { status: "Todo" }, 2: { status: "Todo" }, 9: { status: "In Progress" } })
            github.edges.push([9, 1])
            const { options } = github
            const start = async (name: string, item?: number) => {
                const directory = path.join(root, ".piton/.local/tasks", name)
                fs.mkdirSync(directory, { recursive: true })
                await relations(root).workflowEntityStarted("new", {
                    directory,
                    owner: item
                        ? {
                              kind: "tracked",
                              item: { id: `github:example/app#${item}`, reference: `#${item}`, title: name },
                          }
                        : { kind: "local", title: name },
                    shape: { kind: "task", branch: { name, start: "main", target: "main" } },
                    workflow: {},
                })
                return directory
            }
            const read = async () => {
                const result = await readBlockers(root, { issue: "#9" }, options)
                return [
                    result.state,
                    result.state === "blocked" ? result.open.map((b) => b.title) : [],
                    (result.state !== "clear" && result.waived?.map((b) => b.title)) || [],
                ]
            }
            assert.deepEqual(await read(), ["blocked", ["Issue 1"], []], "not started: the tracker alone")
            assert.equal(await startedAt(root, { provider: "github", issueNumber: 9 }), undefined)

            const nine = await start("nine", 9)
            await read()
            assert.deepEqual(await waiveBlockers(root, { entityDir: nine }), { waived: ["#1"] })
            assert.deepEqual(await read(), ["waived", [], ["Issue 1"]])

            // Written to the tracker and told to the daemon; one with a local Task only to the daemon.
            await addBlocker(root, { item: { issue: "#9" }, blocker: { issue: "#2" } }, options)
            const local = await start("local")
            const writes = github.edges.length
            const add = () => addBlocker(root, { item: { issue: "#9" }, blocker: { task: local } }, options)
            assert.deepEqual([await add(), await add()], [{ state: "added" }, { state: "exists" }])
            assert.equal(github.edges.length, writes)
            const kept = await relations(root).blockers({ kind: "directory", directory: nine })
            assert.deepEqual(
                kept.map((b) => [b.kind === "task" ? b.title : b.item.reference, b.hold]),
                [
                    ["#1", "waived"],
                    ["#2", "waits"],
                    ["local", "waits"],
                ],
            )
            assert.deepEqual(await read(), ["blocked", ["Issue 2", "local"], ["Issue 1"]])

            // A local Task blocked by an issue; what's on the tracker is named by its item.
            await addBlocker(root, { item: { task: local }, blocker: { issue: "#2" } }, options)
            const own = await readBlockers(root, { task: local }, options)
            assert.deepEqual(own.state === "blocked" && own.open.map((b) => b.item), [{ issue: "#2" }])
            const remove = () => removeBlocker(root, { item: { task: local }, blocker: { issue: "#2" } }, options)
            assert.deepEqual([await remove(), await remove()], [{ state: "removed" }, { state: "absent" }])
            await assert.rejects(readBlockers(root, { task: nine }, options), /#9/)
            await assert.rejects(
                addBlocker(root, { item: { issue: "#1" }, blocker: { task: local } }, options),
                (error) => error instanceof BlockerRelationError && error.reason === "notStarted",
            )
        } finally {
            fs.rmSync(root, { recursive: true, force: true })
        }
    })

    it("answers a tracker's read and write when the daemon can't be told", async () => {
        const root = repo("github")
        setRelationTransport(() => () => Promise.reject(new Error("no daemon")))
        try {
            const github = fakeGitHub({ 1: { status: "Todo" }, 9: { status: "Todo" } })
            const added = await addBlocker(root, { item: { issue: "#9" }, blocker: { issue: "#1" } }, github.options)
            assert.deepEqual(added, { state: "added", keptState: { state: "notReported", reason: "no daemon" } })
            const read = await readBlockers(root, { issue: "#9" }, github.options)
            assert.deepEqual([read.state, read.keptState?.reason], ["blocked", "no daemon"])
        } finally {
            installFakeDaemon()
            fs.rmSync(root, { recursive: true, force: true })
        }
    })

    it("reports what shipping unblocked and what still waits", async () => {
        const root = repo("github")
        try {
            const github = fakeGitHub({
                1: { status: "Done" },
                2: { status: "Todo" },
                3: { status: "Todo" },
                4: { status: "In Progress" },
                5: { status: "Done" },
            })
            // #1 shipped; it blocked #2 (nothing else), #3 (also waits on #4), and #5 (already done).
            github.edges.push([2, 1], [3, 1], [3, 4], [5, 1])
            const result = await readBlockedItems(root, { issue: "#1" }, github.options)
            assert.deepEqual(
                result.unblocked.map((item) => item.reference),
                ["#2"],
            )
            assert.deepEqual(
                result.stillBlocked.map(({ item, open }) => [item.reference, open.map((blocker) => blocker.reference)]),
                [["#3", ["#4"]]],
            )
        } finally {
            fs.rmSync(root, { recursive: true, force: true })
        }
    })

    it("refuses relations the tracker can't hold", async () => {
        const github = repo("github")
        const linear = repo("linear")
        const off = repo("none")
        try {
            const { options } = fakeGitHub({})
            await assert.rejects(
                addBlocker(github, { item: { issue: "#2" }, blocker: { issue: "#2" } }, options),
                (error: Error & { reason?: string }) => error.reason === "self",
            )
            await assert.rejects(
                addBlocker(github, { item: { issue: "#2" }, blocker: { project: "uuid" } }, options),
                (error: Error & { reason?: string }) => error.reason === "projectOnGitHub",
            )
            await assert.rejects(readBlockers(github, { issue: "ENG-2" }, options), /`#N`/)
            await assert.rejects(
                addBlocker(linear, { item: { issue: "ENG-2" }, blocker: { project: "uuid" } }, options),
                (error: Error & { reason?: string }) => error.reason === "mixedLinear",
            )
            await assert.rejects(readBlockers(linear, { issue: "#2" }, options), /identifier/)
            await assert.rejects(readBlockers(off, { issue: "#2" }, options), /read_blockers needs the tracker/)
        } finally {
            for (const root of [github, linear, off]) fs.rmSync(root, { recursive: true, force: true })
        }
    })

    it("reads and writes Linear issue relations and Project dependencies in the right direction", async () => {
        const root = fs.realpathSync(repo("linear"))
        try {
            const issue = (identifier: string, name: string, type: string) => ({
                id: `uuid-${identifier}`,
                identifier,
                title: identifier,
                url: `https://linear.app/x/issue/${identifier}`,
                state: { name, type },
            })
            const project = (id: string, name: string, type: string) => ({
                id,
                name: `Project ${id}`,
                url: `https://linear.app/x/project/${id}`,
                status: { name, type },
            })
            const issues: Record<string, ReturnType<typeof issue>> = {
                "ENG-1": issue("ENG-1", "In Progress", "started"),
                "ENG-2": issue("ENG-2", "Shipped", "completed"),
                "ENG-3": issue("ENG-3", "Todo", "unstarted"),
                "ENG-9": issue("ENG-9", "Todo", "unstarted"),
            }
            const projects: Record<string, ReturnType<typeof project>> = {
                a: project("a", "Done", "completed"),
                b: project("b", "Paused", "paused"),
                c: project("c", "Todo", "planned"),
            }
            const issueRelations = [
                { id: "r1", type: "blocks", issue: issues["ENG-1"], relatedIssue: issues["ENG-9"] },
                { id: "r2", type: "related", issue: issues["ENG-9"], relatedIssue: issues["ENG-3"] },
                { id: "r3", type: "duplicate", issue: issues["ENG-2"], relatedIssue: issues["ENG-9"] },
            ]
            // `a` blocks `c` stored from either side; start-to-start only schedules.
            const projectRelations = [
                {
                    id: "p1",
                    type: "dependency",
                    anchorType: "end",
                    relatedAnchorType: "start",
                    project: projects.a,
                    relatedProject: projects.c,
                },
                {
                    id: "p2",
                    type: "dependency",
                    anchorType: "start",
                    relatedAnchorType: "end",
                    project: projects.c,
                    relatedProject: projects.b,
                },
                {
                    id: "p3",
                    type: "dependency",
                    anchorType: "start",
                    relatedAnchorType: "start",
                    project: projects.b,
                    relatedProject: projects.c,
                },
            ]
            const created: unknown[] = []
            const deleted: unknown[] = []
            const linear = api((query, variables) => {
                if (query.includes("issueRelationCreate")) {
                    created.push(variables.input)
                    return { issueRelationCreate: { success: true } }
                }
                if (query.includes("projectRelationCreate")) {
                    created.push(variables.input)
                    return { projectRelationCreate: { success: true } }
                }
                if (query.includes("RelationDelete")) {
                    deleted.push(variables.id)
                    return { issueRelationDelete: { success: true } }
                }
                if (!query.includes("elations(")) return { project: projects[String(variables.id)] }
                const inverse = query.includes("inverseRelations")
                const connection = inverse ? "inverseRelations" : "relations"
                if (query.includes("issue(id")) {
                    const nodes = issueRelations.filter((relation) =>
                        inverse
                            ? relation.relatedIssue.identifier === variables.id
                            : relation.issue.identifier === variables.id,
                    )
                    return { issue: { [connection]: page(nodes, variables.after) } }
                }
                const nodes = projectRelations.filter((relation) =>
                    inverse ? relation.relatedProject.id === variables.id : relation.project.id === variables.id,
                )
                return { project: { [connection]: page(nodes, variables.after) } }
            })
            const { options } = linear

            const blockers = await readBlockers(root, { issue: "ENG-9" }, options)
            assert.deepEqual(
                blockers.state === "blocked" && onTracker(blockers.open).map((item) => [item.reference, item.progress]),
                [["ENG-1", { kind: "board", lifecycle: "inProgress" }]],
            )
            const projectBlockers = await readBlockers(root, { project: "c" }, options)
            assert.equal(projectBlockers.state, "blocked")
            assert.deepEqual(
                projectBlockers.state === "blocked" && [
                    onTracker(projectBlockers.open).map((item) => [item.item, item.progress]),
                    projectBlockers.closed.map((item) => [item.item, item.progress]),
                ],
                [
                    [[{ project: "b" }, { kind: "native", status: "Paused", resolution: "open" }]],
                    [[{ project: "a" }, { kind: "board", lifecycle: "done" }]],
                ],
            )
            // A Project is kept without a reference, and read back as a Project.
            const directory = (name: string) => {
                const made = path.join(root, ".piton/.local", name)
                fs.mkdirSync(made, { recursive: true })
                return made
            }
            const [epic, local] = [directory("epics/c"), directory("tasks/local")]
            await relations(root).workflowEntityStarted("new", {
                directory: epic,
                owner: { kind: "tracked", item: { id: "linear:project:c", title: "Project c" } },
                shape: { kind: "epic", branches: { base: "main", relation: "none" } },
                workflow: {},
            })
            await relations(root).workflowEntityStarted("new", {
                directory: local,
                owner: { kind: "local", title: "local" },
                shape: { kind: "task", branch: { name: "local", start: "main", target: "main" } },
                workflow: {},
            })
            await readBlockers(root, { project: "c" }, options)
            const kept = await relations(root).blockers({ kind: "directory", directory: epic })
            assert.deepEqual(kept, [
                {
                    kind: "tracker_item",
                    item: { id: "linear:project:b", title: "Project b", url: "https://linear.app/x/project/b" },
                    hold: "waits",
                },
            ])
            const onProject = { item: { task: local }, blocker: { project: "b" } }
            assert.deepEqual(await addBlocker(root, onProject, options), { state: "added" })
            const own = await readBlockers(root, { task: local }, options)
            assert.deepEqual(own.state === "blocked" && own.open.map((b) => b.item), [{ project: "b" }])
            assert.deepEqual(await removeBlocker(root, onProject, options), { state: "removed" })

            const blockedByA = await readBlockedItems(root, { project: "a" }, options)
            assert.deepEqual(
                blockedByA.stillBlocked.map(({ item, open }) => [item.item, open.map((blocker) => blocker.item)]),
                [[{ project: "c" }, [{ project: "b" }]]],
            )

            assert.deepEqual(
                await addBlocker(root, { item: { issue: "ENG-9" }, blocker: { issue: "ENG-1" } }, options),
                {
                    state: "exists",
                },
            )
            // `related` may become `blocks`; a duplicate or a reverse `blocks` would be replaced, so it's refused.
            assert.deepEqual(
                await addBlocker(root, { item: { issue: "ENG-9" }, blocker: { issue: "ENG-3" } }, options),
                {
                    state: "added",
                },
            )
            await assert.rejects(
                addBlocker(root, { item: { issue: "ENG-9" }, blocker: { issue: "ENG-2" } }, options),
                (error: Error & { reason?: string }) => error.reason === "conflict" && /duplicate/.test(error.message),
            )
            await assert.rejects(
                addBlocker(root, { item: { issue: "ENG-1" }, blocker: { issue: "ENG-9" } }, options),
                (error: Error & { reason?: string }) =>
                    error.reason === "conflict" && /ENG-1 blocks ENG-9/.test(error.message),
            )
            assert.deepEqual(await addBlocker(root, { item: { project: "b" }, blocker: { project: "c" } }, options), {
                state: "added",
            })
            assert.deepEqual(await addBlocker(root, { item: { project: "c" }, blocker: { project: "a" } }, options), {
                state: "exists",
            })
            assert.deepEqual(created, [
                { issueId: "ENG-3", relatedIssueId: "ENG-9", type: "blocks" },
                {
                    type: "dependency",
                    projectId: "c",
                    anchorType: "end",
                    relatedProjectId: "b",
                    relatedAnchorType: "start",
                },
            ])

            assert.deepEqual(
                await removeBlocker(root, { item: { issue: "ENG-9" }, blocker: { issue: "ENG-1" } }, options),
                {
                    state: "removed",
                },
            )
            assert.deepEqual(
                await removeBlocker(root, { item: { project: "c" }, blocker: { project: "b" } }, options),
                {
                    state: "removed",
                },
            )
            // Only the start-to-start relation is left between b and c, and it doesn't block.
            assert.deepEqual(
                await removeBlocker(root, { item: { project: "b" }, blocker: { project: "c" } }, options),
                {
                    state: "absent",
                },
            )
            assert.deepEqual(deleted, ["r1", "p2"])
            assert.ok(linear.requests.every((request) => request.authorization === "linear-key"))
        } finally {
            fs.rmSync(root, { recursive: true, force: true })
        }
    })
})
