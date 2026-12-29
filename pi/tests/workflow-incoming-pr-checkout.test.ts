import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { IncomingCheckoutValidator } from "../workflows/extensions/pr/checkout.ts"
import { fixture, heldConfiguration } from "./incoming-pr-fixture.ts"

describe("incoming PR review in the current checkout", () => {
    it("fetches without a record, then stages the contribution over the merge base, keeping tool configuration", async () => {
        const f = fixture(heldConfiguration)
        try {
            const start = f.snapshot()
            const fetched = await f.call("prepare")
            assert.equal(fetched.phase, "fetched")
            assert.equal(fetched.reviewBaseSha, f.common)
            assert.deepEqual(f.snapshot(), start, "The fetch changes nothing in the checkout")
            assert.equal(fs.existsSync(path.join(f.local, "checkout.json")), false, "The fetch claims no checkout")
            assert.equal(f.git(f.root, "cat-file", "-t", f.head), "commit")
            // The head's changed files are saved for the reviewer, as they are at the head.
            assert.ok(fetched.sources.saved.includes(".piton/.local/pull-requests/12/source/file.txt"))
            assert.equal(
                fs.readFileSync(path.join(f.local, "source/file.txt"), "utf-8"),
                f.git(f.root, "show", `${f.head}:file.txt`) + "\n",
            )
            assert.match(fs.readFileSync(path.join(f.root, fetched.contributionDiff), "utf-8"), /contributor second/)
            assert.equal((await f.call("prepare")).phase, "fetched")

            const review = await f.call("checkout")
            assert.equal(review.phase, "contributorReview")
            assert.deepEqual(review.location.start, { kind: "branch", name: "main", head: f.target })
            assert.equal(review.phaseValid, true)
            assert.equal(f.git(f.root, "rev-parse", "HEAD"), f.common)
            assert.equal(review.git.detached, true)
            assert.equal(f.git(f.root, "rev-parse", "refs/heads/main"), f.target, "The starting branch never moves")
            // The staged diff is exactly the contribution.
            assert.equal(f.git(f.root, "write-tree"), f.git(f.root, "rev-parse", `${f.head}^{tree}`))
            assert.equal(f.git(f.root, "diff", "--cached", "--name-only", f.head), "")
            // Contribution files are on disk; tool and agent configuration stays at the start's version.
            assert.equal(fs.readFileSync(path.join(f.root, "file.txt"), "utf-8"), "contributor first\n")
            assert.equal(fs.readFileSync(path.join(f.root, "ignored/added.txt"), "utf-8"), "tracked ignored addition\n")
            assert.equal(fs.readFileSync(path.join(f.root, "mise.toml"), "utf-8"), '[env]\nFROM = "base"\n')
            for (const added of [".envrc", ".agents/rules/contributor.md", "docs/AGENTS.md"])
                assert.equal(fs.existsSync(path.join(f.root, added)), false, `${added} stays off disk`)
            assert.deepEqual(review.heldConfiguration.changedByPr.sort(), [
                ".agents/rules/contributor.md",
                ".envrc",
                "docs/AGENTS.md",
                "mise.toml",
            ])
            const contribution = fs.readFileSync(review.paths.contributionDiff.absolute, "utf-8")
            assert.match(contribution, /contributor second/)
            assert.match(contribution, /touch pwned/)
            assert.doesNotMatch(contribution, /upstream addition/)
            assert.equal((await f.call("checkout")).phase, "contributorReview")
            assert.equal((await f.call("inspect")).phaseValid, true)

            const fixes = await f.call("beginFixes")
            assert.equal(fixes.phase, "fixes")
            assert.equal(f.git(f.root, "rev-parse", "HEAD"), f.head)
            assert.equal(f.git(f.root, "diff", "--cached", "--name-only"), "", "Nothing staged in fixes")
            fs.appendFileSync(path.join(f.root, "file.txt"), "our fix\n")
            const draft = await f.call("inspect")
            assert.deepEqual(draft.git.changed, ["file.txt"])
            assert.match(fs.readFileSync(draft.paths.fixesDiff.absolute, "utf-8"), /\+our fix/)
            assert.doesNotMatch(fs.readFileSync(draft.paths.fixesDiff.absolute, "utf-8"), /mise/)
            await assert.rejects(f.call("checkout"), /Cannot return to contributor review/)
        } finally {
            f.close()
        }
    })

    for (const work of ["staged", "unstaged", "untracked", "ignored-overwrite", "operation"] as const)
        it(`fetches over ${work} work, and refuses its checkout without stashing or changing anything`, async () => {
            const f = fixture()
            try {
                if (work === "staged" || work === "unstaged") {
                    fs.appendFileSync(path.join(f.root, "other.txt"), "maintainer work\n")
                    if (work === "staged") f.git(f.root, "add", "other.txt")
                }
                if (work === "untracked") fs.writeFileSync(path.join(f.root, "notes.txt"), "keep\n")
                if (work === "ignored-overwrite") f.write(f.root, { "ignored/added.txt": "my local build output\n" })
                if (work === "operation") fs.writeFileSync(path.join(f.root, ".git/MERGE_HEAD"), f.common + "\n")
                const before = f.snapshot()
                assert.equal((await f.call("prepare")).phase, "fetched")
                assert.deepEqual(f.snapshot(), before, "The fetch leaves the work as it is")
                if (work === "ignored-overwrite")
                    await assert.rejects(f.call("checkout"), /can't be switched|overwritten/)
                else await assert.rejects(f.call("checkout"), /work a review would mix with or overwrite/)
                assert.equal(
                    fs.existsSync(path.join(f.local, "checkout.json")),
                    false,
                    "A refused checkout records nothing",
                )
                assert.deepEqual(f.snapshot(), before)
                assert.equal(f.git(f.root, "stash", "list"), "")
            } finally {
                f.close()
            }
        })

    it("lists binary, oversized, deleted, and submodule changes instead of saving them", async () => {
        const f = fixture({
            base: { "gone.txt": "removed by the PR\n" },
            shape: (source, git) => {
                fs.rmSync(path.join(source, "gone.txt"))
                fs.writeFileSync(path.join(source, "image.png"), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 1, 2]))
                fs.writeFileSync(path.join(source, "large.txt"), "x".repeat(256 * 1024 + 1))
                // A submodule pointer: a gitlink to a commit the fetch never downloads. Its (empty) directory keeps
                // `git add -A` from dropping the entry.
                fs.mkdirSync(path.join(source, "vendor/lib"), { recursive: true })
                git("update-index", "--add", "--cacheinfo", `160000,${"c".repeat(40)},vendor/lib`)
            },
        })
        try {
            const fetched = await f.call("prepare")
            const reasons = Object.fromEntries(
                fetched.sources.skipped.map((entry: { path: string; reason: string }) => [entry.path, entry.reason]),
            )
            assert.deepEqual(reasons, {
                "gone.txt": "deleted",
                "image.png": "binary",
                "large.txt": "tooLarge",
                "vendor/lib": "submodule",
            })
            for (const file of ["gone.txt", "image.png", "large.txt", "vendor/lib"])
                assert.equal(fs.existsSync(path.join(f.local, "source", file)), false, `${file} isn't saved`)
            assert.ok(fetched.sources.saved.includes(".piton/.local/pull-requests/12/source/file.txt"))
        } finally {
            f.close()
        }
    })

    it("checks out from the checkout as it is after the fetch, even when HEAD moved since", async () => {
        const f = fixture()
        try {
            await f.call("prepare")
            f.write(f.root, { "later.txt": "committed after the fetch\n" })
            f.git(f.root, "add", "later.txt")
            f.git(f.root, "-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-qm", "later")
            const moved = f.git(f.root, "rev-parse", "HEAD")
            const review = await f.call("checkout")
            assert.equal(review.phase, "contributorReview")
            assert.equal(review.location.start.head, moved)
            assert.equal((await f.call("restore")).phase, "restored")
            assert.equal(f.git(f.root, "rev-parse", "HEAD"), moved)
        } finally {
            f.close()
        }
    })

    it("binds to the exact revision and refuses a changed head or base", async () => {
        const f = fixture()
        try {
            f.evidence.response.head.sha = "f".repeat(40)
            await assert.rejects(f.call("prepare"), /Checkout preserved/)
            assert.equal(fs.existsSync(path.join(f.local, "checkout.json")), false)
            f.evidence.response.head.sha = f.head
            await f.call("checkout")
            const changed = f.contributorUpdate()
            const before = f.snapshot()
            f.evidence.response.head.sha = changed
            await assert.rejects(f.call("beginFixes"), /head\/revision changed/)
            f.evidence.response.head.sha = f.head
            f.evidence.response.base.sha = f.target
            await assert.rejects(f.call("beginFixes"), /base revision changed/)
            assert.deepEqual(f.snapshot(), before)
        } finally {
            f.close()
        }
    })

    it("validates actual configured provider identity before preparing", async () => {
        const f = fixture()
        try {
            const before = f.snapshot()
            for (const kind of ["server", "repository", "number", "missing-head"] as const) {
                const selected = structuredClone(f.originalEvidence)
                if (kind === "server") selected.tool = "mcp__other__pull_request_read"
                if (kind === "repository") selected.arguments.owner = "other"
                if (kind === "number") selected.response.number = 13
                if (kind === "missing-head") selected.response.head.repo = null as never
                Object.assign(f.evidence, selected)
                await assert.rejects(f.call("prepare"), /evidence|Missing head repository/)
                assert.equal(fs.existsSync(path.join(f.local, "checkout.json")), false)
            }
            assert.deepEqual(f.snapshot(), before)
        } finally {
            f.close()
        }
    })

    it("refuses inherited Git relocation before reading anything", async () => {
        const f = fixture()
        const original = process.env.GIT_INDEX_FILE
        try {
            process.env.GIT_INDEX_FILE = path.join(f.root, ".git/index")
            await assert.rejects(f.call("prepare"), /inherited Git relocation/)
        } finally {
            if (original === undefined) delete process.env.GIT_INDEX_FILE
            else process.env.GIT_INDEX_FILE = original
            f.close()
        }
    })

    it("rejects arbitrary commands, paths and caller-selected revisions in the registered schema", () => {
        const input = {
            operation: "prepare",
            reference: "#12",
            evidence: { tool: "read", arguments: {}, response: {} },
        }
        for (const extra of [
            { directory: "/tmp/other" },
            { command: "reset --hard" },
            { headSha: "a".repeat(40) },
            { approved: true },
        ])
            assert.equal(IncomingCheckoutValidator.check({ ...input, ...extra }), false)
    })
})
