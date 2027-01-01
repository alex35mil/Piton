// End-to-end tests of a sandboxed session's project apps in the real sandbox: a run stays in it unless the user lets it out,
// an answer holds for what they saw, and what a killed daemon left is stopped in a sandbox too. The rest is project-apps.mjs.
// Usage (in cli/): cargo build && node tests/e2e/project-apps-host.mjs, or `mise run cli:test:host`.
//
// Sandboxes don't nest: inside a sandbox (`piton sandbox inside`) nothing here can apply one, so this fails at once
// there, naming the group.
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

import { piton, requireHost } from "./config.mjs";
import { agentRequest, cli, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

requireHost(piton, "project-apps-host.mjs", "it runs commands in the real sandbox, and sandboxes don't nest");

/// Outside everything a session's sandbox may write: whether a command could write here says where it ran.
const outside = join(homedir(), `.piton-apps-test-${process.pid}`);
const tries = (name) => `if touch ${outside}/${name} 2>/dev/null; then echo out >> ${name}; else echo in >> ${name}; fi`;

const runs = (more = "") => `
[apps.web]
start = '${tries("start")}; echo up; exec sleep 600'
ready = { output = "up" }
stop = '${tries("stop")}'
${more}
`;

async function prepare(ctx, config) {
    mkdirSync(outside, { recursive: true });
    writeFileSync(join(ctx.source, ".piton/config.local.toml"), config);
    const trusted = await cli(ctx, ["trust", "allow"]);
    assert.equal(trusted.code, 0, trusted.err);
    return viewClient(join(ctx.dir, "state/piton.sock"));
}

const start = (session, more = {}) =>
    agentRequest(session.relay, session.token, { type: "project_app", op: { kind: "start", name: "web", ...more } });
const stop = (session) => agentRequest(session.relay, session.token, { type: "project_app", op: { kind: "stop", name: "web" } });
const ran = (ctx, name) => readFileSync(join(ctx.source, name), "utf8").trim().split("\n");

process.on("exit", () => rmSync(outside, { recursive: true, force: true }));

await runTests({
    async "a sandboxed session's run stays in the sandbox, and leaves it only as the user allowed"(ctx) {
        const c = await prepare(ctx, runs());
        const session = await piSession(c, ctx.source, "source", "sandbox");
        const inside = await start(session);
        assert.equal(inside.run?.state.kind, "ready", JSON.stringify(inside));
        assert.equal(inside.run.host, false);
        await stop(session);
        assert.deepEqual([ran(ctx, "start"), ran(ctx, "stop")], [["in"], ["in"]]);

        // Denied: nothing runs. Always: this definition, without asking again.
        const denied = start(session, { on_host: true });
        const first = await c.question("piton:project_app:");
        assert.match(first.title, /on the host/);
        await c.answer(session.key, first, "deny", { reason: "not now" });
        assert.match((await denied).reason, /not now/);
        const allowed = start(session, { on_host: true });
        await c.answer(session.key, await c.question("piton:project_app:"), "always");
        assert.equal((await allowed).run.host, true);
        await stop(session);
        const again = await start(session, { on_host: true });
        assert.equal(again.run?.state.kind, "ready", "not asked: " + JSON.stringify(again));
        await stop(session);
        assert.deepEqual(ran(ctx, "start"), ["in", "out", "out"]);
        assert.deepEqual(ran(ctx, "stop"), ["in", "out", "out"]);

        // Another command under the same name is asked about again, and so is everything once trust is reset.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), runs("prepare = 'touch prepared'"));
        const changed = start(session, { on_host: true });
        const second = await c.question("piton:project_app:");
        assert.ok(second.details[0].lines.includes("prepare: touch prepared"));
        await c.answer(session.key, second, "deny", { reason: "changed" });
        assert.equal((await changed).type, "not_done");
        assert.ok(!existsSync(join(ctx.source, "prepared")));
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), runs());
        assert.equal((await cli(ctx, ["trust", "reset"])).code, 0);
        const forgotten = start(session, { on_host: true });
        await c.answer(session.key, await c.question("piton:project_app:"), "deny", { reason: "reset" });
        assert.equal((await forgotten).type, "not_done");
        c.close();
    },

    async "an always allowed run stays allowed at its place, and is asked about where the project moved"(ctx) {
        let c = await prepare(ctx, runs());
        const session = await piSession(c, ctx.source, "source", "sandbox");
        const allowed = start(session, { on_host: true });
        await c.answer(session.key, await c.question("piton:project_app:"), "always");
        assert.equal((await allowed).run.host, true);
        await stop(session);
        c.close();
        // The project is at a new place, and a repository with the same run is at the old one.
        const moved = `${ctx.source}-moved`;
        await ctx.restart(() => cpSync(ctx.source, moved, { recursive: true }));
        assert.equal((await cli(ctx, ["trust", "allow"], moved)).code, 0);
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        const there = await piSession(c, moved, "source", "sandbox");
        const asked = start(there, { on_host: true });
        await c.answer(there.key, await c.question("piton:project_app:"), "deny", { reason: "another place" });
        assert.match((await asked).reason, /another place/);
        const here = await piSession(c, ctx.source, "source", "sandbox");
        const again = await start(here, { on_host: true });
        assert.deepEqual([again.run?.state.kind, again.run?.host], ["ready", true], "not asked: " + JSON.stringify(again));
        await stop(here);
        c.close();
    },

    async "an always allowed run stays in once the user takes that back while the one before it stops"(ctx) {
        const [stopping, held] = ["stopping", "held"].map((name) => join(ctx.source, name));
        const slow = runs().replace("stop = '", `stop = 'touch ${stopping}; while [ -e ${held} ]; do sleep 0.1; done; `);
        const c = await prepare(ctx, slow);
        const session = await piSession(c, ctx.source, "source", "sandbox");
        const allowed = start(session, { on_host: true });
        await c.answer(session.key, await c.question("piton:project_app:"), "always");
        assert.equal((await allowed).run.host, true);
        writeFileSync(held, "");
        const again = start(session, { on_host: true, replace: true });
        for (let i = 0; i < 200 && !existsSync(stopping); i++) await sleep(50);
        assert.ok(existsSync(stopping), "the one before it doesn't stop");
        assert.equal((await cli(ctx, ["trust", "reset"])).code, 0);
        rmSync(held);
        assert.match(JSON.stringify(await again), /isn't allowed on the host any more/);
        assert.deepEqual(ran(ctx, "start"), ["out"], "only the first ran");
        c.close();
    },

    async "what a killed daemon left of a sandboxed run is stopped in a sandbox"(ctx) {
        const c = await prepare(ctx, runs());
        const session = await piSession(c, ctx.source, "source", "sandbox");
        const started = await start(session);
        assert.equal(started.run?.state.kind, "ready", JSON.stringify(started));
        c.close();
        await ctx.restart(undefined, "SIGKILL");
        assert.deepEqual(ran(ctx, "stop"), ["in"], "never on the host, though nobody watches");
    },
});
