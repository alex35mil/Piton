import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { fixture, interruptSwitch, passThrough, withGitWrapper } from "./incoming-pr-fixture.ts"

describe("incoming PR preservation and recovery", () => {
    for (const dirty of ["tracked", "staged", "untracked"] as const)
        it(`refuses ${dirty} work before starting rebase`, async () => {
            const f = fixture()
            try {
                await f.ready()
                await f.call("observeTarget")
                if (dirty === "untracked") fs.writeFileSync(path.join(f.root, "new.txt"), "preserve this\n")
                else {
                    fs.appendFileSync(path.join(f.root, "file.txt"), "preserve this\n")
                    if (dirty === "staged") f.git(f.root, "add", "file.txt")
                }
                const before = f.snapshot()
                await assert.rejects(
                    f.call("rebase", { targetSha: f.target, expectedHeadSha: f.head }),
                    /exactly as the tool left it/,
                )
                assert.deepEqual(f.snapshot(), before)
                assert.equal(f.forkHead(), f.head)
            } finally {
                f.close()
            }
        })

    it("reconciles a lost push response against the actual remote without repeating the push", async () => {
        const f = fixture()
        try {
            await f.ready()
            const pushed = path.join(f.temp, "push-count")
            const failRead = path.join(f.temp, "fail-read-once")
            await withGitWrapper(
                f.temp,
                ["ls-remote", "push"],
                (real) =>
                    passThrough(
                        real,
                        `if (args.includes('ls-remote') && fs.existsSync(${JSON.stringify(failRead)})) { fs.unlinkSync(${JSON.stringify(failRead)}); process.exit(1); }`,
                        `if (result.status === 0 && args.includes('push')) { fs.appendFileSync(${JSON.stringify(pushed)}, 'push\\n'); fs.writeFileSync(${JSON.stringify(failRead)}, '1'); process.exit(1); }`,
                    ),
                async () => {
                    const uncertain = await f.rebase()
                    assert.equal(uncertain.phase, "rebased")
                    assert.equal(uncertain.rebase.publication.kind, "attempted")
                    assert.equal(f.forkHead(), uncertain.rebase.resultSha)
                    f.evidence.response.head.sha = uncertain.rebase.resultSha
                    f.evidence.response.base.sha = f.target
                    const recovered = await f.call("publishRebase")
                    assert.equal(recovered.phase, "fixes")
                    assert.equal(recovered.rebase.publication.kind, "confirmed")
                },
            )
            assert.equal(fs.readFileSync(pushed, "utf-8"), "push\n")
        } finally {
            f.close()
        }
    })

    it("recovers a rebase result whose checkout move was interrupted", async () => {
        const f = fixture()
        try {
            await f.ready()
            await interruptSwitch(f.temp, () => f.rebase())
            assert.equal(f.record().phase, "rebased")
            assert.notEqual(f.record().moving, null)
            assert.equal(f.forkHead(), f.head, "Nothing is pushed before the checkout holds the result")
            const recovered = await f.call("inspect")
            assert.equal(recovered.phaseValid, true)
            assert.equal(f.record().moving, null)
            const published = await f.call("publishRebase")
            assert.equal(published.phase, "fixes")
            assert.equal(f.forkHead(), published.baselineSha)
        } finally {
            f.close()
        }
    })
})
