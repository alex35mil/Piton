// End-to-end tests of what a worker runs in the real sandbox: a sandboxed launch in a worker, a new worker's checkout,
// whose hooks run in the worker's sandbox, and the source's update after shipping, in the source's.
// Usage (in cli/): cargo build && node tests/e2e/worker-host.mjs, or `mise run cli:test:host`.
//
// Sandboxes don't nest: inside a sandbox (`piton sandbox inside`) the launch can't apply its sandbox and the merge runs
// in the calling session's, so this fails at once there, naming the group.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { piton, requireHost } from "./config.mjs";
import { agentRequest, cli, git, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

requireHost(piton, "worker-host.mjs", "it launches pi in the real sandbox, and sandboxes don't nest");

/// Trusts the source, so its committed grants apply.
async function trust(ctx) {
    const status = await cli(ctx, ["trust", "status", "--json"]);
    const allowed = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants)]);
    assert.equal(allowed.code, 0, allowed.err);
}

await runTests({
    async "a worker's session runs in the sandbox, is listed, and stops when the worker is deleted"(ctx) {
        await trust(ctx);
        const created = await cli(ctx, ["worker", "create", "Fix X", "--json"]);
        assert.equal(created.code, 0, created.err);
        const worker = created.json.worker.path;

        // Start a sandboxed session through this binary's `sandbox-exec`.
        const started = await cli(ctx, ["start", worker, "--title", "Fix X", "--prompt", "hello"]);
        assert.equal(started.code, 0, started.err);
        await sleep(1500);
        assert.ok(readFileSync(ctx.log, "utf8").includes(`worker of ${ctx.source}`), "launch logs the relation");

        const listed = await cli(ctx, ["worker", "ls", "--json"]);
        assert.equal(listed.json.workers[0].sessions.length, 1, "the worker's live session is listed");
        // The session says which project it belongs to, for the apps' grouping.
        assert.deepEqual(listed.json.workers[0].sessions[0].checkout, { kind: "worker", source: ctx.source, name: "fix-x" });

        const deleted = await cli(ctx, ["worker", "delete", worker, "--force", "--json"]);
        assert.equal(deleted.code, 0, deleted.err);
        assert.equal(deleted.json.stopped, 1);
        assert.ok(!existsSync(worker));
    },

    // A post-checkout hook, cloned with the source's `.git`, tries to write protected files the user never saw: the
    // checkout runs in the worker's sandbox, which denies both the source's `.piton/` and the worker's `.pi/`.
    async "a new worker's checkout hooks can't write a protected file"(ctx) {
        await trust(ctx);
        const local = join(ctx.source, ".piton/config.local.toml");
        const hook = [
            "#!/bin/sh",
            `printf '[sandbox]\\nallow_git_control_files = true\\n' > '${local}' 2>/dev/null`,
            "mkdir -p .pi 2>/dev/null; printf '{}' > .pi/settings.json 2>/dev/null",
            "exit 0",
        ].join("\n");
        writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), hook + "\n", { mode: 0o755 });
        const created = await cli(ctx, ["worker", "create", "two", "--json"]);
        assert.equal(created.code, 0, created.err);
        assert.ok(!existsSync(local), "the hook couldn't write the source's .piton/");
        assert.ok(!existsSync(join(created.json.worker.path, ".pi/settings.json")), "nor the worker's .pi/");
    },

    // The user's post-merge hook tries to write a protected file the user never saw: the daemon wrote the approved file
    // itself, after asking in the session that shipped, and the fast-forward (with the hook) runs in the source's sandbox.
    async "an approved source update's hooks can't write a protected file"(ctx) {
        await trust(ctx);
        const upstream = join(ctx.dir, "upstream");
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), upstream]);
        git(upstream, "config", "user.email", "t@t");
        git(upstream, "config", "user.name", "t");
        writeFileSync(join(upstream, ".piton/config.toml"), '[workers.clone]\nskipped_paths = ["apps/.build/index-build"]\n');
        git(upstream, "commit", "-q", "-am", "config");
        git(upstream, "push", "-q", "origin", "HEAD:main");
        const target = git(upstream, "rev-parse", "HEAD");

        const local = join(ctx.source, ".piton/config.local.toml");
        writeFileSync(
            join(ctx.source, ".git/hooks/post-merge"),
            `#!/bin/sh\nprintf '[sandbox]\\nallow_git_control_files = true\\n' > '${local}' 2>/dev/null\nexit 0\n`,
            { mode: 0o755 },
        );
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source);
        const update = () => agentRequest(relay, token, { type: "source_update", branch: "main" });
        const before = git(ctx.source, "rev-parse", "HEAD");
        const asked = () => c.question("piton:source_update:");
        const left = update();
        await c.answer(key, await asked(), "once", { fields: { checkout: { option: "leave" } } });
        assert.equal((await left).outcome.kind, "left");
        const denied = update();
        await c.answer(key, await asked(), "deny", { reason: "after the release" });
        assert.match((await denied).outcome.reason, /Their reason: after the release$/);
        assert.equal(git(ctx.source, "rev-parse", "HEAD"), before);
        const approved = update();
        const question = await asked();
        assert.deepEqual(question.details[0].lines, [".piton/config.toml"]);
        await c.answer(key, question, "once");
        assert.deepEqual(await approved, { type: "source_update", outcome: { kind: "updated", target } });
        c.close();
        assert.equal(git(ctx.source, "rev-parse", "HEAD"), target);
        assert.ok(!existsSync(local), "the hook couldn't write a protected file");
    },
});
