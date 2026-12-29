// End-to-end tests of what blocks work (`cli/src/daemon/blockers.rs`) with the debug daemon and real pi (the faux model, on
// the host): the list says Blocked, and the agent is woken by a notice once nothing blocks its work any more.
// Usage (in cli/): cargo build && node tests/e2e/blockers.mjs [test-name...], or `mise run cli:test:sockets`.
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
    const origin = join(dir, "origin.git");
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin], { stdio: "pipe" });
    execFileSync("git", ["init", "-q", "-b", "main", ws], { stdio: "pipe" });
    const git = (...args) => execFileSync("git", ["-C", ws, "-c", "user.email=t@t", "-c", "user.name=t", ...args], { stdio: "pipe" });
    // Workers are cloned from the origin's branch; a session in one shows its work's stage.
    writeFileSync(join(ws, ".gitignore"), "/.piton/.local\n");
    git("add", ".");
    git("commit", "-q", "-m", "init");
    git("remote", "add", "origin", origin);
    git("push", "-q", "-u", "origin", "main");
    git("remote", "set-head", "origin", "main");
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
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: "blockers", device: "mac" }) + "\n");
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

/// A session on the local Task `name`.
async function agent(ctx, c, name) {
    const { key, error } = await liveSession(c, ctx.ws, { title: name, prompt: "env", checkout: "new_worker" });
    assert.ok(key, error);
    await idle(c, key);
    const pi = await asPi(c, key);
    const directory = join(ctx.ws, `.piton/.local/tasks/${name}`);
    const started = await pi({
        type: "workflow_entity_started",
        start: "new",
        directory,
        owner: { kind: "local", title: name },
        shape: { kind: "task", branch: { name, start: "main", target: "main" } },
        workflow: { kind: "feature" },
    });
    assert.equal(started.type, "relations", JSON.stringify(started));
    const of = { kind: "directory", directory };
    return {
        key,
        of,
        stage: (stage) => pi({ type: "workflow_entity_stage", directory, to: { stage } }),
        /// Changes what blocks `to`'s work, or only reads it.
        blockers: async (to, change) => {
            const answer = await pi({ type: "workflow_entity_blockers", of: to.of, ...(change ? { change } : {}) });
            assert.equal(answer.type, "blockers", JSON.stringify(answer));
            return answer.blockers.map((b) => [b.title, b.hold]);
        },
        shown: (stage) => until(async () => (await entryOf(c, key)).stage === stage, `${name} is ${stage}`),
    };
}

const add = (blocker) => ({ kind: "add", blocker });
/// The sessions told that nothing blocks their work, in order, once pi has every notice.
async function told(ctx) {
    const sql = (query) =>
        execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]).toString().trim();
    await until(
        () => sql("SELECT COUNT(*) FROM messages WHERE json_extract(delivery, '$.state') != 'delivered'") === "0",
        "the notices arrive",
    );
    return sql("SELECT json_extract(recipient, '$.session') FROM messages WHERE json_extract(kind, '$.kind') = 'unblocked' ORDER BY id")
        .split("\n")
        .filter(Boolean)
        .map(Number);
}

const tests = {
    async "work says Blocked until its last blocker ships, and a stopped agent is woken once"(ctx, c) {
        const [a, b, waiting] = [await agent(ctx, c, "a"), await agent(ctx, c, "b"), await agent(ctx, c, "waiting")];
        await waiting.shown("planning");
        await waiting.blockers(waiting, add(a.of));
        assert.deepEqual(await waiting.blockers(waiting, add(b.of)), [["a", "waits"], ["b", "waits"]]);
        await waiting.shown("blocked");
        await c.req("session.stop", { session: waiting.key });
        await until(async () => (await entryOf(c, waiting.key)).state === "stopped", "it's stopped");
        await waiting.shown("blocked");
        await a.stage("shipped");
        await waiting.shown("blocked");
        assert.deepEqual(await told(ctx), [], "b is left");
        await b.stage("shipped");
        await until(async () => (await told(ctx)).length === 1, "it's told");
        await idle(c, waiting.key);
        await waiting.shown("planning");
        assert.deepEqual(await told(ctx), [waiting.key]);
    },
    async "going on anyway shows the stage again, and a new blocker blocks again"(ctx, c) {
        const [a, b, waiting] = [await agent(ctx, c, "a"), await agent(ctx, c, "b"), await agent(ctx, c, "waiting")];
        await waiting.stage("implementing");
        await waiting.blockers(waiting, add(a.of));
        await waiting.shown("blocked");
        assert.deepEqual(await waiting.blockers(waiting, { kind: "waive" }), [["a", "waived"]]);
        await waiting.shown("implementing");
        await waiting.blockers(waiting, add(b.of));
        await waiting.shown("blocked");
        await a.stage("shipped");
        assert.deepEqual(await waiting.blockers(waiting), [["b", "waits"]]);
        assert.deepEqual(await told(ctx), []);
    },
    async "an agent hears when another one takes its last blocker off, not when it does itself"(ctx, c) {
        const [a, waiting] = [await agent(ctx, c, "a"), await agent(ctx, c, "waiting")];
        const remove = { kind: "remove", blocker: a.of };
        await waiting.blockers(waiting, add(a.of));
        assert.deepEqual(await waiting.blockers(waiting, remove), []);
        assert.deepEqual(await told(ctx), []);
        await waiting.blockers(waiting, add(a.of));
        await a.blockers(waiting, remove);
        await until(async () => (await told(ctx)).length === 1, "it's told");
        assert.deepEqual(await told(ctx), [waiting.key]);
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
