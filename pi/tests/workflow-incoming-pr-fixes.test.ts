import "./host-runtime.ts"
import { writeProjectConfig } from "./config-fixture.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { kindLabels } from "./workflow-phase-fixtures.ts"
import { fixture, passThrough, withGitWrapper } from "./incoming-pr-fixture.ts"

describe("incoming PR additive fix delivery", () => {
    it("commits then separately publishes fixes and advances the managed baseline", async () => {
        const f = fixture()
        try {
            await f.ready()
            fs.appendFileSync(path.join(f.root, "file.txt"), "approved fix\n")
            const committed = await f.call("commitFixes", { paths: ["file.txt"], message: "fix: reviewed correction" })
            assert.equal(committed.phase, "committedFixes")
            assert.equal(committed.phaseValid, true)
            assert.equal(f.forkHead(), f.head, "Commit approval alone must not push")
            const resultSha = committed.fixCommit.resultSha
            assert.equal(f.git(f.root, "rev-parse", "HEAD^"), f.head)
            assert.equal(committed.git.detached, true)
            assert.equal(f.git(f.root, "rev-parse", "refs/heads/main"), f.target, "Fix commits never move a branch")
            const published = await f.call("publishFixes")
            assert.equal(published.phase, "fixes")
            assert.equal(published.baselineSha, resultSha)
            assert.equal(f.forkHead(), resultSha)
            f.evidence.response.head.sha = resultSha
            fs.appendFileSync(path.join(f.root, "file.txt"), "later draft\n")
            const inspected = await f.call("inspect")
            assert.match(fs.readFileSync(inspected.paths.fixesDiff.absolute, "utf8"), /\+later draft/)
            assert.doesNotMatch(fs.readFileSync(inspected.paths.fixesDiff.absolute, "utf8"), /\+approved fix/)
            assert.match(fs.readFileSync(inspected.paths.publishedFixesDiff.absolute, "utf8"), /\+approved fix/)
            assert.deepEqual(f.record().evidence, f.originalEvidence)
        } finally {
            f.close()
        }
    })

    it("preserves changes outside the exact approved fix paths", async () => {
        const f = fixture()
        try {
            await f.ready()
            fs.appendFileSync(path.join(f.root, "file.txt"), "approved change\n")
            fs.writeFileSync(path.join(f.root, "extra.txt"), "preserve\n")
            const before = f.snapshot()
            await assert.rejects(
                f.call("commitFixes", { paths: ["file.txt"], message: "fix: correction" }),
                /complete approved fix set/,
            )
            assert.deepEqual(f.snapshot(), before)
        } finally {
            f.close()
        }
    })

    it("recognizes an interrupted completed fix commit without creating another", async () => {
        const f = fixture()
        try {
            await f.ready()
            fs.appendFileSync(path.join(f.root, "file.txt"), "approved correction\n")
            const count = path.join(f.temp, "commit-count")
            const request = { paths: ["file.txt"], message: "fix: interrupted correction" }
            await withGitWrapper(
                f.temp,
                ["commit"],
                (real) =>
                    passThrough(
                        real,
                        "",
                        `if (result.status === 0 && args.includes('commit') && args.includes('--no-verify')) { fs.appendFileSync(${JSON.stringify(count)}, 'commit\\n'); process.kill(process.pid, 'SIGKILL'); }`,
                    ),
                async () => {
                    await assert.rejects(f.call("commitFixes", request), /Checkout preserved/)
                },
            )
            assert.equal(f.record().phase, "committingFixes")
            const resultSha = f.git(f.root, "rev-parse", "HEAD")
            const recovered = await f.call("commitFixes", request)
            assert.equal(recovered.phase, "committedFixes")
            assert.equal(recovered.fixCommit.resultSha, resultSha)
            assert.equal(fs.readFileSync(count, "utf8"), "commit\n")
            assert.equal(f.forkHead(), f.head)
        } finally {
            f.close()
        }
    })

    it("uses a normal non-forced fix push and preserves a concurrent contributor update", async () => {
        const f = fixture()
        try {
            await f.ready()
            fs.appendFileSync(path.join(f.root, "file.txt"), "approved local fix\n")
            const committed = await f.call("commitFixes", { paths: ["file.txt"], message: "fix: normal publication" })
            f.git(f.source, "checkout", "-b", "racing-fix", f.head)
            f.write(f.source, { "new-work.txt": "preserve contributor work\n" })
            f.git(f.source, "add", "new-work.txt")
            f.git(f.source, "commit", "-m", "contributor update")
            const newer = f.git(f.source, "rev-parse", "HEAD")
            f.git(f.source, "push", "--quiet", f.forkRemote, "HEAD:refs/heads/racing-fix")
            const argsFile = path.join(f.temp, "fix-push-args")
            await withGitWrapper(
                f.temp,
                ["push"],
                (real) =>
                    passThrough(
                        real,
                        `if (args.includes('push')) { fs.writeFileSync(${JSON.stringify(argsFile)}, JSON.stringify(args)); cp.execFileSync(${JSON.stringify(real)}, ['--git-dir=${f.forkRemote}', 'update-ref', 'refs/heads/main', '${newer}', '${f.head}']); }`,
                    ),
                async () => {
                    const rejected = await f.call("publishFixes")
                    assert.equal(rejected.phase, "committedFixes")
                    assert.equal(rejected.fixCommit.publication.kind, "rejected")
                },
            )
            assert.equal(f.forkHead(), newer)
            const args: string[] = JSON.parse(fs.readFileSync(argsFile, "utf8"))
            assert.ok(args.includes(`${committed.fixCommit.resultSha}:refs/heads/main`))
            assert.equal(
                args.some((arg) => arg === "--force" || arg.startsWith("--force-with-lease")),
                false,
            )
        } finally {
            f.close()
        }
    })

    it("requires exact configured Project Done proof before cleanup", async () => {
        const f = fixture()
        try {
            const values = {
                backlog: "Backlog",
                todo: "Todo",
                inProgress: "In Progress",
                inReview: "In Review",
                done: "Done",
                canceled: "Canceled",
            }
            writeProjectConfig(f.root, {
                tracker: {
                    provider: "github",
                    mcpServer: "board",
                    repository: { owner: "upstream", repo: "app" },
                    project: { owner: "board-owner", ownerType: "user", number: 2 },
                    labels: kindLabels(),
                    fields: {
                        status: { field: "Status", values },
                        phase: {
                            field: "Phase",
                            values: { planning: "Planning", execution: "Execution", selfReview: "Self-Review" },
                        },
                        priority: { scope: "project", field: "Priority", values: ["High"] },
                    },
                },
            })
            await f.ready()
            f.merged()
            await assert.rejects(f.call("cleanup", { completion: { kind: "forgeOnly" } }), /Project Done/)
            const scope = { owner: "board-owner", owner_type: "user", project_number: 2 }
            const fieldEvidence = {
                tool: "mcp__board__projects_get",
                arguments: { method: "get_project_field", ...scope, field_id: 70 },
                response: {
                    id: 70,
                    name: "Status",
                    data_type: "single_select",
                    options: Object.values(values).map((name, index) => ({ id: String(index), name })),
                },
            }
            const itemEvidence = {
                tool: "mcp__board__projects_get",
                arguments: { method: "get_project_item", ...scope, item_id: 99, field_names: ["Status"] },
                response: {
                    id: 99,
                    content_type: "PullRequest",
                    content: { repository: "upstream/app", number: 12 },
                    fields: [{ id: 70, name: "Status", value: { name: "In Review" } }],
                },
            }
            const completion = { kind: "project", fieldEvidence, itemEvidence }
            await assert.rejects(f.call("cleanup", { completion }), /Done is unconfirmed/)
            assert.equal(f.record().phase, "fixes")
            itemEvidence.response.fields[0].value.name = "Done"
            assert.equal((await f.call("cleanup", { completion })).phase, "restored")
        } finally {
            f.close()
        }
    })
})
