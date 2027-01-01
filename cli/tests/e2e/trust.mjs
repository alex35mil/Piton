// End-to-end tests of whose settings the daemon follows: what `piton start` and the apps are asked about a project's
// local files, which grants a running session keeps when a pull brings such a file, and what a write of settings refuses.
// Real daemon, clones, and pi on the host. Folders above a project count only below the user's home folder, which a
// sandbox can't write: they're trust-host.mjs's.
// Usage (in cli/): cargo build && node tests/e2e/trust.mjs
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

import { liveSession, piton, pitonArgs } from "./config.mjs";
import { agentRequest, cli, git, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

const LOCAL = ".piton/config.local.toml";
const ALLOW = '[tools.permissions]\nallow = ["bash(theirs *)"]\n';

function write(path, text) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
}

/// Commits `path` in a repository of its own that the source then pulls it from.
function pulled(ctx, path, text) {
    const other = join(ctx.dir, "other");
    git(ctx.dir, "clone", "-q", ctx.source, other);
    write(join(other, path), text);
    git(other, "add", "-f", path);
    git(other, "-c", "user.name=T", "-c", "user.email=t@example.org", "commit", "-qm", "settings");
    git(ctx.source, "pull", "-q", other, "HEAD");
    assert.ok(existsSync(join(ctx.source, path)));
}

const allowed = async (ctx) => JSON.parse((await cli(ctx, ["config", "get", "tools"])).out);

await runTests({
    async "a local file a pull brings is the repository's, also after it leaves Git"(ctx) {
        pulled(ctx, LOCAL, ALLOW);
        const start = ["start", ctx.source, "--source", "--host", "--title", "t", "--prompt", "hi"];
        const asked = await cli(ctx, start);
        assert.equal(asked.code, 1, asked.out);
        assert.match(asked.err, /needs your trust before a launch/);
        const status = await cli(ctx, ["trust", "status", "--json"]);
        assert.ok(status.json.trust.grants.some((g) => g.includes("config.local.toml comes with the repository")), status.out);
        assert.ok(status.json.trust.grants.some((g) => g.includes("bash(theirs *)")));
        assert.ok(!JSON.stringify(await allowed(ctx)).includes("theirs"));
        git(ctx.source, "rm", "-q", "--cached", LOCAL);
        git(ctx.source, "-c", "user.name=T", "-c", "user.email=t@example.org", "commit", "-qm", "gone");
        assert.equal((await cli(ctx, start)).code, 1, "still asked");
        assert.equal((await cli(ctx, ["trust", "deny"])).code, 0);
        assert.ok(!JSON.stringify(await allowed(ctx)).includes("theirs"), "declined");
        assert.equal((await cli(ctx, ["trust", "reset"])).code, 0);
        assert.ok(!JSON.stringify(await allowed(ctx)).includes("theirs"), "asked again, not the user's");
        const claimed = await cli(ctx, ["trust", "reset", "--local-files"]);
        assert.equal(claimed.code, 0, claimed.err);
        assert.ok(JSON.stringify(await allowed(ctx)).includes("theirs"), "the user says it's theirs");
        git(ctx.source, "add", "-f", LOCAL);
        assert.notEqual((await cli(ctx, ["trust", "reset", "--local-files"])).code, 0, "not while Git has it");
    },

    async "a local file that left Git before the daemon first looked is the repository's"(ctx) {
        const own = '[sessions.defaults]\nruntime = "host"\n' + ALLOW;
        await ctx.restart(() => {
            pulled(ctx, LOCAL, own);
            git(ctx.source, "rm", "-q", "--cached", LOCAL);
            git(ctx.source, "commit", "-q", "--amend", "--allow-empty", "-m", "amended");
        });
        const status = await cli(ctx, ["trust", "status", "--json"]);
        assert.ok(status.json.trust.grants.some((g) => g.includes("config.local.toml comes with the repository")), status.out);
        assert.ok(!JSON.stringify(await allowed(ctx)).includes("theirs"));
        // A worker follows its source's files, never its own copies.
        assert.equal((await cli(ctx, ["trust", "deny"])).code, 0);
        const created = await cli(ctx, ["worker", "create", "one", "--json"]);
        assert.equal(created.code, 0, created.err);
        const worker = created.json.worker.path;
        write(join(worker, LOCAL), own);
        const tools = await cli(ctx, ["config", "get", "tools"], worker);
        assert.ok(!tools.out.includes("theirs"), tools.out);
    },

    async "a running session loses a local file a pull brings, and keeps one the user writes"(ctx) {
        assert.equal((await cli(ctx, ["trust", "allow"])).code, 0);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const kept = async () => (await agentRequest(relay, token, { type: "facts" })).grants;
        const before = JSON.stringify(await kept());
        assert.ok(!before.includes("config.local.toml"), before);
        write(join(ctx.source, LOCAL), ALLOW);
        assert.equal(JSON.stringify(await kept()), before, "the user's own");
        git(ctx.source, "add", "-f", LOCAL);
        assert.ok(JSON.stringify(await kept()).includes("config.local.toml"), "Git has it");
        git(ctx.source, "rm", "-q", "--cached", LOCAL);
        assert.ok(JSON.stringify(await kept()).includes("config.local.toml"), "seen once");
        // The user says it's theirs: for the next launch, never for a session that lost it.
        assert.equal((await cli(ctx, ["trust", "reset", "--local-files"])).code, 0);
        assert.ok(JSON.stringify(await allowed(ctx)).includes("theirs"));
        assert.ok(JSON.stringify(await kept()).includes("config.local.toml"), "not given back");
        // One that came and left Git before the session looked is still in its history.
        assert.ok(!JSON.stringify(await kept()).includes("mcp.local.json"));
        pulled(ctx, ".piton/mcp.local.json", '{"mcpServers":{}}');
        git(ctx.source, "rm", "-q", "--cached", ".piton/mcp.local.json");
        git(ctx.source, "-c", "user.name=T", "-c", "user.email=t@example.org", "commit", "-qm", "gone");
        assert.ok(JSON.stringify(await kept()).includes("mcp.local.json"), "its history");
        c.close();
    },

    async "settings aren't written to a local file that came with the repository"(ctx) {
        const set = ["config", "set", "--local", "tools.permissions.allow", '["read"]'];
        const own = await cli(ctx, set);
        assert.equal(own.code, 0, own.err + own.out);
        pulled(ctx, ".piton/mcp.local.json", '{"mcpServers":{}}');
        assert.equal((await cli(ctx, [...set.slice(0, 4), '["write"]'])).code, 0, "another file's origin doesn't matter");
        git(ctx.source, "add", "-f", LOCAL);
        const text = readFileSync(join(ctx.source, LOCAL), "utf8");
        const refused = await cli(ctx, set);
        assert.notEqual(refused.code, 0);
        assert.match(refused.err + refused.out, /take it out of Git/);
        assert.equal(readFileSync(join(ctx.source, LOCAL), "utf8"), text);
    },

    async "an approval that can't be saved holds once, and the user is told"(ctx) {
        assert.equal((await cli(ctx, ["trust", "allow"])).code, 0);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source);
        const told = () => c.wait((l) => l.session === key && JSON.stringify(l).includes("couldn't be saved"));
        const removes = async (name) => {
            const worker = (await cli(ctx, ["worker", "create", name, "--json"])).json.worker.path;
            const deleting = agentRequest(relay, token, { type: "worker_delete", path: worker });
            await c.answer(key, await c.question(), "always", { fields: { scope: { option: "project" } } });
            await deleting;
            for (let i = 0; i < 100 && existsSync(worker); i++) await sleep(100);
            assert.ok(!existsSync(worker), "deleted either way");
        };
        write(join(ctx.source, LOCAL), "");
        git(ctx.source, "add", "-f", LOCAL);
        await removes("one");
        await told();
        assert.equal(readFileSync(join(ctx.source, LOCAL), "utf8"), "");
        git(ctx.source, "rm", "-q", "--cached", LOCAL);
        assert.equal((await cli(ctx, ["trust", "reset", "--local-files"])).code, 0);
        await removes("two");
        assert.match(readFileSync(join(ctx.source, LOCAL), "utf8"), /= "allow"/, "saved in the user's own");
        c.close();
    },

    async "a local file is the user's again though it said when to ask"(ctx) {
        pulled(ctx, LOCAL, '[trust]\nreconfirm = "never"\n');
        git(ctx.source, "rm", "-q", "--cached", LOCAL);
        git(ctx.source, "-c", "user.name=T", "-c", "user.email=t@example.org", "commit", "-qm", "gone");
        const refused = await cli(ctx, ["trust", "status"]);
        assert.notEqual(refused.code, 0);
        assert.match(refused.err, /piton trust reset --local-files/);
        const claimed = await cli(ctx, ["trust", "reset", "--local-files"]);
        assert.equal(claimed.code, 0, claimed.err);
        assert.equal((await cli(ctx, ["trust", "status"])).code, 0);
    },

    async "an app answers what a worker's failed launch asks, and it goes on"(ctx) {
        assert.equal((await cli(ctx, ["trust", "allow"])).code, 0);
        assert.equal((await cli(ctx, ["worker", "create", "fix", "--json"])).code, 0);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key } = await liveSession(c, ctx.source, { checkout: { worker: "fix" } });
        const reaches = async (check, what) => {
            for (let i = 0; i < 400; i++) {
                const entry = (await c.req("sessions.list")).sessions.find((s) => s.key === key);
                if (check(entry)) return entry;
                await sleep(50);
            }
            assert.fail(what);
        };
        await reaches((s) => s.status === "idle", "it didn't settle");
        await c.req("session.stop", { session: key });
        await reaches((s) => s.state === "stopped", "it didn't stop");
        assert.equal((await cli(ctx, ["trust", "reset"])).code, 0);
        await c.reqRaw("session.resume", { session: key });
        const failed = await reaches((s) => s.state === "failed", "it didn't ask");
        assert.equal(failed.error.kind, "trust_needed", JSON.stringify(failed));
        const { needed } = failed.error;
        const worker = join(`${ctx.source}.workers`, "fix");
        assert.deepEqual([failed.workspace, needed.source], [worker, ctx.source]);
        const answer = { workspace: failed.workspace, about: needed.about, source: needed.source, decision: "trusted", repository: needed.repository, grants: needed.grants };
        assert.equal((await c.req("trust.decide", answer)).trust.state, "trusted");
        await c.req("session.retry", { session: key });
        await reaches((s) => s.state === "live", "it doesn't go on");
        c.close();
    },

    async "an app answers for no project outside the project folders"(ctx) {
        const outside = realpathSync(mkdtempSync(join(tmpdir(), "piton-outside-")));
        try {
            git(outside, "init", "-q");
            write(join(outside, ".piton/config.toml"), ALLOW);
            const status = async () => (await cli(ctx, ["trust", "status", outside, "--json"])).json;
            const { trust, repository } = await status();
            assert.equal(trust.state, "needed");
            const c = viewClient(join(ctx.dir, "state/piton.sock"));
            const reply = await c.reqRaw("trust.decide", { workspace: outside, about: "repository", source: outside, decision: "trusted", repository, grants: trust.grants });
            assert.equal(reply.ok, false, JSON.stringify(reply));
            assert.match(reply.error, /project folder/, "refused for where it is");
            assert.equal((await status()).trust.state, "needed", "nothing was recorded");
            c.close();
        } finally {
            rmSync(outside, { recursive: true });
        }
    },

    async "only a workspace's own questions are answered"(ctx) {
        const folder = await cli(ctx, ["trust", "allow", "--folder", ctx.dir]);
        assert.notEqual(folder.code, 0);
        assert.match(folder.err + folder.out, /nothing to decide/);
        const inside = spawnSync(piton, pitonArgs(ctx.dir, ["trust", "status", ctx.source]), { env: ctx.env, encoding: "utf8" });
        assert.match(inside.stdout, /not decided/);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const answer = { workspace: ctx.source, about: "folder", source: ctx.dir, decision: "trusted", repository: 1, grants: [] };
        const other = await c.reqRaw("trust.decide", answer);
        assert.ok(!other.ok && /isn't what .* asks about/.test(other.error), JSON.stringify(other));
        // Asked by two sessions: the later answer holds, whichever it is.
        const { repository, trust } = (await cli(ctx, ["trust", "status", "--json"])).json;
        const own = { workspace: ctx.source, about: "repository", source: ctx.source, decision: "trusted", repository, grants: trust.grants };
        const mistaken = await c.reqRaw("trust.decide", { ...own, about: "folder" });
        assert.ok(!mistaken.ok && /isn't what .* asks about/.test(mistaken.error), JSON.stringify(mistaken));
        assert.ok((await c.reqRaw("trust.decide", own)).ok);
        for (const [decision, state] of [["trusted", "trusted"], ["declined", "declined"]]) {
            assert.equal((await c.req("trust.decide", { ...own, decision })).trust.state, state, "the answer");
            assert.equal((await cli(ctx, ["trust", "status", "--json"])).json.trust.state, state, "kept");
        }
        // Nothing to ask about: an answer trusts nothing that comes later.
        const none = join(ctx.dir, "none");
        git(ctx.dir, "init", "-q", none);
        await c.req("trust.decide", { workspace: none, about: "repository", source: none, decision: "trusted", repository: 1, grants: [] });
        write(join(none, ".piton/config.toml"), ALLOW);
        assert.equal((await cli(ctx, ["trust", "status", none, "--json"])).json.trust.state, "needed", "asked about what came later");
        c.close();
    },
});
