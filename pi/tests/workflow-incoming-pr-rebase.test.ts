import "./host-runtime.ts"

import assert from "node:assert/strict"
import * as fs from "node:fs"
import * as path from "node:path"
import { describe, it } from "node:test"

import { fixture } from "./incoming-pr-fixture.ts"

describe("incoming PR standard rebase and immediate leased update", () => {
    it("uses existing SSH authentication for fetch, observation and publication", async () => {
        const f = fixture()
        const previousSsh = process.env.GIT_SSH_COMMAND
        const previousVariant = process.env.GIT_SSH_VARIANT
        try {
            for (const remote of [f.baseRemote, f.forkRemote])
                f.git(f.root, "config", "--global", "--unset-all", `url.file://${remote}.insteadOf`)
            f.git(f.root, "config", "--global", "protocol.ssh.allow", "always")
            const realGit = (await import("node:child_process"))
                .execFileSync("which", ["git"], { encoding: "utf-8" })
                .trim()
            const ssh = path.join(f.temp, "ssh.cjs")
            const log = path.join(f.temp, "ssh-arguments.jsonl")
            fs.writeFileSync(
                ssh,
                `
const cp = require('node:child_process');
const fs = require('node:fs');
const args = process.argv.slice(2);
fs.appendFileSync(${JSON.stringify(log)}, JSON.stringify(args) + '\\n');
const command = /^(git-upload-pack|git-receive-pack) '(upstream|contributor)\\/app\\.git'$/.exec(args.at(-1));
if (args.at(-2) !== 'git@github.com' || !command) process.exit(1);
const repository = command[2] === 'upstream' ? ${JSON.stringify(f.baseRemote)} : ${JSON.stringify(f.forkRemote)};
const result = cp.spawnSync(${JSON.stringify(realGit)}, [command[1].slice(4), repository], { stdio: 'inherit', env: process.env });
process.exit(result.status ?? 1);
`,
            )
            process.env.GIT_SSH_COMMAND = `${JSON.stringify(process.execPath)} ${JSON.stringify(ssh)}`
            process.env.GIT_SSH_VARIANT = "ssh"
            const global = fs.readFileSync(f.global)
            await f.ready()
            const result = await f.rebase()
            assert.equal(result.rebase.publication.kind, "confirmed")
            assert.equal(f.forkHead(), result.rebase.resultSha)
            const calls: string[][] = fs
                .readFileSync(log, "utf-8")
                .trim()
                .split("\n")
                .map((line) => JSON.parse(line))
            assert.ok(calls.every((args) => args.at(-2) === "git@github.com"))
            for (const command of [
                "git-upload-pack 'upstream/app.git'",
                "git-upload-pack 'contributor/app.git'",
                "git-receive-pack 'contributor/app.git'",
            ])
                assert.ok(
                    calls.some((args) => args.at(-1) === command),
                    command,
                )
            assert.deepEqual(fs.readFileSync(f.global), global)
        } finally {
            if (previousSsh === undefined) delete process.env.GIT_SSH_COMMAND
            else process.env.GIT_SSH_COMMAND = previousSsh
            if (previousVariant === undefined) delete process.env.GIT_SSH_VARIANT
            else process.env.GIT_SSH_VARIANT = previousVariant
            f.close()
        }
    })

    it("rebases in a scratch worktree, updates the fork, and keeps held configuration", async () => {
        const f = fixture({ contribution: { "mise.toml": '[env]\nFROM = "contributor"\n' } })
        try {
            await f.ready()
            const observed = await f.call("observeTarget")
            assert.equal(observed.observation.targetSha, f.target)
            assert.equal(observed.observation.headSha, f.head)
            const result = await f.call("rebase", { targetSha: f.target, expectedHeadSha: f.head })
            assert.equal(result.phase, "fixes")
            assert.equal(result.phaseValid, true)
            assert.equal(result.rebase.publication.kind, "confirmed")
            assert.equal(result.rebase.leaseSha, f.head)
            assert.equal(f.forkHead(), result.baselineSha)
            assert.equal(f.git(f.root, "rev-parse", "HEAD"), result.baselineSha)
            assert.equal(f.git(f.root, "merge-base", "--is-ancestor", f.target, result.baselineSha), "")
            assert.equal(f.git(f.root, "rev-list", "--count", `${f.target}..HEAD`), "2")
            assert.equal(fs.readFileSync(path.join(f.root, "upstream.txt"), "utf-8"), "upstream addition\n")
            assert.equal(fs.readFileSync(path.join(f.root, "mise.toml"), "utf-8"), '[env]\nFROM = "base"\n')
            assert.equal(fs.existsSync(path.join(f.local, "rebase")), false, "The scratch worktree is removed")
            assert.equal(f.git(f.root, "worktree", "list", "--porcelain").match(/^worktree /gm)?.length, 1)
            assert.deepEqual(f.record().evidence, f.originalEvidence)
            assert.equal(result.providerRevision.head.sha, f.head, "No fabricated provider response after push")
            f.evidence.response.head.sha = f.forkHead()
            f.evidence.response.base.sha = f.target
            assert.equal((await f.call("inspect")).providerHeadMatchesBaseline, true)
            fs.appendFileSync(path.join(f.root, "file.txt"), "our later fix\n")
            const fixed = await f.call("inspect")
            assert.match(fs.readFileSync(fixed.paths.fixesDiff.absolute, "utf-8"), /\+our later fix/)
            assert.equal(f.forkHead(), result.baselineSha, "Later fixes are not automatically published")
        } finally {
            f.close()
        }
    })

    it("suppresses custom merge drivers, filters, hooks, signing and editor helpers", async () => {
        const f = fixture({ kind: "customDriver" })
        try {
            await f.ready()
            const marker = path.join(f.temp, "marker.sh")
            const executed = path.join(f.temp, "executed")
            fs.writeFileSync(marker, `#!/bin/sh\nprintf ran >> '${executed}'\nexit 1\n`, { mode: 0o700 })
            for (const [key, value] of [
                ["merge.blocked.driver", marker],
                ["filter.blocked.clean", marker],
                ["filter.blocked.smudge", marker],
                ["filter.blocked.process", marker],
                ["filter.blocked.required", "true"],
                ["core.editor", marker],
                ["sequence.editor", marker],
                ["commit.gpgSign", "true"],
                ["gpg.program", marker],
                ["rerere.enabled", "true"],
                ["diff.blocked.command", marker],
                ["diff.blocked.textconv", marker],
            ])
                f.git(f.root, "config", "--global", key, value)
            const hooks = path.join(f.root, ".git/hooks")
            fs.mkdirSync(hooks, { recursive: true })
            for (const name of ["pre-rebase", "post-rewrite", "pre-push", "post-checkout", "commit-msg"]) {
                fs.copyFileSync(marker, path.join(hooks, name))
                fs.chmodSync(path.join(hooks, name), 0o700)
            }
            const conflict = await f.rebase()
            assert.equal(conflict.phase, "rebasing")
            fs.writeFileSync(path.join(f.local, "rebase/file.txt"), "approved safe manual resolution\n")
            const result = await f.call("continueRebase", { resolutionPaths: ["file.txt"] })
            assert.equal(result.rebase.publication.kind, "confirmed")
            assert.equal(fs.existsSync(executed), false)
        } finally {
            f.close()
        }
    })
})
