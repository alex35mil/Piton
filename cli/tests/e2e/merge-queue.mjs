// End-to-end tests of the merge queue (`cli/src/daemon/merge_queue.rs`) with the debug daemon and real pi (the faux
// model, on the host): agents that ship into the same branch take turns, and whoever is next is woken by a notice.
// Usage (in cli/): cargo build && node tests/e2e/merge-queue.mjs [test-name...], or `mise run cli:test:sockets`.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import net from "node:net";
import { join, resolve } from "node:path";
import assert from "node:assert/strict";

import { runCases, startDaemon, withDaemon } from "./cases.mjs";
import { asParts, liveSession, testEnv, writeConfig } from "./config.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const queueExt = join(root, "../pi/extensions/queue/index.ts");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function setup(dir) {
    const projects = join(dir, "Projects");
    const ws = join(projects, "ws");
    const agent = join(dir, "agent");
    mkdirSync(join(dir, "state"));
    mkdirSync(agent);
    execFileSync("git", ["init", "-q", "-b", "main", ws], { stdio: "pipe" });
    execFileSync("git", ["-C", ws, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init"]);
    writeFileSync(join(agent, "settings.json"), "{}");
    const socket = join(dir, "state/piton.sock");
    writeConfig(dir, {
        host: {
            projects: { folders: [projects] },
            development: { socket },
            logging: { file: join(dir, "piton.log") },
            pi: { args: ["-e", ext, "-e", queueExt, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: false }, fnox: { enabled: false }, tailscale: { enabled: false } },
        },
        project: { sessions: { defaults: { runtime: "host" } } },
    });
    return { dir, ws, socket, env: testEnv({ PI_CODING_AGENT_DIR: agent, PITON_FAUX_TPS: "400" }) };
}

function viewClient(ctx) {
    const sock = net.connect(ctx.socket);
    const replies = new Map();
    let buf = "";
    let n = 0;
    sock.on("data", (chunk) => {
        buf += chunk;
        let nl;
        while ((nl = buf.indexOf("\n")) >= 0) {
            const msg = JSON.parse(buf.slice(0, nl));
            buf = buf.slice(nl + 1);
            if (msg.type === "reply") replies.get(msg.id)?.(msg);
        }
    });
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: "merge", device: "mac" }) + "\n");
    const reqRaw = (type, args = {}) =>
        new Promise((res, rej) => {
            const id = `c-${++n}`;
            const late = setTimeout(() => rej(new Error(`no reply to ${type}`)), 20_000);
            replies.set(id, (r) => (clearTimeout(late), res(r)));
            sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
        });
    return {
        reqRaw,
        req: async (type, args) => {
            const reply = await reqRaw(type, args);
            if (!reply.ok) throw new Error(`${type}: ${reply.error}`);
            return reply.data;
        },
        close: () => sock.end(),
    };
}

async function until(check, what) {
    for (let i = 0; i < 400; i++) {
        const hit = await check();
        if (hit) return hit;
        await sleep(50);
    }
    throw new Error(`never: ${what}`);
}

const entryOf = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
const idle = (c, key) =>
    until(async () => {
        const entry = await entryOf(c, key);
        return entry?.state === "live" && entry.status === "idle";
    }, `session ${key} is idle`);

/// Requests as session `key`'s pi, whose newest tool call was `env`.
async function asPi(c, key) {
    const read = async () => {
        const { items } = await c.req("conversation.history", { session: key, before: Number.MAX_SAFE_INTEGER, limit: 50 });
        const call = items.findLast((i) => i.type === "tool" && i.status === "done");
        return call && (await c.req("session.tool_output", { session: key, call_id: call.call_id }));
    };
    const { token, relay } = JSON.parse((await until(read, `session ${key}'s channel`)).content[0].text);
    return (request) =>
        new Promise((resolve, reject) => {
            const sock = net.connect(relay);
            let buf = "";
            sock.on("data", (chunk) => (buf += chunk));
            sock.on("end", () => (buf ? resolve(JSON.parse(buf)) : reject(new Error("closed with no answer"))));
            sock.on("error", reject);
            sock.write(JSON.stringify({ token, request }) + "\n");
        });
}

/// Agent `n`: a session whose Task `n` ships into `target`.
async function agent(ctx, c, n, target = "main") {
    const { key, error } = await liveSession(c, ctx.ws, { title: `Agent ${n}`, prompt: "env" });
    assert.ok(key, error);
    await idle(c, key);
    const pi = await asPi(c, key);
    const directory = join(ctx.ws, `.piton/.local/tasks/${n}-t`);
    return {
        n,
        key,
        ask: () => pi({ type: "merge_turn", op: { kind: "ask", directory, repository: "o/r", target, asked_by: "ship_task" } }),
        leave: () => pi({ type: "merge_turn", op: { kind: "leave", directory } }),
        /// Runs once, to its end.
        run: async (text) => {
            await c.req("session.send", { session: key, message_id: `m-${key}-${Math.random()}`, text });
            await sleep(300);
            await idle(c, key);
        },
    };
}

const sql = (ctx, query) => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]).toString().trim();
/// The sessions told it's their turn, in order. A deleted one's notice goes with it.
const told = (ctx) =>
    sql(ctx, "SELECT to_session FROM messages WHERE json_extract(kind, '$.kind') = 'merge_turn' ORDER BY id")
        .split("\n")
        .filter(Boolean)
        .map(Number);
const toldIs = (ctx, keys) => until(() => JSON.stringify(told(ctx)) === JSON.stringify(keys), `told ${keys}; got ${told(ctx)}`);
/// pi has every notice.
const arrived = (ctx) =>
    until(
        () => sql(ctx, "SELECT COUNT(*) FROM messages WHERE json_extract(delivery, '$.state') != 'delivered'") === "0",
        "the notices arrive",
    );

const tests = {
    async "one of seven has the turn, and each merge wakes only the next"(ctx, c) {
        const agents = [];
        for (let n = 1; n <= 7; n++) agents.push(await agent(ctx, c, n));
        const answers = await Promise.all(agents.map((a) => a.ask()));
        assert.equal(answers.filter((a) => a.type === "merge_turn_yours").length, 1, JSON.stringify(answers));
        const place = (i) => (answers[i].type === "merge_turn_yours" ? 0 : answers[i].ahead);
        const line = agents.map((_, i) => i).sort((a, b) => place(a) - place(b));
        assert.deepEqual(line.map(place), [0, 1, 2, 3, 4, 5, 6]);
        assert.equal(answers[line[3]].first, `Agent ${agents[line[0]].n}`);
        assert.deepEqual(told(ctx), [], "nobody waiting is woken before a merge");
        for (let i = 0; i < 6; i++) {
            const next = agents[line[i + 1]];
            assert.deepEqual(await agents[line[i]].leave(), { type: "merge_queue_left", was: true });
            await toldIs(ctx, line.slice(1, i + 2).map((at) => agents[at].key));
            await arrived(ctx);
            await idle(c, next.key);
            assert.equal((await next.ask()).type, "merge_turn_yours");
        }
        await agents[line[6]].leave();
        assert.equal(sql(ctx, "SELECT COUNT(*) FROM merge_queues"), "0");
    },
    async "each target has its own line"(ctx, c) {
        const [a, b] = [await agent(ctx, c, 1), await agent(ctx, c, 2, "epic")];
        assert.equal((await a.ask()).type, "merge_turn_yours");
        assert.equal((await b.ask()).type, "merge_turn_yours");
    },
    async "a run that ends without a merge passes the turn on, and a waiting one keeps its place"(ctx, c) {
        const [a, b, e] = [await agent(ctx, c, 1), await agent(ctx, c, 2), await agent(ctx, c, 3)];
        for (const each of [a, b, e]) await each.ask();
        await b.run("hello");
        assert.deepEqual(told(ctx), []);
        assert.equal((await b.ask()).ahead, 1);
        await a.run("hello");
        await toldIs(ctx, [b.key]);
        assert.equal((await a.ask()).ahead, 2, "at the end of the line");
    },
    async "an open question keeps the turn until it's answered and the run ends"(ctx, c) {
        const [a, b] = [await agent(ctx, c, 1), await agent(ctx, c, 2)];
        await a.ask();
        await b.ask();
        await c.req("session.send", { session: a.key, message_id: "ask", text: "ask" });
        await until(async () => (await entryOf(c, a.key)).status === "needs_input", "it asks");
        await sleep(500);
        assert.deepEqual(told(ctx), []);
        await c.req("session.stop", { session: a.key });
        await toldIs(ctx, [b.key]);
    },
    async "a stopped agent is resumed for its turn"(ctx, c) {
        const [a, b] = [await agent(ctx, c, 1), await agent(ctx, c, 2)];
        await a.ask();
        await b.ask();
        await c.req("session.stop", { session: b.key });
        await until(async () => (await entryOf(c, b.key)).state === "stopped", "it stops");
        await a.leave();
        await toldIs(ctx, [b.key]);
        await arrived(ctx);
        assert.equal((await entryOf(c, b.key)).state, "live");
    },
    async "a deleted session leaves the line"(ctx, c) {
        const [a, b, e] = [await agent(ctx, c, 1), await agent(ctx, c, 2), await agent(ctx, c, 3)];
        for (const each of [a, b, e]) await each.ask();
        await c.req("session.stop", { session: b.key });
        await until(async () => (await c.reqRaw("session.delete", { session: b.key })).ok, "it's deleted");
        await a.leave();
        await toldIs(ctx, [e.key]);
        // One deleted with the turn passes it on at once, though no run ends.
        const f = await agent(ctx, c, 4);
        await arrived(ctx);
        await idle(c, e.key);
        assert.equal((await f.ask()).ahead, 1);
        await c.req("session.stop", { session: e.key });
        await until(async () => (await c.reqRaw("session.delete", { session: e.key })).ok, "it's deleted");
        await toldIs(ctx, [f.key]);
    },
    async "a restart of the daemon keeps the line and offers the turn again"(ctx, c) {
        const [a, b] = [await agent(ctx, c, 1), await agent(ctx, c, 2)];
        await a.ask();
        await b.ask();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        ctx.daemon = await startDaemon(ctx);
        await toldIs(ctx, [a.key]);
        const entries = JSON.parse(sql(ctx, "SELECT entries FROM merge_queues"));
        assert.deepEqual(
            entries.map((entry) => entry.agent.session),
            [a.key, b.key],
        );
    },
};

await runCases(tests, (run, dir) =>
    withDaemon(setup(dir), async (ctx) => {
        const c = viewClient(ctx);
        try {
            await run(ctx, c);
        } finally {
            c.close();
        }
    }),
);
