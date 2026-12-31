// End-to-end tests of project apps (`[apps.<name>]`, cli/src/project_apps/) through the daemon: an agent's requests on
// agent.sock, the context line the apps show them from, the user's actions, and what a killed daemon leaves.
// Usage (in cli/): cargo build && node tests/e2e/project-apps.mjs, or `mise run cli:test:sockets`.
//
// The sessions run on the host here, as in worker.mjs. A sandboxed session's runs, and the question before one leaves the
// sandbox, need the host: project-apps-host.mjs.
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import assert from "node:assert/strict";

import { agentRequest, cli, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

/// A server that answers on $PORT, and writes down what its commands got.
const WEB = `
[apps.web]
prepare = 'echo prepare >> order'
seed = 'echo "seed $(cat "$PITON_SEED")" >> order'
start = 'exec node server.js'
ports = ["PORT"]
url = "http://localhost:$PORT/"
stop = 'echo "stop $PITON_APP $PORT $(basename "$PITON_SEED") $PWD" >> order'

[apps.dev]
start = 'touch launched'
stop = 'rm -f launched'
once_per = "mac"
`;
const SERVER = `require("node:http").createServer((_, res) => res.end("hello")).listen(process.env.PORT, "127.0.0.1");
require("node:fs").writeFileSync("pid", String(process.pid));`;

async function prepare(ctx) {
    writeFileSync(join(ctx.source, ".piton/config.local.toml"), WEB);
    writeFileSync(join(ctx.source, "server.js"), SERVER);
    mkdirSync(join(ctx.source, "seeds"));
    writeFileSync(join(ctx.source, "seeds/a"), "two users");
    const trusted = await cli(ctx, ["trust", "allow"]);
    assert.equal(trusted.code, 0, trusted.err);
    return viewClient(join(ctx.dir, "state/piton.sock"));
}

const ask = (session, op) => agentRequest(session.relay, session.token, { type: "project_app", op });
const start = (session, name, more = {}) => ask(session, { kind: "start", name, ...more });
const alive = (pid) => {
    try {
        process.kill(pid, 0);
        return true;
    } catch {
        return false;
    }
};
const order = (dir) => readFileSync(join(dir, "order"), "utf8").trim().split("\n");
/// The context line that shows `session`'s run `name` in `state`, from now on or already there.
const shows = (c, session, name, state) =>
    c.wait((l) => {
        if (l.type !== "context" || l.session !== session.key) return false;
        return l.context.project_apps?.some((run) => run.name === name && run.state.kind === state);
    });

await runTests({
    async "an agent starts a run, the apps show it, and the user resets and stops it"(ctx) {
        const c = await prepare(ctx);
        const session = await piSession(c, ctx.source);
        const listed = await ask(session, { kind: "list" });
        assert.deepEqual(listed.described.map((run) => run.name), ["dev", "web"]);
        assert.deepEqual(listed.runs, []);

        const started = await start(session, "web", { seed: "seeds/a" });
        assert.equal(started.type, "project_app", JSON.stringify(started));
        assert.equal(started.run.state.kind, "ready");
        assert.equal(await (await fetch(started.run.address)).text(), "hello");
        await shows(c, session, "web", "starting");
        await shows(c, session, "web", "ready");
        assert.deepEqual(order(ctx.source), ["prepare", "seed two users"]);

        const twice = await start(session, "web");
        assert.equal(twice.refusal.kind, "yours", JSON.stringify(twice));
        const unknown = await start(session, "api");
        assert.equal(unknown.refusal.kind, "unknown");
        const outside = await start(session, "dev", { seed: "../agent/settings.json" });
        assert.equal(outside.refusal.kind, "seed");
        const reload = await ask(session, { kind: "reload", name: "web" });
        assert.match(reload.message, /no `reload` command/);

        const first = Number(readFileSync(join(ctx.source, "pid"), "utf8"));
        writeFileSync(join(ctx.source, "seeds/a"), "no users");
        const resetting = c.waitNew((l) => l.context?.project_apps?.some((run) => run.state.kind === "seeding"));
        await c.req("session.project_app", { session: session.key, name: "web", action: "reset" });
        await resetting;
        await c.waitNew((l) => l.context?.project_apps?.some((run) => run.state.kind === "ready"));
        assert.ok(!alive(first), "the app was started again");
        assert.equal(order(ctx.source).at(-1), "seed no users");
        assert.equal(await (await fetch(started.run.address)).text(), "hello", "at the same address");

        await c.req("session.project_app", { session: session.key, name: "web", action: "stop" });
        await shows(c, session, "web", "stopped");
        assert.ok(!alive(Number(readFileSync(join(ctx.source, "pid"), "utf8"))));
        const open = await c.reqRaw("session.project_app", { session: session.key, name: "web", action: "open" });
        assert.match(open.error, /isn't ready/);
        c.close();
    },

    async "a failed start says why, with its output"(ctx) {
        const c = await prepare(ctx);
        const session = await piSession(c, ctx.source);
        writeFileSync(join(ctx.source, "server.js"), 'console.error("no such module"); process.exit(3)');
        const failed = await start(session, "web", { seed: "seeds/a" });
        assert.equal(failed.run.state.kind, "failed");
        assert.equal(failed.run.state.step, "start");
        assert.match(failed.run.state.reason, /exit code 3/);
        assert.match(failed.output, /no such module/);
        assert.match((await ask(session, { kind: "logs", name: "web", lines: 50 })).text, /prepare: echo prepare/);
        c.close();
    },

    async "one holder at a time, each checkout its own, and a run ends with its session"(ctx) {
        const c = await prepare(ctx);
        const created = await cli(ctx, ["worker", "create", "Fix X", "--json"]);
        assert.equal(created.code, 0, created.err);
        const worker = created.json.worker.path;
        writeFileSync(join(worker, "server.js"), SERVER);
        writeFileSync(join(worker, "seed"), "worker");
        const [one, two] = [await piSession(c, ctx.source), await piSession(c, ctx.source, { worker: basename(worker) })];

        const webs = [await start(one, "web", { seed: "seeds/a" }), await start(two, "web", { seed: "seed" })];
        assert.deepEqual(webs.map((web) => web.run?.state.kind), ["ready", "ready"], JSON.stringify(webs));
        assert.notEqual(webs[0].run.address, webs[1].run.address, "each has a port of its own");

        // Once per Mac: refused naming the holder, until the user approves taking its place.
        assert.equal((await start(one, "dev")).run.state.kind, "ready");
        const held = await start(two, "dev");
        assert.equal(held.refusal.kind, "held");
        assert.equal(held.refusal.holder.session, one.key);
        const replacing = start(two, "dev", { replace: true });
        const question = await c.question("piton:project_app:");
        assert.match(question.title, /Replace/);
        assert.deepEqual(question.answers.map((a) => a.answer), ["once", "deny"], "never always");
        await c.answer(two.key, question, "once");
        assert.equal((await replacing).run.state.kind, "ready");
        await shows(c, one, "dev", "stopped");
        assert.ok(existsSync(join(worker, "launched")) && !existsSync(join(ctx.source, "launched")));

        const pid = Number(readFileSync(join(worker, "pid"), "utf8"));
        await c.req("session.stop", { session: two.key });
        assert.ok(!alive(pid), "its server ended before the stop returned");
        assert.ok(!existsSync(join(worker, "launched")), "and `stop` ran");
        assert.match(order(worker).at(-1), /^stop web_/);
        assert.ok(alive(Number(readFileSync(join(ctx.source, "pid"), "utf8"))), "the other session's runs on");
        c.close();
    },

    async "what a killed daemon leaves is ended at the next start, with what the run had"(ctx) {
        const c = await prepare(ctx);
        const session = await piSession(c, ctx.source);
        const started = await start(session, "web", { seed: "seeds/a" });
        assert.equal(started.run.state.kind, "ready", JSON.stringify(started));
        const pid = Number(readFileSync(join(ctx.source, "pid"), "utf8"));
        c.close();
        await ctx.restart(() => assert.ok(alive(pid), "the kill left it"), "SIGKILL");
        for (let i = 0; i < 100 && alive(pid); i++) await sleep(50);
        assert.ok(!alive(pid));
        const port = new URL(started.run.address).port;
        const stops = order(ctx.source).filter((line) => line.startsWith("stop"));
        assert.equal(stops.length, 1, "once");
        assert.match(stops[0], new RegExp(`^stop web_[0-9a-f]+ ${port} a ${ctx.source}$`));
        // Nothing is left to end at the start after it.
        appendFileSync(join(ctx.source, "order"), "restarted\n");
        await ctx.restart();
        assert.equal(order(ctx.source).at(-1), "restarted");
    },
});
