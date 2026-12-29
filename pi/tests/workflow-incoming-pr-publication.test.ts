import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { fixture, passThrough, withGitWrapper } from "./incoming-pr-fixture.ts"

describe("incoming PR addressing and publication races", () => {
    it("reports changed PR addressing through inspection while refusing mutations", async () => {
        for (const change of ["retarget", "missing-head"] as const) {
            const f = fixture()
            try {
                await f.ready()
                await f.call("observeTarget")
                const before = f.snapshot()
                if (change === "retarget") f.evidence.response.base.ref = "other-target"
                else f.evidence.response.head.repo = null as never
                const inspected = await f.call("inspect")
                assert.equal(inspected.providerAddressMatches, false)
                await assert.rejects(f.call("observeTarget"), /addressing changed/)
                await assert.rejects(
                    f.call("rebase", { targetSha: f.target, expectedHeadSha: f.head }),
                    /addressing changed/,
                )
                assert.deepEqual(f.snapshot(), before)
            } finally {
                f.close()
            }
        }
    })

    it("refuses a contributor update or a moved target after observation", async () => {
        for (const change of ["contributor", "target"] as const) {
            const f = fixture()
            try {
                await f.ready()
                await f.call("observeTarget")
                if (change === "contributor") f.contributorUpdate()
                else {
                    f.git(f.source, "checkout", "upstream")
                    f.write(f.source, { "upstream.txt": "moved again\n" })
                    f.git(f.source, "commit", "-am", "target moved again")
                    f.git(f.source, "push", "--quiet", f.baseRemote, "HEAD:refs/heads/main")
                }
                const before = f.snapshot()
                await assert.rejects(
                    f.call("rebase", { targetSha: f.target, expectedHeadSha: f.head }),
                    /changed after observation/,
                )
                assert.deepEqual(f.snapshot(), before)
            } finally {
                f.close()
            }
        }
    })

    for (const missing of [false, true])
        it(`preserves remote work when the ${missing ? "deleted" : "advanced"} contributor branch rejects the lease`, async () => {
            const f = fixture({ kind: "conflict" })
            try {
                await f.ready()
                await f.rebase()
                const changed = missing ? null : f.contributorUpdate()
                if (missing) f.git(f.forkRemote, "update-ref", "-d", "refs/heads/main")
                fs.writeFileSync(path.join(f.local, "rebase/file.txt"), "approved resolution\n")
                const rejected = await f.call("continueRebase", { resolutionPaths: ["file.txt"] })
                assert.equal(rejected.phase, "rebased")
                assert.equal(rejected.rebase.publication.kind, "rejected")
                assert.equal(rejected.rebase.publication.observedHead, changed)
                assert.equal(f.git(f.root, "rev-parse", "HEAD"), rejected.rebase.resultSha)
                const repeated = await f.call("publishRebase")
                assert.equal(repeated.rebase.leaseSha, f.head)
                assert.equal(repeated.rebase.publication.observedHead, changed)
                if (!missing) assert.equal(f.forkHead(), changed)
                await assert.rejects(f.call("restore"), /isn't published/)
            } finally {
                f.close()
            }
        })

    it("pins the lease even when a contributor pushes after the final preflight read", async () => {
        const f = fixture()
        try {
            await f.ready()
            f.git(f.source, "checkout", "-b", "racing", f.head)
            f.write(f.source, { "new-work.txt": "newer contribution\n" })
            f.git(f.source, "add", "new-work.txt")
            f.git(f.source, "commit", "-m", "contributor update during push")
            const newer = f.git(f.source, "rev-parse", "HEAD")
            f.git(f.source, "push", "--quiet", f.forkRemote, "HEAD:refs/heads/racing")
            const argsFile = path.join(f.temp, "pushed-arguments")
            await withGitWrapper(
                f.temp,
                ["push"],
                (real) =>
                    passThrough(
                        real,
                        `if (args.includes('push') && args.some(a => a.startsWith('--force-with-lease='))) { fs.writeFileSync(${JSON.stringify(argsFile)}, JSON.stringify(args)); cp.execFileSync(${JSON.stringify(real)}, ['--git-dir=${f.forkRemote}', 'update-ref', 'refs/heads/main', '${newer}', '${f.head}']); }`,
                    ),
                async () => {
                    const rejected = await f.rebase()
                    assert.equal(rejected.phase, "rebased")
                    assert.equal(rejected.rebase.publication.kind, "rejected")
                    assert.equal(rejected.rebase.publication.observedHead, newer)
                },
            )
            assert.equal(f.forkHead(), newer)
            const args: string[] = JSON.parse(fs.readFileSync(argsFile, "utf-8"))
            assert.ok(args.includes(`--force-with-lease=refs/heads/main:${f.head}`))
            assert.equal(args.includes("--force"), false)
        } finally {
            f.close()
        }
    })
})
