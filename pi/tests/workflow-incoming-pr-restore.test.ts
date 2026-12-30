import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { fixture, heldConfiguration, interruptSwitch } from "./incoming-pr-fixture.ts"

describe("incoming PR restoration and cleanup", () => {
    for (const from of ["contributorReview", "fixes"] as const)
        it(`restores a pristine ${from} review to the starting branch`, async () => {
            const f = fixture(heldConfiguration)
            try {
                const start = f.snapshot()
                await f.call("checkout")
                if (from === "fixes") await f.call("beginFixes")
                const restored = await f.call("restore")
                assert.equal(restored.phase, "restored")
                assert.deepEqual(f.snapshot(), start)
                assert.equal(f.git(f.root, "symbolic-ref", "HEAD"), "refs/heads/main")
                // A restored review can start again.
                assert.equal((await f.call("checkout")).phase, "contributorReview")
            } finally {
                f.close()
            }
        })

    it("has nothing to restore after a fetch alone", async () => {
        const f = fixture()
        try {
            await f.call("prepare")
            await assert.rejects(f.call("restore"), /No review in this checkout/)
        } finally {
            f.close()
        }
    })

    it("refuses restore over review edits and keeps them", async () => {
        const f = fixture(heldConfiguration)
        try {
            await f.ready()
            fs.appendFileSync(path.join(f.root, "file.txt"), "unpublished edit\n")
            fs.writeFileSync(path.join(f.root, "new.txt"), "new\n")
            const before = f.snapshot()
            await assert.rejects(f.call("restore"), /exactly as the tool left it/)
            assert.deepEqual(f.snapshot(), before)
            fs.writeFileSync(path.join(f.root, "file.txt"), "contributor first\n")
            fs.rmSync(path.join(f.root, "new.txt"))
            assert.equal((await f.call("restore")).phase, "restored")
        } finally {
            f.close()
        }
    })

    it("refuses a second checkout reviewing the same PR and takes over a deleted one", async () => {
        const f = fixture(heldConfiguration)
        try {
            const a = f.worker("a")
            const b = f.worker("b")
            const bStart = f.snapshot(b)
            // A fetch in one checkout claims nothing: another can check the PR out.
            await f.callIn(b, "prepare")
            await f.callIn(a, "checkout")
            fs.mkdirSync(path.join(f.local, "reviews"), { recursive: true })
            fs.writeFileSync(path.join(f.local, "reviews/evidence.md"), "kept\n")
            await assert.rejects(f.callIn(b, "checkout"), /under review in .*app\.workers\/a/)
            await assert.rejects(f.callIn(b, "inspect"), /under review in .*app\.workers\/a/)
            assert.deepEqual(f.snapshot(b), bStart)
            fs.rmSync(a, { recursive: true, force: true })
            await assert.rejects(f.callIn(b, "inspect"), /no longer exists/)
            const taken = await f.callIn(b, "checkout")
            assert.equal(taken.phase, "contributorReview")
            assert.equal(taken.location.root, b)
            assert.equal(fs.readFileSync(path.join(f.local, "reviews/evidence.md"), "utf-8"), "kept\n")
            assert.equal(taken.phaseValid, true)
        } finally {
            f.close()
        }
    })

    it("finishes a move an interruption left recorded", async () => {
        const f = fixture(heldConfiguration)
        try {
            await f.call("prepare")
            await interruptSwitch(f.temp, () => f.call("checkout"))
            assert.notEqual(f.record().moving, null, "The interrupted move stays recorded")
            const recovered = await f.call("inspect")
            assert.equal(recovered.phase, "contributorReview")
            assert.equal(recovered.phaseValid, true)
            assert.equal(f.record().moving, null)
            assert.equal(f.git(f.root, "rev-parse", "HEAD"), f.common)
            assert.equal(fs.readFileSync(path.join(f.root, "mise.toml"), "utf-8"), '[env]\nFROM = "base"\n')
        } finally {
            f.close()
        }
    })

    it("cleanup after a confirmed merge restores the checkout and never deletes it", async () => {
        const f = fixture(heldConfiguration)
        try {
            const start = f.snapshot()
            await f.ready()
            fs.mkdirSync(path.join(f.local, "reviews"), { recursive: true })
            fs.writeFileSync(path.join(f.local, "notes.md"), "private notes\n")
            const request = { completion: { kind: "forgeOnly" } }
            await assert.rejects(f.call("cleanup", request), /confirmed merge/)
            f.merged()
            const cleaned = await f.call("cleanup", request)
            assert.equal(cleaned.phase, "restored")
            assert.deepEqual(f.snapshot(), start)
            assert.equal(fs.existsSync(path.join(f.root, ".git")), true)
            assert.equal(fs.readFileSync(path.join(f.local, "notes.md"), "utf-8"), "private notes\n")
            assert.equal(f.forkHead(), f.head)
            // With no review, cleanup is a no-op and creates nothing.
            assert.equal((await f.call("cleanup", request)).cleanup.state, "notNeeded")
            assert.deepEqual(f.snapshot(), start)
        } finally {
            f.close()
        }
    })

    it("refuses cleanup over unpublished review work", async () => {
        const f = fixture()
        try {
            await f.ready()
            f.merged()
            fs.appendFileSync(path.join(f.root, "file.txt"), "unpublished work\n")
            const before = f.snapshot()
            await assert.rejects(
                f.call("cleanup", { completion: { kind: "forgeOnly" } }),
                /exactly as the tool left it/,
            )
            assert.deepEqual(f.snapshot(), before)
        } finally {
            f.close()
        }
    })
})
