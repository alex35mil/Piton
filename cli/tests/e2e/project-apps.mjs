// End-to-end tests of project apps (`[apps.<name>]`, cli/src/project_apps/) through the daemon: an agent's requests on
// agent.sock, the context line the apps show them from, the user's actions, and what a killed daemon leaves.
// Usage (in cli/): cargo build && node tests/e2e/project-apps.mjs, or `mise run cli:test:sockets`.
//
// The sessions run on the host here, as in worker.mjs. A sandboxed session's runs, and the question before one leaves the
// sandbox, need the host: project-apps-host.mjs.
import { execFileSync } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import assert from "node:assert/strict";

import { agentRequest, cli, git, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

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

/// Gives the project at `path` its runs and what they need.
function describe(path) {
    writeFileSync(join(path, ".piton/config.local.toml"), WEB);
    writeFileSync(join(path, "server.js"), SERVER);
    mkdirSync(join(path, "seeds"));
    writeFileSync(join(path, "seeds/a"), "two users");
}
async function trust(ctx, path) {
    const trusted = await cli(ctx, ["trust", "allow"], path);
    assert.equal(trusted.code, 0, trusted.err);
}
const client = (ctx) => viewClient(join(ctx.dir, "state/piton.sock"));
async function prepare(ctx) {
    describe(ctx.source);
    await trust(ctx, ctx.source);
    return client(ctx);
}
/// A second project, at `team/app`: the folder above it can be moved, with a link left in its place.
async function movable(ctx) {
    const [team, disk] = [join(ctx.dir, "team"), join(ctx.dir, "disk")];
    const path = join(team, "app");
    mkdirSync(team);
    execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), path]);
    describe(path);
    await trust(ctx, path);
    const move = () => {
        renameSync(team, disk);
        symlinkSync(disk, team);
    };
    return { team, path, moved: join(disk, "app"), move };
}
async function worker(ctx, name) {
    const created = await cli(ctx, ["worker", "create", name, "--json"]);
    assert.equal(created.code, 0, created.err);
    const { path } = created.json.worker;
    writeFileSync(join(path, "server.js"), SERVER);
    writeFileSync(join(path, "seed"), "worker");
    return path;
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
const stops = (dir) => order(dir).filter((line) => line.startsWith("stop"));
const server = (dir) => Number(readFileSync(join(dir, "pid"), "utf8"));
const ended = async (pid) => {
    for (let i = 0; i < 100 && alive(pid); i++) await sleep(50);
    assert.ok(!alive(pid), "what the daemon left still runs");
};
/// Starts `web` and returns its server's process and its port.
async function serve(session, dir, seed = "seeds/a") {
    const started = await start(session, "web", { seed });
    assert.equal(started.run?.state.kind, "ready", JSON.stringify(started));
    return { pid: server(dir), port: new URL(started.run.address).port };
}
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
        const fix = await worker(ctx, "Fix X");
        const [one, two] = [await piSession(c, ctx.source), await piSession(c, ctx.source, { worker: basename(fix) })];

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
        assert.ok(existsSync(join(fix, "launched")) && !existsSync(join(ctx.source, "launched")));

        const pid = server(fix);
        await c.req("session.stop", { session: two.key });
        assert.ok(!alive(pid), "its server ended before the stop returned");
        assert.ok(!existsSync(join(fix, "launched")), "and `stop` ran");
        assert.match(order(fix).at(-1), /^stop web_/);
        assert.ok(alive(server(ctx.source)), "the other session's runs on");
        c.close();
    },

    async "a yes to an app is for the commands that were shown"(ctx) {
        const c = await prepare(ctx);
        const fix = await worker(ctx, "Fix X");
        const [one, two] = [await piSession(c, ctx.source), await piSession(c, ctx.source, { worker: basename(fix) })];
        assert.equal((await start(one, "dev")).run.state.kind, "ready");
        const replacing = start(two, "dev", { replace: true });
        const question = await c.question("piton:project_app:");
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), WEB.replace("touch launched", "touch launched other"));
        await c.answer(two.key, question, "once");
        const refused = await replacing;
        assert.match(JSON.stringify(refused), /definition changed meanwhile/);
        assert.ok(!existsSync(join(fix, "launched")) && !existsSync(join(fix, "other")), "nothing runs");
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

    async "what's left of a worker's run is stopped in the worker, beside the source's own"(ctx) {
        const c = await prepare(ctx);
        const fix = await worker(ctx, "Fix X");
        const sessions = [await piSession(c, ctx.source), await piSession(c, ctx.source, { worker: basename(fix) })];
        const [source, clone] = [await serve(sessions[0], ctx.source), await serve(sessions[1], fix, "seed")];
        c.close();
        await ctx.restart(undefined, "SIGKILL");
        for (const { pid } of [source, clone]) await ended(pid);
        assert.equal(stops(ctx.source).length, 1);
        assert.match(stops(ctx.source)[0], new RegExp(` ${source.port} a ${ctx.source}$`));
        assert.equal(stops(fix).length, 1);
        assert.match(stops(fix)[0], new RegExp(` ${clone.port} seed ${fix}$`));
    },

    async "what's left of a run is stopped where its project moved, when that place is trusted"(ctx) {
        const { team, path, moved, move } = await movable(ctx);
        // Trust never moves by itself: the new place is trusted before the project comes there to stay.
        move();
        await trust(ctx, moved);
        rmSync(team);
        renameSync(join(ctx.dir, "disk"), team);
        const c = client(ctx);
        const { pid, port } = await serve(await piSession(c, path), path);
        c.close();
        await ctx.restart(move, "SIGKILL");
        await ended(pid);
        assert.equal(stops(moved).length, 1);
        assert.match(stops(moved)[0], new RegExp(` ${port} a `));
    },

    async "what's left of a run ends without its `stop` where its project moved and nobody trusted it"(ctx) {
        const { path, moved, move } = await movable(ctx);
        const c = client(ctx);
        const { pid } = await serve(await piSession(c, path), path);
        c.close();
        await ctx.restart(move, "SIGKILL");
        await ended(pid);
        assert.deepEqual(stops(moved), []);
        assert.match(ctx.daemon.err(), /its `stop` didn't run/);
    },

    // The link is gone by the restart: only the place the run was started in leads to it.
    async "a run of a session that followed its moved project is left, and stopped, at the new place"(ctx) {
        const { team, path, moved, move } = await movable(ctx);
        const c = client(ctx);
        const { key } = await piSession(c, path);
        await c.req("session.stop", { session: key });
        move();
        await trust(ctx, moved);
        const calls = () =>
            c.lines
                .flatMap((l) => (l.type === "snapshot" ? l.items : l.change?.item ? [l.change.item] : []))
                .filter((item) => item?.type === "tool" && item.status === "done")
                .map((item) => item.call_id);
        const before = new Set(calls());
        await c.req("session.resume", { session: key });
        const live = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key).state === "live";
        for (let i = 0; i < 400 && !(await live()); i++) await sleep(50);
        assert.ok(await live(), "it doesn't resume");
        // The stop ended the watch.
        await c.req("session.watch", { session: key });
        await c.req("session.send", { session: key, message_id: "env", text: "env" });
        const again = () => calls().find((id) => !before.has(id));
        await c.wait(() => again() !== undefined);
        const output = await c.req("session.tool_output", { session: key, call_id: again() });
        const { pid, port } = await serve({ key, ...JSON.parse(output.content[0].text) }, moved);
        const recent = (await c.req("projects.list")).recent;
        assert.ok(!JSON.stringify(recent).includes(moved), "nobody opened the new place: " + JSON.stringify(recent));
        c.close();
        await ctx.restart(() => rmSync(team), "SIGKILL");
        await ended(pid);
        assert.equal(stops(moved).length, 1);
        assert.match(stops(moved)[0], new RegExp(` ${port} a ${moved}$`));
    },

    async "what's left of a run isn't stopped in another repository that has its place"(ctx) {
        const c = await prepare(ctx);
        const fix = await worker(ctx, "Fix X");
        const { team, path, moved, move } = await movable(ctx);
        const sessions = [await piSession(c, ctx.source, { worker: basename(fix) }), await piSession(c, path)];
        const left = [await serve(sessions[0], fix, "seed"), await serve(sessions[1], path)];
        c.close();
        const [away, others] = [join(ctx.dir, "away"), join(ctx.dir, "others")];
        // Another clone of the source, trusted: only that it's another one can refuse it.
        mkdirSync(others);
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), join(others, "app")]);
        await trust(ctx, join(others, "app"));
        await ctx.restart(() => {
            // Where the worker was, a repository of its own.
            renameSync(fix, away);
            mkdirSync(fix);
            git(fix, "init", "-q", "-b", "main");
            // Where the source was, a link to the other clone.
            move();
            rmSync(team);
            symlinkSync(others, team);
        }, "SIGKILL");
        for (const { pid } of left) await ended(pid);
        for (const place of [fix, join(others, "app")]) assert.ok(!existsSync(join(place, "order")), place);
        assert.deepEqual([stops(away), stops(moved)], [[], []]);
        const refused = ctx.daemon.err().match(/its `stop` didn't run: .*/g);
        assert.equal(refused?.length, 2, ctx.daemon.err());
        for (const why of [/isn't a worker of .* any more/, /is a checkout of .* now/])
            assert.ok(refused.some((line) => why.test(line)), refused.join("\n"));
    },
});
