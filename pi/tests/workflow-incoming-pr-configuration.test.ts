import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { fixture, heldConfiguration } from "./incoming-pr-fixture.ts"

describe("incoming PR configuration and helpers", () => {
    it("releases the PR's configuration only on request and holds it again", async () => {
        const f = fixture(heldConfiguration)
        try {
            await f.call("prepare")
            await f.call("checkout")
            const released = await f.call("releaseConfiguration")
            assert.equal(released.configuration, "released")
            assert.equal(released.phaseValid, true)
            assert.match(fs.readFileSync(path.join(f.root, "mise.toml"), "utf-8"), /touch pwned/)
            assert.equal(fs.existsSync(path.join(f.root, ".envrc")), true)
            const held = await f.call("holdConfiguration")
            assert.equal(held.configuration, "held")
            assert.equal(fs.readFileSync(path.join(f.root, "mise.toml"), "utf-8"), '[env]\nFROM = "base"\n')
            assert.equal(fs.existsSync(path.join(f.root, ".envrc")), false)
            // A fix draft survives switching held configuration, and edited held files are refused.
            await f.call("beginFixes")
            fs.appendFileSync(path.join(f.root, "file.txt"), "draft\n")
            await f.call("releaseConfiguration")
            assert.match(fs.readFileSync(path.join(f.root, "file.txt"), "utf-8"), /draft/)
            fs.appendFileSync(path.join(f.root, "mise.toml"), "# maintainer\n")
            await assert.rejects(f.call("holdConfiguration"), /Held configuration has edits/)
            assert.match(fs.readFileSync(path.join(f.root, "mise.toml"), "utf-8"), /# maintainer/)
        } finally {
            f.close()
        }
    })

    it("refuses a fix to held configuration while it's held", async () => {
        const f = fixture(heldConfiguration)
        try {
            await f.ready()
            fs.appendFileSync(path.join(f.root, "mise.toml"), "# edit\n")
            await assert.rejects(
                f.call("commitFixes", { paths: ["mise.toml"], message: "fix: config" }),
                /release the PR's configuration first/,
            )
        } finally {
            f.close()
        }
    })

    // A PR's attributes can select filters and diff drivers the user configured; repository hooks run on Git writes.
    it("never runs hooks, filters, or diff helpers the contribution can select", async () => {
        const f = fixture({ base: { ".gitattributes": "*.txt filter=fixture diff=fixture\n" } })
        try {
            const marker = path.join(f.temp, "marker.sh")
            const executed = path.join(f.temp, "executed")
            fs.writeFileSync(marker, `#!/bin/sh\nprintf ran >> '${executed}'\nexit 1\n`, { mode: 0o700 })
            for (const [key, value] of [
                ["filter.fixture.process", marker],
                ["filter.fixture.clean", marker],
                ["filter.fixture.smudge", marker],
                ["filter.fixture.required", "true"],
                ["diff.external", marker],
                ["diff.fixture.command", marker],
                ["diff.fixture.textconv", marker],
            ])
                f.git(f.root, "config", "--global", key, value)
            fs.mkdirSync(path.join(f.root, ".git/hooks"), { recursive: true })
            for (const hook of ["post-checkout", "post-index-change", "reference-transaction", "pre-commit"]) {
                fs.copyFileSync(marker, path.join(f.root, ".git/hooks", hook))
                fs.chmodSync(path.join(f.root, ".git/hooks", hook), 0o700)
            }
            await f.ready()
            fs.appendFileSync(path.join(f.root, "file.txt"), "fix\n")
            await f.call("inspect")
            await f.call("commitFixes", { paths: ["file.txt"], message: "fix: helper-free" })
            assert.equal(fs.existsSync(executed), false)
        } finally {
            f.close()
        }
    })
})
