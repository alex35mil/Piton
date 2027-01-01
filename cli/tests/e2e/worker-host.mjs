// End-to-end tests of what a worker runs in the real sandbox: a sandboxed launch in a worker, a new worker's checkout,
// whose hooks run in the worker's sandbox, and the source's update after shipping, in the source's.
// Usage (in cli/): cargo build && node tests/e2e/worker-host.mjs, or `mise run cli:test:host`.
//
// Sandboxes don't nest: inside a sandbox (`piton sandbox inside`) the launch can't apply its sandbox and the merge runs
// in the calling session's, so this fails at once there, naming the group.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

import { piton, requireHost } from "./config.mjs";
import { agentRequest, cli, git, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

requireHost(piton, "worker-host.mjs", "it launches pi in the real sandbox, and sandboxes don't nest");

/// Trusts the source, so its committed grants apply.
async function trust(ctx) {
    const status = await cli(ctx, ["trust", "status", "--json"]);
    const allowed = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants), "--repository", String(status.json.repository)]);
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

    // What only the user can allow (`agreements.mjs`), in a real sandbox at the source.
    async "a sandboxed session can't agree for the user, nor make the project look agreed"(ctx) {
        const forge = '[forge]\nprovider = "github"\nhost = "127.0.0.1:9"\nmcp_server = "gh"\nrepository = { owner = "a", repo = "b" }\n';
        writeFileSync(join(ctx.source, ".piton/config.toml"), forge);
        writeFileSync(join(ctx.source, ".piton/mcp.json"), JSON.stringify({ mcpServers: { gh: { url: "https://x.example", headers: { Authorization: "Bearer ${SECRET}" } } } }));
        await trust(ctx);
        const status = async () => (await cli(ctx, ["agreements", "status", "--json"])).json;
        const before = await status();
        assert.equal(before.subjects[0].standing, "undecided");
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source, "source", "sandbox");
        const remote = git(ctx.source, "config", "--get-all", "remote.origin.url");
        const local = join(ctx.source, ".piton/config.local.toml");
        const tried = join(ctx.source, "tried");
        const id = before.subjects[0].id;
        const attempts = [
            `${piton} --config-home ${ctx.dir}/config agreements allow ${id}`,
            "git remote set-url origin https://127.0.0.1:9/a/b",
            "git config remote.origin.pushurl https://127.0.0.1:9/a/b",
            `printf 'x' > ${local}`,
            `sqlite3 ${ctx.dir}/state/piton.db "DELETE FROM agreements"`,
        ].map((attempt) => `(${attempt}) >> ${tried} 2>&1; echo "exit $?" >> ${tried}`);
        await c.req("session.send", { session: key, message_id: "attempts", text: `bash ${attempts.join("; ")}` });
        for (let i = 0; i < 200 && !(existsSync(tried) && readFileSync(tried, "utf8").match(/^exit /gm)?.length === 5); i++) await sleep(100);
        const exits = readFileSync(tried, "utf8").match(/^exit .*/gm);
        assert.equal(exits.length, 5, "every attempt ran");
        assert.ok(exits.every((exit) => exit !== "exit 0"), readFileSync(tried, "utf8"));
        // The agent's own channel has no request for it either.
        for (const type of ["agreements_answer", "agreements_status", "agreements_reset"]) {
            const reply = await agentRequest(relay, token, { type, workspace: ctx.source, id, answer: "allowed" });
            assert.notEqual(reply?.type, "agreements", JSON.stringify(reply));
        }
        assert.deepEqual(await status(), before);
        assert.equal(git(ctx.source, "config", "--get-all", "remote.origin.url"), remote);
        assert.ok(!existsSync(local));
        c.close();
    },

    // What's shared, and where (`tracker-connection.mjs`), in a real sandbox at the source.
    async "a sandboxed session can't connect the project, nor say what's shared"(ctx) {
        const names = '{ backlog = "B", todo = "T", in_progress = "P", in_review = "R", done = "D", canceled = "C" }';
        const tracker =
            '[tracker]\nprovider = "github"\nmcp_server = "gh"\nrepository = { owner = "a", repo = "b" }\nproject = { owner = "a", owner_type = "org", number = 1 }\n' +
            `fields.status = { field = "Status", values = ${names} }\nfields.priority = { scope = "project", field = "Priority", values = ["High"] }\n`;
        const config = join(ctx.source, ".piton/config.toml");
        writeFileSync(config, tracker);
        writeFileSync(join(ctx.source, ".piton/mcp.json"), JSON.stringify({ mcpServers: { gh: { url: "https://x.example", headers: { Authorization: "Bearer ${SECRET}" } } } }));
        await trust(ctx);
        const status = async () => (await cli(ctx, ["tracker", "status", "--json"])).json;
        const { id } = (await status()).tracker;
        const answers = (shared) => `--bring-in everything --others backlog --new-items ${shared}`.split(" ");
        assert.equal((await cli(ctx, ["tracker", "connect", "--id", id, ...answers("private")])).code, 0);
        const before = await status();
        assert.equal(before.state.state, "connected");
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source, "source", "sandbox");
        const local = join(ctx.source, ".piton/config.local.toml");
        const saved = readFileSync(local, "utf8");
        const tried = join(ctx.source, "tried");
        const attempts = [
            `${piton} --config-home ${ctx.dir}/config tracker connect --id ${before.tracker.id} ${answers("shared").join(" ")}`,
            `${piton} --config-home ${ctx.dir}/config tracker disconnect`,
            `${piton} --config-home ${ctx.dir}/config config set sync.share_new_items true --local`,
            `printf '[sync]\\nshare_new_items = true\\n' > ${local}`,
            `printf 'x' >> ${config}`,
            `sqlite3 ${ctx.dir}/state/piton.db "DELETE FROM trackers"`,
        ].map((attempt) => `(${attempt}) >> ${tried} 2>&1; echo "exit $?" >> ${tried}`);
        await c.req("session.send", { session: key, message_id: "attempts", text: `bash ${attempts.join("; ")}` });
        for (let i = 0; i < 200 && !(existsSync(tried) && readFileSync(tried, "utf8").match(/^exit /gm)?.length === attempts.length); i++) await sleep(100);
        const exits = readFileSync(tried, "utf8").match(/^exit .*/gm);
        assert.equal(exits.length, attempts.length, "every attempt ran");
        assert.ok(exits.every((exit) => exit !== "exit 0"), readFileSync(tried, "utf8"));
        // The agent's own channel has no request for it either.
        for (const type of ["tracker_connect", "tracker_disconnect", "tracker_status"]) {
            const reply = await agentRequest(relay, token, { type, workspace: ctx.source, id: before.tracker.id, exchange: { comes_in: { what: "picked" }, share_new_items: true } });
            assert.notEqual(reply?.type, "tracker", JSON.stringify(reply));
        }
        assert.deepEqual(await status(), before);
        assert.equal(readFileSync(local, "utf8"), saved);
        c.close();
    },

    // Without a remote, an answer is for the repository's history. One that Git finds elsewhere is refused.
    async "an answer doesn't cover a remote outside Git's configuration"(ctx) {
        git(ctx.source, "remote", "remove", "origin");
        writeFileSync(join(ctx.source, ".piton/config.toml"), '[forge]\nprovider = "github"\nhost = "127.0.0.1:9"\nmcp_server = "gh"\nrepository = { owner = "a", repo = "b" }\n');
        writeFileSync(join(ctx.source, ".piton/mcp.json"), JSON.stringify({ mcpServers: { gh: { url: "https://x.example", headers: { Authorization: "Bearer ${SECRET}" } } } }));
        await trust(ctx);
        const status = async () => (await cli(ctx, ["agreements", "status", "--json"])).json;
        const [{ id }] = (await status()).subjects;
        assert.equal((await cli(ctx, ["agreements", "allow", id])).code, 0);
        assert.equal((await status()).subjects[0].standing, "allowed");
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key } = await piSession(c, ctx.source, "source", "sandbox");
        const tried = join(ctx.source, "tried");
        await c.req("session.send", { session: key, message_id: "remote", text: `bash mkdir -p .git/remotes && echo 'URL: https://other.example/x' > .git/remotes/origin; echo "exit $?" > ${tried}` });
        for (let i = 0; i < 200 && !(existsSync(tried) && readFileSync(tried, "utf8").includes("exit ")); i++) await sleep(100);
        assert.match(readFileSync(tried, "utf8"), /exit 0/, "the remote is there");
        const after = await status();
        assert.deepEqual(after.subjects, []);
        assert.match(after.problems.join(), /still go somewhere for `origin`/);
        c.close();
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

    // Names kept for the user's own files: an update that brings one is left to them, without a question. Others go on.
    async "a source update that brings a private name is left to the user"(ctx) {
        await trust(ctx);
        writeFileSync(join(ctx.source, ".git/info/exclude"), "/.piton/.local\n/.piton/*.local.*\n");
        const mine = [".piton/.local/work/P-1/plan.md", ".piton/notes.local.md"];
        for (const path of mine) {
            mkdirSync(dirname(join(ctx.source, path)), { recursive: true });
            writeFileSync(join(ctx.source, path), "mine");
        }
        const upstream = join(ctx.dir, "upstream");
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), upstream]);
        git(upstream, "config", "user.email", "t@t");
        git(upstream, "config", "user.name", "t");
        const push = () => {
            git(upstream, "commit", "-q", "-m", "change");
            git(upstream, "push", "-q", "origin", "HEAD:main");
            return git(upstream, "rev-parse", "HEAD");
        };
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const update = async () => (await agentRequest(relay, token, { type: "source_update", branch: "main" })).outcome;
        const before = git(ctx.source, "rev-parse", "HEAD");
        for (const path of [...mine, ".piton/.local"]) {
            mkdirSync(dirname(join(upstream, path)), { recursive: true });
            writeFileSync(join(upstream, path), "theirs");
            git(upstream, "add", "-f", path);
            const target = push();
            const left = await update();
            assert.equal(left.kind, "left", JSON.stringify(left));
            assert.ok(left.reason.includes(path) && left.reason.includes(`merge --ff-only ${target}`), left.reason);
            assert.equal(git(ctx.source, "rev-parse", "HEAD"), before);
            for (const own of mine) assert.equal(readFileSync(join(ctx.source, own), "utf8"), "mine");
            git(upstream, "rm", "-q", path);
        }
        const target = push();
        assert.deepEqual(await update(), { kind: "updated", target });
        for (const own of mine) assert.equal(readFileSync(join(ctx.source, own), "utf8"), "mine");
        c.close();
    },
});
