import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { fixture } from "./incoming-pr-fixture.ts"

describe("incoming PR conflicts and history", () => {
    it("exposes conflicts in the scratch worktree and publishes after approved resolution", async () => {
        const f = fixture({ kind: "conflict" })
        try {
            await f.ready()
            const before = f.snapshot()
            const conflict = await f.rebase()
            assert.equal(conflict.phase, "rebasing")
            assert.equal(conflict.phaseValid, true)
            const scratch = path.join(f.local, "rebase")
            assert.deepEqual(conflict.conflictPaths, [path.join(scratch, "file.txt")])
            assert.match(fs.readFileSync(conflict.paths.conflictsDiff.absolute, "utf-8"), /file\.txt/)
            assert.deepEqual(f.snapshot(), before, "The checkout under review is never mid-rebase")
            assert.equal(f.forkHead(), f.head)
            await assert.rejects(f.call("restore"), /rebase is in progress/)
            fs.writeFileSync(path.join(scratch, "file.txt"), "approved combined resolution\n")
            const published = await f.call("continueRebase", { resolutionPaths: ["file.txt"] })
            assert.equal(published.phase, "fixes")
            assert.equal(published.rebase.publication.kind, "confirmed")
            assert.equal(f.forkHead(), published.baselineSha)
            assert.equal(fs.readFileSync(path.join(f.root, "file.txt"), "utf-8"), "approved combined resolution\n")
            assert.equal(published.phaseValid, true)
        } finally {
            f.close()
        }
    })

    it("continues multiple conflicts without publishing an intermediate commit", async () => {
        const f = fixture({ kind: "multiple" })
        try {
            await f.ready()
            await f.rebase()
            const scratch = path.join(f.local, "rebase")
            fs.writeFileSync(path.join(scratch, "file.txt"), "resolved first\n")
            const second = await f.call("continueRebase", { resolutionPaths: ["file.txt"] })
            assert.equal(second.phase, "rebasing")
            assert.ok(second.conflictPaths.includes(path.join(scratch, "other.txt")))
            assert.equal(f.forkHead(), f.head)
            fs.writeFileSync(path.join(scratch, "other.txt"), "resolved second\n")
            const completed = await f.call("continueRebase", { resolutionPaths: ["other.txt"] })
            assert.equal(completed.rebase.publication.kind, "confirmed")
            assert.equal(f.forkHead(), completed.baselineSha)
        } finally {
            f.close()
        }
    })

    for (const kind of ["merged", "alreadyApplied"] as const)
        it(`uses standard rebase semantics for ${kind} history`, async () => {
            const f = fixture({ kind })
            try {
                await f.ready()
                const result = await f.rebase()
                assert.equal(result.rebase.publication.kind, "confirmed")
                assert.equal(f.git(f.root, "rev-list", "--merges", `${f.target}..HEAD`), "")
                if (kind === "merged") assert.equal(f.git(f.root, "rev-list", "--count", `${f.target}..HEAD`), "3")
                else {
                    assert.equal(f.git(f.root, "rev-list", "--count", `${f.target}..HEAD`), "1")
                    assert.match(result.messages.join("\n"), /skipped previously applied commit|dropping/)
                }
            } finally {
                f.close()
            }
        })

    it("rejects escaping resolution paths and edits outside approved resolutions", async () => {
        const f = fixture({ kind: "conflict" })
        try {
            await f.ready()
            await f.rebase()
            const scratch = path.join(f.local, "rebase")
            for (const file of ["../notes.md", ".git/HEAD", path.join(scratch, "file.txt")])
                await assert.rejects(f.call("continueRebase", { resolutionPaths: [file] }), /checkout-relative/)
            fs.writeFileSync(path.join(scratch, "file.txt"), "approved resolution\n")
            fs.appendFileSync(path.join(scratch, "upstream.txt"), "unexpected\n")
            await assert.rejects(f.call("continueRebase", { resolutionPaths: ["file.txt"] }), /outside approved/)
            assert.match(fs.readFileSync(path.join(scratch, "upstream.txt"), "utf-8"), /unexpected/)
            assert.equal(f.forkHead(), f.head)
        } finally {
            f.close()
        }
    })
})
