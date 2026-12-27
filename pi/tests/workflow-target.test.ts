import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as cp from "node:child_process"
import * as fs from "node:fs"
import * as os from "node:os"
import * as path from "node:path"
import { describe, it } from "node:test"

import { checkTarget } from "../workflows/extensions/__lib/target.ts"
import { originFixture, writes } from "./origin-fixture.ts"

/** A repository on `work`, one commit ahead of a `main` that `origin` has too. */
function fixture() {
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "workflow-target-")))
    const git = (...args: string[]) =>
        cp.execFileSync("git", args, { cwd: root, encoding: "utf8", stdio: "pipe" }).trim()
    const commit = (file: string) => {
        writes(file)(root)
        git("add", file)
        git("commit", "-qm", `add ${file}`)
    }
    git("init", "-q", "-b", "main")
    git("config", "user.email", "test@example.com")
    git("config", "user.name", "Test")
    commit("base.txt")
    const origin = originFixture(root)
    git("switch", "-qc", "work")
    commit("work.txt")
    const check = (accepted?: string) =>
        checkTarget(root, { branch: "work", target: "main", accepted, before: "merge" })
    return { root, commit, origin, check, cleanup: () => fs.rmSync(root, { recursive: true, force: true }) }
}

function moved(result: ReturnType<typeof checkTarget>) {
    assert.ok(result.state === "targetMoved", JSON.stringify(result))
    return result
}

describe("a delivered branch against its target", () => {
    it("is settled while the branch has the target's commit", () => {
        const f = fixture()
        try {
            assert.deepEqual(f.check(), { state: "settled" })
        } finally {
            f.cleanup()
        }
    })

    it("returns the commits the branch lacks and the files they changed, both paths of a rename included", () => {
        const f = fixture()
        try {
            f.origin.moveMain("add a guide", writes("guide é.md"))
            const commit = f.origin.moveMain("rename the base", (directory) =>
                fs.renameSync(path.join(directory, "base.txt"), path.join(directory, "renamed.txt")),
            )
            const result = moved(f.check())
            assert.equal(result.commit, commit)
            assert.deepEqual(
                result.commits.list.map((line) => line.slice(line.indexOf(" ") + 1)),
                ["rename the base", "add a guide"],
            )
            // The branch's own file isn't the target's change.
            assert.deepEqual(result.files, { list: ["base.txt", "guide é.md", "renamed.txt"] })
        } finally {
            f.cleanup()
        }
    })

    it("cuts a long file list and says how many it leaves out", () => {
        const f = fixture()
        try {
            f.origin.moveMain("add many", (directory) => {
                for (let i = 0; i < 205; i++) writes(`many-${i}.txt`)(directory)
            })
            const { files } = moved(f.check())
            assert.deepEqual([files.list.length, files.omitted], [200, 5])
        } finally {
            f.cleanup()
        }
    })

    it("is settled by accepting the target's commit, until the target moves past it", () => {
        const f = fixture()
        try {
            const accepted = f.origin.moveMain("docs", writes("docs.md"))
            assert.deepEqual(f.check(accepted), { state: "settled" })
            const next = f.origin.moveMain("code", writes("code.txt"))
            assert.equal(moved(f.check(accepted)).commit, next)
        } finally {
            f.cleanup()
        }
    })

    it("returns only what's newer than the round before, and stops for the user after three in a row", () => {
        const f = fixture()
        try {
            for (const round of [1, 2, 3]) {
                f.origin.moveMain(`move ${round}`, writes(`${round}.txt`))
                assert.deepEqual(moved(f.check()).files, { list: [`${round}.txt`] })
                f.origin.takeInMain()
                assert.deepEqual(f.check(), { state: "settled" })
            }
            const commit = f.origin.moveMain("move 4", writes("4.txt"))
            const stopped = f.check()
            assert.ok(stopped.state === "stop" && stopped.reason.includes(commit), JSON.stringify(stopped))
            // The user's answer goes on either way: merge as it is, or one more round.
            assert.deepEqual(f.check(commit), { state: "settled" })
            f.origin.takeInMain()
            assert.deepEqual(f.check(), { state: "settled" })
        } finally {
            f.cleanup()
        }
    })

    it("starts the count over after a fix on the branch", () => {
        const f = fixture()
        try {
            for (const round of [1, 2, 3]) {
                f.origin.moveMain(`move ${round}`, writes(`${round}.txt`))
                f.origin.takeInMain()
            }
            f.commit("fix.txt")
            f.origin.moveMain("move 4", writes("4.txt"))
            moved(f.check())
        } finally {
            f.cleanup()
        }
    })

    it("stops when origin has no such branch, and fails when origin can't be reached", () => {
        const f = fixture()
        try {
            const gone = checkTarget(f.root, { branch: "work", target: "gone", before: "submission" })
            assert.ok(gone.state === "stop" && gone.reason.includes("gone"))
            f.origin.remove()
            assert.throws(() => f.check(), /ls-remote/)
        } finally {
            f.cleanup()
        }
    })
})
