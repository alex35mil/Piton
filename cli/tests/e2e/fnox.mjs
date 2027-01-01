// End-to-end tests of launching pi behind fnox's credential proxy, with a fake fnox (tests/fixtures/fake-fnox.sh)
// against real pi with the faux extension. Host mode: a sandboxed session can't start a sandboxed pi, so the sandbox
// checks (writable fnox files, the keychain) are unit tests.
// Usage (in cli/): cargo build && node tests/e2e/fnox.mjs [test-name...], or `mise run cli:test`.
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

import { holding, tokenProject } from "./agreed-server.mjs";
import { statesOf } from "./questions.mjs";
import { runCases, startDaemon, withDaemon } from "./cases.mjs";
import { asParts, liveSession, newSession, piton, pitonArgs, projectID, testEnv, writeConfig } from "./config.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const fakeFnox = join(root, "tests/fixtures/fake-fnox.sh");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// `fnox`: the `[integrations.fnox]` table. `files`: the workspace's files, which steer the fake fnox. `project`: the global
/// `config.toml`. `mise`: run mise for the workspace's environment (its `mise.toml` in `files`).
function setup(dir, { fnox = { enabled: true, command: [fakeFnox] }, files = {}, project = {}, mise = false } = {}) {
    const projects = join(dir, "Projects");
    const ws = join(projects, "ws");
    const agent = join(dir, "agent");
    mkdirSync(ws, { recursive: true });
    execFileSync("git", ["-C", ws, "init", "-q"]);
    mkdirSync(agent);
    // A title run loads only the extension its model's provider comes from, found through pi's settings.
    writeFileSync(join(agent, "settings.json"), JSON.stringify({ extensions: [ext] }));
    for (const [name, content] of Object.entries(files)) writeFileSync(join(ws, name), content);
    // The daemon's state folder is its socket's: apart from pi's agent directory, which a sandbox may write.
    mkdirSync(join(dir, "state"));
    const socket = join(dir, "state", "piton.sock");
    writeConfig(dir, {
        host: {
            projects: { folders: [projects] },
            development: { socket },
            logging: { file: join(dir, "piton.log") },
            pi: { args: ["-e", ext, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: mise }, tailscale: { enabled: false }, fnox },
        },
        project,
    });
    // The daemon's own FNOX_PROFILE reaches pi; a workspace's would not (mise is off here, so only the base sets it).
    const env = testEnv({
        PI_CODING_AGENT_DIR: agent,
        PITON_FAUX_TPS: "200",
        FNOX_PROFILE: "agent",
        MISE_TRUSTED_CONFIG_PATHS: dir,
        FAKE_FNOX_DIR: dir,
    });
    delete env.PITON_WORKSPACE_MARKER;
    return { dir, ws, socket, env };
}

/// A view client (the apps' protocol): requests, replies, pushed lines, and the session model they build.
function viewClient(ctx, name) {
    const sock = net.connect(ctx.socket);
    const c = { lines: [], waiters: [], n: 0 };
    let buf = "";
    sock.on("data", (chunk) => {
        buf += chunk;
        let nl;
        while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            if (!line.trim()) continue;
            const msg = JSON.parse(line);
            c.lines.push(msg);
            for (const w of [...c.waiters]) if (w.pred(msg)) { c.waiters.splice(c.waiters.indexOf(w), 1); w.resolve(msg); }
        }
    });
    sock.write(JSON.stringify({ protocol: "view", version: 1, device: "mac", client: name }) + "\n");
    c.wait = (pred, ms = 15000) => {
        const hit = c.lines.find(pred);
        if (hit) return Promise.resolve(hit);
        return new Promise((res, rej) => {
            c.waiters.push({ pred, resolve: res });
            setTimeout(() => rej(new Error(`${name}: timeout; last ${JSON.stringify(c.lines.slice(-3)).slice(0, 600)}`)), ms);
        });
    };
    c.reqRaw = async (type, args = {}) => {
        const id = `${name}-${++c.n}`;
        sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
        return c.wait((m) => m.type === "reply" && m.id === id);
    };
    c.req = async (type, args = {}) => {
        const reply = await c.reqRaw(type, args);
        if (!reply.ok) throw new Error(`${type}: ${reply.error}`);
        return reply.data;
    };
    c.items = (session) => {
        let items = [];
        for (const m of c.lines) {
            if (m.session !== session) continue;
            if (m.type === "snapshot") items = structuredClone(m.items);
            else if (m.type === "change" && m.change.op === "append") items.push(structuredClone(m.change.item));
            else if (m.type === "change" && m.change.op === "replace") items = items.map((i) => (i.id === m.change.item.id ? m.change.item : i));
            else if (m.type === "change" && m.change.op === "reset") items = [];
        }
        return items;
    };
    c.close = () => sock.end();
    return c;
}

/// `piton attach` (pi.nvim's way in), joining the workspace's running session: pi's records, and the ones the daemon
/// adds.
function attach(ctx) {
    const child = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.ws, env: ctx.env, stdio: ["pipe", "pipe", "pipe"] });
    const a = { records: [], waiters: [], stderr: "", n: 0 };
    let buf = "";
    child.stdout.on("data", (chunk) => {
        buf += chunk;
        let nl;
        while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            if (!line.trim()) continue;
            const rec = JSON.parse(line);
            a.records.push(rec);
            for (const w of [...a.waiters]) if (w.pred(rec)) { a.waiters.splice(a.waiters.indexOf(w), 1); w.resolve(rec); }
        }
    });
    child.stderr.on("data", (d) => (a.stderr += d));
    a.exited = new Promise((r) => child.on("exit", (code) => r(code)));
    a.wait = (pred, ms = 15000) => {
        const hit = a.records.find(pred);
        if (hit) return Promise.resolve(hit);
        return new Promise((res, rej) => {
            a.waiters.push({ pred, resolve: res });
            setTimeout(() => rej(new Error(`attach: timeout; stderr ${a.stderr}`)), ms);
        });
    };
    a.call = async (cmd, ms) => {
        const id = `a-${++a.n}`;
        child.stdin.write(JSON.stringify({ ...cmd, id }) + "\n");
        return a.wait((r) => r.type === "response" && r.id === id, ms);
    };
    a.close = () => {
        child.stdin.end();
        return a.exited;
    };
    return a;
}

/// One request on `socket` with `token`; resolves with the answer line.
function agentLine(socket, token, request) {
    return new Promise((resolve, reject) => {
        const sock = net.connect(socket);
        let buf = "";
        sock.on("data", (chunk) => (buf += chunk));
        sock.on("end", () => resolve(JSON.parse(buf)));
        sock.on("error", reject);
        sock.write(JSON.stringify({ token, request }) + "\n");
    });
}

/// A live host session in `ctx.ws` through the creation route, its first prompt `prompt`, watched by `c`: its key.
async function live(c, ctx, prompt = "env") {
    const session = await liveSession(c, ctx.ws, { prompt });
    assert.equal(session.state, "live", JSON.stringify(session));
    await c.req("session.watch", { session: session.key });
    return session.key;
}

/// The last assistant item precedes the daemon's transition to idle. Neither the item alone nor an earlier
/// idle snapshot means a refresh can restart this session yet.
async function idleSession(c, ctx) {
    const key = await live(c, ctx, "hello");
    await c.wait(() => c.items(key).some((i) => i.type === "assistant" && !i.streaming)
        && statesOf(c, key).at(-1)?.status === "idle", 20000);
    return key;
}

/// pi's environment, from the `env` tool the session's first prompt called.
async function piEnv(c, session) {
    const done = (i) => i.type === "tool" && i.status === "done";
    await c.wait(() => c.items(session).some(done), 20000);
    const tool = c.items(session).find(done);
    const out = await c.req("session.tool_output", { session, call_id: tool.call_id });
    return JSON.parse(out.content[0].text);
}

const tests = {
    async "pi starts behind the proxy with the daemon's fnox variables"(ctx) {
        const c = viewClient(ctx, "mac");
        const session = { key: await live(c, ctx) };
        const env = await piEnv(c, session.key);
        assert.equal(env.fnox, "1", "pi runs under fnox");
        assert.equal(env.githubToken, "fnox_proxy_0000", "pi holds the placeholder");
        assert.equal(env.fnoxProfile, "agent");
        const args = readFileSync(join(ctx.dir, "fake-fnox-args"), "utf8").split("\n");
        assert.deepEqual(args.slice(0, 2), ["--no-sandbox", "--"]);
        // pi is fnox's child, not the process the daemon started: the helper reported pi's process before becoming pi,
        // so pi's token works from pi (a request reaches its handler) and the launch token is spent.
        const answer = await agentLine(env.relay, env.token, { type: "write", path: join(ctx.ws, "x"), content: "" });
        assert.equal(answer.type, "write", JSON.stringify(answer));
        assert.equal(answer.outcome, "refused", "not a protected file");
        assert.ok(!c.items(session.key).some((i) => i.type === "notice"), "no warning when every secret resolves");
        c.close();
    },

    async "the apps answer the question about a repository's fnox files, until they change"(ctx) {
        const file = join(ctx.ws, "fnox.toml");
        writeFileSync(file, "[proxy]\n");
        const c = viewClient(ctx, "mac");
        const asked = async () => (await liveSession(c, ctx.ws)).trust_needed;
        const needed = await asked();
        assert.deepEqual([needed.about, needed.source], ["fnox", ctx.ws]);
        assert.ok(needed.grants.includes("GITHUB_TOKEN goes to api.github.com"), JSON.stringify(needed));
        const answer = { workspace: ctx.ws, about: "fnox", source: ctx.ws, decision: "trusted", repository: needed.repository, grants: needed.grants };
        // The project's own question has the same source, and there's none.
        const { trust } = await c.req("trust.decide", { ...answer, about: "repository", grants: [] });
        assert.equal(trust.state, "nothing_to_trust");
        assert.ok(await asked(), "that answered nothing about fnox");
        assert.equal((await c.req("trust.decide", answer)).trust.state, "trusted");
        const session = await liveSession(c, ctx.ws);
        assert.equal(session.state, "live", JSON.stringify(session));
        writeFileSync(file, "[proxy]\n# changed\n");
        assert.ok(!(await c.reqRaw("trust.decide", answer)).ok, "an answer for what was shown before");
        assert.ok(await asked());
        c.close();
    },

    async "no [proxy] for the workspace: pi starts without fnox"(ctx) {
        writeFileSync(join(ctx.dir, "fake-fnox-no-proxy"), "");
        const c = viewClient(ctx, "mac");
        const env = await piEnv(c, await live(c, ctx));
        assert.equal(env.fnox, null);
        c.close();
    },

    async "a broken fnox config refuses the launch with fnox's error"(ctx) {
        writeFileSync(join(ctx.dir, "fake-fnox-broken"), "");
        const c = viewClient(ctx, "mac");
        const reply = await liveSession(c, ctx.ws);
        assert.equal(reply.entry.step, "launch");
        assert.match(reply.error, /fnox's configuration .* is invalid: .*unknown field `hosts`/s);
        c.close();
    },

    async "unresolved secrets: the session starts with a warning after the history and in the status"(ctx) {
        writeFileSync(join(ctx.dir, "fake-fnox-missing"), "GITHUB_TOKEN\nCLAUDE_CODE_OAUTH_TOKEN\n");
        // A conversation to resume, so the warning has history to follow.
        const first = viewClient(ctx, "first");
        const s1 = { key: await live(first, ctx, "hello") };
        await first.wait(() => first.items(s1.key).some((i) => i.type === "assistant" && !i.streaming), 20000);
        const file = (await first.req("sessions.list")).sessions.find((s) => s.key === s1.key).pi_file;
        assert.ok(file);
        await first.req("session.stop", { session: s1.key });
        first.close();

        // The app resumes it, and pi.nvim joins it: a warning notification and the status entry.
        const c = viewClient(ctx, "mac");
        await c.req("session.resume", { session: s1.key });
        const a = attach(ctx);
        const st = await a.call({ type: "get_state" }, 60000);
        assert.equal(st.data.sessionFile, file);
        const notify = await a.wait((r) => r.type === "extension_ui_request" && r.method === "notify" && /CLAUDE_CODE_OAUTH_TOKEN/.test(r.message ?? ""));
        assert.equal(notify.notifyType, "warning");
        assert.match(notify.message, /GITHUB_TOKEN \(op: not signed in\)/);
        const status = await a.wait((r) => r.type === "extension_ui_request" && r.method === "setStatus" && r.statusText === "fnox: 2 secrets unavailable");
        assert.equal(status.statusKey, "piton-fnox");

        // An app watching that pi sees the warning after the resumed history.
        const attached = { key: s1.key };
        await c.req("session.watch", { session: attached.key });
        await c.wait(() => c.items(attached.key).some((i) => i.type === "notice"));
        const items = c.items(attached.key);
        const kinds = items.map((i) => i.type);
        assert.deepEqual(kinds.slice(-1), ["notice"], JSON.stringify(kinds));
        assert.ok(kinds.indexOf("user") < kinds.indexOf("notice"), "after the history");
        const notice = items.at(-1);
        assert.equal(notice.level, "warning");
        assert.match(notice.text, /GITHUB_TOKEN \(op: not signed in\); CLAUDE_CODE_OAUTH_TOKEN/);

        // A client that attaches later gets the status and the notification too.
        const late = attach(ctx);
        await late.wait((r) => r.method === "setStatus" && r.statusKey === "piton-fnox");
        await late.wait((r) => r.method === "notify" && /GITHUB_TOKEN/.test(r.message ?? ""));
        await Promise.all([a.close(), late.close()]);
        c.close();
    },

    async "credentials: the list names each secret with its sessions; an idle refresh restarts at once"(ctx) {
        writeFileSync(join(ctx.dir, "fake-fnox-daemon"), "");
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const key = await idleSession(c, ctx);
        const listing = await c.req("credentials.list");
        assert.equal(listing.state, "ready");
        assert.deepEqual(listing.secrets, [{ secret: "GITHUB_TOKEN", sessions: [key] }]);
        // pi.nvim is attached: a restart ends its connection as a daemon shutdown would, so it reconnects (exit 1).
        const a = attach(ctx);
        await a.call({ type: "get_state" }, 30000);
        const reply = await c.req("credentials.refresh", { secrets: { kind: "named", names: ["GITHUB_TOKEN"] } });
        assert.equal(reply.state, "done", JSON.stringify(reply));
        assert.deepEqual(reply.restarted, [key]);
        assert.deepEqual(reply.failed, []);
        assert.equal(await a.exited, 1, a.stderr);
        assert.match(a.stderr, /session restarting/);
        // pi.nvim reconnects at once: it joins the session resuming there, never "nothing to join" (exit 3).
        const back = attach(ctx);
        const joined = await back.call({ type: "get_state" }, 30000);
        assert.ok(joined.data?.sessionFile, JSON.stringify(joined));
        await back.close();
        assert.equal(readFileSync(join(ctx.dir, "fake-fnox-cleared"), "utf8"), "clear GITHUB_TOKEN\n");
        // The same session is live again on its file, behind a new proxy.
        const starts = () => readFileSync(join(ctx.dir, "fake-fnox-starts"), "utf8").split("\n").filter(Boolean).length;
        for (let i = 0; i < 200 && starts() < 2; i++) await sleep(50);
        assert.equal(starts(), 2, "fnox's proxy started again");
        const isLive = (m) => m.type === "sessions" && m.sessions.some((s) => s.key === key && s.state === "live");
        await c.wait((m) => isLive(m) && c.lines.indexOf(m) > c.lines.findLastIndex((l) => l.type === "reply"), 30000);
        const again = attach(ctx);
        const st = await again.call({ type: "get_messages" }, 30000);
        assert.ok(JSON.stringify(st.data).includes("hello"), "the conversation is kept");
        await again.close();
        c.close();
    },

    async "credentials: a busy session asks first, then the refresh waits until it's idle; no daemon to clear"(ctx) {
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const key = await live(c, ctx, "slow 400");
        await c.wait((m) => m.type === "sessions" && m.sessions.some((s) => s.key === key && s.status === "working"), 20000);
        const busy = await c.req("credentials.refresh", { secrets: { kind: "all" } });
        assert.equal(busy.state, "busy");
        assert.deepEqual(busy.sessions.map((s) => s.session), [key]);
        assert.equal((await c.req("daemon.state")).state.credential_refresh.state, "none", "nothing changed");
        const waiting = await c.req("credentials.refresh", { secrets: { kind: "all" }, wait: true });
        assert.equal(waiting.state, "waiting");
        await c.wait((m) => m.type === "daemon" && m.state.credential_refresh.state === "waiting");
        // A second refresh while one waits is refused; a prompt still reaches pi while it waits.
        const second = await c.reqRaw("credentials.refresh", { secrets: { kind: "all" }, wait: true });
        assert.equal(second.ok, false);
        assert.match(second.error, /another credential refresh/);
        // The turn ends: the refresh restarts it and ends with the outcome.
        const ended = await c.wait((m) => m.type === "daemon" && m.state.credential_refresh.state === "ended", 60000);
        assert.deepEqual(ended.state.credential_refresh.restarted, [key]);
        assert.ok(c.items(key).some((i) => i.type === "assistant" && /word399/.test(JSON.stringify(i))), "the turn finished");
        assert.throws(() => readFileSync(join(ctx.dir, "fake-fnox-cleared")), "no daemon ran: nothing cleared");
        c.close();
    },

    async "credentials: a restart whose launch fails is reported as failed"(ctx) {
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const key = await idleSession(c, ctx);
        // fnox's config breaks after the session started: its relaunch is refused.
        writeFileSync(join(ctx.dir, "fake-fnox-broken"), "");
        const reply = await c.req("credentials.refresh", { secrets: { kind: "all" } });
        assert.equal(reply.state, "done", JSON.stringify(reply));
        assert.deepEqual(reply.restarted, []);
        assert.deepEqual(reply.failed.map((f) => f.session), [key]);
        assert.match(reply.failed[0].message, /fnox's configuration .* is invalid/s);
        c.close();
    },

    async "credentials: a waiting refresh is canceled; nothing restarts"(ctx) {
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const key = await live(c, ctx, "slow 400");
        await c.wait((m) => m.type === "sessions" && m.sessions.some((s) => s.key === key && s.status === "working"), 20000);
        await c.req("credentials.refresh", { secrets: { kind: "all" }, wait: true });
        await c.req("credentials.cancel");
        await c.wait((m) => m.type === "daemon" && m.state.credential_refresh.state === "canceled");
        await c.wait((m) => m.type === "sessions" && m.sessions.some((s) => s.key === key && s.status === "idle"), 60000);
        await sleep(500);
        assert.equal(readFileSync(join(ctx.dir, "fake-fnox-starts"), "utf8").split("\n").filter(Boolean).length, 1, "not restarted");
        c.close();
    },
};

/// How long Piton waits for fnox through its daemon and then directly (`launch/fnox_daemon.rs`), with room for the start.
const DAEMON_WAIT = 20_000;
const DIRECT_WAIT = 25_000;
const START = 15_000;

/// How fnox read its secrets each time a pi started in the workspace.
const readings = (ctx) => existsSync(join(ctx.dir, "fake-fnox-starts"))
    ? readFileSync(join(ctx.dir, "fake-fnox-starts"), "utf8").split("\n").filter(Boolean) : [];

/// Session `key`'s list entry once `is` holds for it.
async function entryWhen(c, key, is, ms) {
    const end = Date.now() + ms;
    let entry;
    do {
        entry = (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        if (entry && is(entry)) return entry;
        await sleep(100);
    } while (Date.now() < end);
    throw new Error(`session ${key} after ${ms}ms: ${JSON.stringify(entry)}`);
}

/// What the fake fnox does from now on, by its files in the case's folder.
const fnoxIs = (ctx, ...names) => names.forEach((name) => writeFileSync(join(ctx.dir, `fake-fnox-${name}`), ""));
const fnoxIsNot = (ctx, ...names) => names.forEach((name) => rmSync(join(ctx.dir, `fake-fnox-${name}`), { force: true }));

async function restartDaemon(ctx) {
    ctx.daemon.kill("SIGTERM");
    await ctx.daemon.exited;
    ctx.daemon = await startDaemon(ctx);
}

const alive = (pid) => {
    try {
        process.kill(pid, 0);
        return true;
    } catch {
        return false;
    }
};

Object.assign(tests, {
    async "stuck daemon: resumed sessions go around it, live only once their pi runs"(ctx) {
        fnoxIs(ctx, "daemon");
        const first = viewClient(ctx, "first");
        const keys = [await idleSession(first, ctx), await idleSession(first, ctx)];
        first.close();
        fnoxIs(ctx, "stuck");
        await restartDaemon(ctx);
        let c = viewClient(ctx, "mac");
        await sleep(3000);
        for (const key of keys) assert.equal((await entryWhen(c, key, () => true, 1000)).state, "creating", "pi hasn't started");
        // A restart while they wait: they resume again, they don't fail.
        c.close();
        await restartDaemon(ctx);
        c = viewClient(ctx, "mac");
        const started = Date.now();
        for (const key of keys) await entryWhen(c, key, (s) => s.state === "live" || s.state === "failed", DAEMON_WAIT + START);
        for (const key of keys) assert.equal((await entryWhen(c, key, () => true, 1000)).state, "live");
        assert.ok(Date.now() - started > DAEMON_WAIT - 3000, "they waited for the daemon first");
        assert.deepEqual(readings(ctx), ["daemon", "daemon", "daemon", "daemon", "daemon", "daemon", "direct", "direct"]);
        // While it's stuck, the next one goes around it at once.
        await live(c, ctx, "hello");
        assert.equal(readings(ctx).at(-1), "direct");
        assert.equal(readings(ctx).length, 9);
        // Refreshing credentials needs the daemon: it says so instead of hanging, and restarts nothing.
        const refresh = await c.reqRaw("credentials.refresh", { secrets: { kind: "all" }, wait: true });
        assert.equal(refresh.ok, false);
        assert.match(refresh.error, /fnox's daemon: it didn't answer within 10s/);
        assert.equal(readings(ctx).length, 9);
        // Once it answers, starts go through it again.
        fnoxIsNot(ctx, "stuck");
        const log = () => ctx.daemon.err();
        for (let i = 0; i < 100 && !log().includes("fnox: its daemon answers again"); i++) await sleep(50);
        assert.match(log(), /fnox: its daemon answers again/);
        await live(c, ctx, "hello");
        assert.equal(readings(ctx).at(-1), "daemon");
        c.close();
    },

    async "no answer either way: the session fails naming fnox, leaves nothing running, and retries"(ctx) {
        fnoxIs(ctx, "daemon");
        const c = viewClient(ctx, "mac");
        const key = await idleSession(c, ctx);
        await c.req("session.stop", { session: key });
        await entryWhen(c, key, (s) => s.state === "stopped", START);
        fnoxIs(ctx, "stuck", "silent");
        await c.req("session.resume", { session: key });
        const failed = await entryWhen(c, key, (s) => s.state === "failed", DAEMON_WAIT + DIRECT_WAIT + START);
        assert.match(failed.message, /fnox couldn't read the secrets in time \(GITHUB_TOKEN\)/);
        const pids = readFileSync(join(ctx.dir, "fake-fnox-pids"), "utf8").split("\n").filter(Boolean).map(Number);
        assert.equal(pids.length, 3);
        assert.deepEqual(pids.filter(alive), []);
        fnoxIsNot(ctx, "stuck", "silent");
        await c.req("session.retry", { session: key });
        await entryWhen(c, key, (s) => s.state === "live", START);
        c.close();
    },

    async "stuck daemon: a stop while a session waits for it ends the session"(ctx) {
        fnoxIs(ctx, "daemon");
        const c = viewClient(ctx, "mac");
        const key = await idleSession(c, ctx);
        await c.req("session.stop", { session: key });
        await entryWhen(c, key, (s) => s.state === "stopped", START);
        fnoxIs(ctx, "stuck");
        await c.req("session.resume", { session: key });
        for (let i = 0; i < 200 && readings(ctx).length < 2; i++) await sleep(50);
        await c.req("session.stop", { session: key });
        const ended = await entryWhen(c, key, (s) => s.state === "failed", START);
        assert.equal(ended.error.kind, "stopped", JSON.stringify(ended));
        await sleep(DAEMON_WAIT);
        assert.equal(readings(ctx).length, 2, "it isn't started again");
        fnoxIsNot(ctx, "stuck");
        c.close();
    },

    async "credentials: a refresh waits for sessions that still wait for fnox, a first prompt's turn included"(ctx) {
        fnoxIs(ctx, "daemon");
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const keys = [await idleSession(c, ctx), await idleSession(c, ctx)];
        await c.req("session.stop", { session: keys[0] });
        await entryWhen(c, keys[0], (s) => s.state === "stopped", START);
        fnoxIs(ctx, "queue");
        await c.req("session.resume", { session: keys[0] });
        const target = newSession(ctx.ws, "source", "host");
        const { session } = await c.req("session.create", { target, text: "slow 400", title: "x" });
        for (let i = 0; i < 200 && readings(ctx).length < 4; i++) await sleep(50);
        const starting = [keys[0], session.key].sort((a, b) => a - b);
        const busy = await c.req("credentials.refresh", { secrets: { kind: "all" } });
        assert.equal(busy.state, "busy", JSON.stringify(busy));
        assert.deepEqual(busy.sessions.map((s) => s.session).sort((a, b) => a - b), starting);
        await c.req("credentials.refresh", { secrets: { kind: "all" }, wait: true });
        fnoxIsNot(ctx, "queue");
        await entryWhen(c, session.key, (s) => s.state === "live", START);
        await c.req("session.watch", { session: session.key });
        const ended = await c.wait((m) => m.type === "daemon" && m.state.credential_refresh.state === "ended", 60000);
        const { restarted, failed } = ended.state.credential_refresh;
        assert.deepEqual([restarted, failed], [[...keys, session.key].sort((a, b) => a - b), []]);
        assert.ok(c.items(session.key).some((i) => i.type === "assistant" && /word399/.test(JSON.stringify(i))), "the first turn finished");
        c.close();
    },

    async "a launch token is its launch's alone, and another process's try doesn't spend it"(ctx) {
        fnoxIs(ctx, "daemon", "stuck", "hands-token");
        const c = viewClient(ctx, "mac");
        const { session } = await c.req("session.create", { target: newSession(ctx.ws, "source", "host"), text: "env", title: "x" });
        const file = join(ctx.dir, "fake-fnox-launch-token");
        for (let i = 0; i < 200 && !existsSync(file); i++) await sleep(50);
        const answer = await agentLine(join(ctx.dir, "state/agent.sock"), readFileSync(file, "utf8"), { type: "launched" });
        assert.deepEqual([answer.type, answer.why, answer.reason], ["refused", "token", "wrong_process"]);
        fnoxIsNot(ctx, "stuck");
        await entryWhen(c, session.key, (s) => s.state === "live", START);
        assert.deepEqual(readings(ctx), ["daemon"], "the same launch went on");
        await c.req("session.watch", { session: session.key });
        const env = await piEnv(c, session.key);
        const write = await agentLine(env.relay, env.token, { type: "write", path: join(ctx.ws, "x"), content: "" });
        assert.equal(write.type, "write", `pi's process is recorded: ${JSON.stringify(write)}`);
        c.close();
    },

    async "a launch helper whose report the daemon refuses doesn't start its command"(ctx) {
        const helper = (extra) => new Promise((resolve) => {
            const handoff = JSON.stringify({ env: { PATH: "/usr/bin:/bin" }, base: {} });
            const env = { ...ctx.env, PITON_LAUNCH_ENV: handoff, PITON_AGENT_SOCKET: join(ctx.dir, "state/agent.sock"), ...extra };
            const child = spawn(piton, ["launch-exec", "--", "echo", "started"], { env, stdio: ["ignore", "pipe", "pipe"] });
            let out = "", err = "";
            child.stdout.on("data", (d) => (out += d));
            child.stderr.on("data", (d) => (err += d));
            child.on("close", (code) => resolve({ code, out, err }));
        });
        const refused = await helper({ PITON_LAUNCH_TOKEN: "no-launch-s" });
        assert.notEqual(refused.code, 0);
        assert.equal(refused.out, "");
        assert.match(refused.err, /can't report pi's start to the daemon: .*refused/);
        const unasked = await helper({});
        assert.deepEqual([unasked.code, unasked.out], [0, "started\n"], "without a launch token there's nothing to report");
    },

    async "fnox's daemon outlives the launch that started it, stalled or not, and Piton"(ctx) {
        fnoxIs(ctx, "daemon", "starts-daemon", "stuck");
        const c = viewClient(ctx, "mac");
        const { session } = await c.req("session.create", { target: newSession(ctx.ws, "source", "host"), text: "hello", title: "x" });
        await entryWhen(c, session.key, (s) => s.state === "live", DAEMON_WAIT + START);
        assert.deepEqual(readings(ctx), ["daemon", "direct"]);
        const pid = () => Number(readFileSync(join(ctx.dir, "fake-fnox-daemon-pid"), "utf8"));
        assert.ok(alive(pid()), "the stalled launch's stop left it");
        fnoxIsNot(ctx, "stuck");
        for (let i = 0; i < 100 && !ctx.daemon.err().includes("answers again"); i++) await sleep(50);
        // Now one that starts it, runs, and ends.
        process.kill(pid(), "SIGKILL");
        fnoxIsNot(ctx, "daemon-pid");
        const second = await live(c, ctx, "hello");
        const daemon = pid();
        assert.ok(alive(daemon));
        await c.req("session.stop", { session: second });
        assert.ok(alive(daemon), "its session's end left it");
        c.close();
        fnoxIsNot(ctx, "daemon-pid");
        const again = viewClient(ctx, "again");
        await live(again, ctx, "hello");
        again.close();
        const last = pid();
        await restartDaemon(ctx);
        assert.ok(alive(last), "Piton's restart left it");
        fnoxIsNot(ctx, "starts-daemon");
    },
});

/// The faux model makes the titles.
const titled = {
    async "stuck daemon: a new session's title meets it first"(ctx) {
        fnoxIs(ctx, "daemon", "stuck");
        // Each direct read is slow too: with the first wait, more than a title may take without fnox.
        const direct = 8;
        writeFileSync(join(ctx.dir, "fake-fnox-direct-seconds"), String(direct));
        const c = viewClient(ctx, "mac");
        const { session } = await c.req("session.create", { target: newSession(ctx.ws, "source", "host"), text: "hello" });
        const entry = await entryWhen(c, session.key, (s) => s.state === "live" || s.state === "failed", DAEMON_WAIT + 4 * direct * 1000 + START);
        assert.equal(entry.state, "live", JSON.stringify(entry));
        assert.equal(readings(ctx)[0], "daemon");
        assert.ok(readings(ctx).length > 1 && readings(ctx).slice(1).every((reading) => reading === "direct"), "only the first waited");
        c.close();
    },

    async "a title whose launch the daemon didn't record fails, and its launch token is forgotten"(ctx) {
        fnoxIs(ctx, "daemon", "hands-token", "loses-token");
        const c = viewClient(ctx, "mac");
        const { session } = await c.req("session.create", { target: newSession(ctx.ws, "source", "host"), text: "hello" });
        const failed = await entryWhen(c, session.key, (s) => s.state === "failed", DAEMON_WAIT + DIRECT_WAIT + START);
        assert.equal(failed.step, "title", JSON.stringify(failed));
        assert.deepEqual(readings(ctx), ["daemon"], "it failed at once");
        const token = readFileSync(join(ctx.dir, "fake-fnox-launch-token"), "utf8");
        const answer = await agentLine(join(ctx.dir, "state/agent.sock"), token, { type: "launched" });
        assert.deepEqual([answer.type, answer.reason], ["refused", "unknown_token"]);
        fnoxIsNot(ctx, "loses-token");
        await c.req("session.retry", { session: session.key });
        await entryWhen(c, session.key, (s) => s.state === "live", START);
        c.close();
    },

    async "no answer either way: a new session fails at its title, naming fnox"(ctx) {
        fnoxIs(ctx, "daemon", "stuck", "silent");
        const c = viewClient(ctx, "mac");
        const { session } = await c.req("session.create", { target: newSession(ctx.ws, "source", "host"), text: "hello" });
        const failed = await entryWhen(c, session.key, (s) => s.state === "failed", DAEMON_WAIT + DIRECT_WAIT + START);
        assert.equal(failed.step, "title");
        assert.match(failed.message, /fnox couldn't read the secrets in time \(GITHUB_TOKEN\)/);
        c.close();
    },
};

/// The global configuration exposes the keychain to the sandbox.
const keychainExposed = {
    async "keychain exposed: sandboxed launches and the source's Git for workers are refused"(ctx) {
        const c = viewClient(ctx, "mac");
        const reply = await liveSession(c, ctx.ws, { runtime: "sandbox" });
        assert.match(reply.error, /the sandbox can read your keychain/);
        c.close();
        // Creating a worker runs the source's Git in a launch's sandbox: refused the same way, before any Git runs.
        // A repository with an origin: a worker starts from its default branch.
        rmSync(join(ctx.ws, ".git"), { recursive: true });
        const origin = join(ctx.dir, "origin.git");
        const git = (...args) => execFileSync("git", ["-C", ctx.ws, ...args]);
        execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
        git("init", "-q", "-b", "main");
        git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
        git("remote", "add", "origin", origin);
        git("push", "-q", "-u", "origin", "main");
        git("remote", "set-head", "origin", "main");
        const created = await new Promise((res) => {
            const p = spawn(piton, pitonArgs(ctx.dir, ["worker", "create", "x", "--json"]), { env: ctx.env, cwd: ctx.ws, stdio: ["ignore", "pipe", "pipe"] });
            let out = "";
            p.stdout.on("data", (d) => (out += d));
            p.on("exit", (code) => res({ code, out }));
        });
        assert.notEqual(created.code, 0);
        assert.match(created.out, /the sandbox can read your keychain/);
    },
};

/// The workspace's mise environment sets a variable (as it could set HOME or XDG_CONFIG_HOME, which pick fnox's config).
const workspaceEnvironment = {
    async "fnox runs with the daemon's environment; pi gets the workspace's"(ctx) {
        const c = viewClient(ctx, "mac");
        const env = await piEnv(c, await live(c, ctx));
        assert.equal(env.workspaceMarker, "from-mise", "pi gets the workspace's environment");
        assert.equal(env.githubToken, "fnox_proxy_0000", "fnox's changes reach pi");
        assert.equal(env.fnoxProfile, "agent", "the daemon's FNOX_PROFILE reaches pi");
        assert.equal(readFileSync(join(ctx.dir, "fake-fnox-env"), "utf8").trim(), "FNOX_SEES_MARKER=unset");
        c.close();
    },
};

const enabledButMissing = {
    async "fnox enabled but not installed: no session starts"(ctx) {
        const c = viewClient(ctx, "mac");
        const reply = await liveSession(c, ctx.ws);
        assert.match(reply.error, /fnox is enabled \(\[integrations\.fnox\] enabled = true\)/);
        c.close();
    },
};

const git = (cwd, ...args) =>
    execFileSync("git", ["-C", cwd, "-c", "user.name=T", "-c", "user.email=t@example.org", ...args], { stdio: "pipe" });

/// The project's chat as the lists show it, for a daemon that must start no program for one: a debug build fails the list
/// that does (`without_programs`), and `fake-fnox-commands` says when fnox ran.
async function listed(ctx) {
    const settings = (name, text) => {
        mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
        writeFileSync(join(ctx.ws, ".piton", name), text);
    };
    const c = viewClient(ctx, "mac");
    await c.req("sessions.subscribe");
    const { chat } = await c.req("chat.open", { subject: { kind: "project", project: await projectID(c, ctx.ws) } });
    const shown = () => c.lines.findLast((m) => m.type === "sessions")?.chats.find((entry) => entry.chat === chat);
    /// A list whose chat has `main` as its default model, without a request that would bring one.
    const comes = (main) => {
        const has = () => shown()?.models.default.model === main;
        return has() ? Promise.resolve() : c.wait(() => has());
    };
    let saves = 0;
    /// What anything in the apps does: the list is built again.
    const touch = () =>
        c.req("draft.save", { draft: "touch", target: newSession(ctx.ws), text: `${++saves}`, at: Date.now() });
    const commands = () => {
        const log = join(ctx.dir, "fake-fnox-commands");
        return existsSync(log) ? readFileSync(log, "utf8").split("\n").length : 0;
    };
    return { c, chat, shown, comes, touch, commands, settings };
}

const lists = {
    async "the session list starts no program, and shows changed settings, fnox files, and favorites"(ctx) {
        const imported = join(ctx.dir, "fake-fnox-imported");
        writeFileSync(imported, "");
        // The global folder in a repository, with a `.piton/` of its own: reading it asks Git.
        const global = join(ctx.dir, "config");
        mkdirSync(join(global, ".piton"));
        writeFileSync(join(global, ".piton/config.local.toml"), "");
        git(global, "init", "-q");
        const { c, comes, shown, touch, commands, settings } = await listed(ctx);
        writeFileSync(join(ctx.ws, "fnox.toml"), "[proxy]\n");
        settings("config.local.toml", '[sessions.defaults.models]\nmain = "faux/faux-1"\n');
        await touch();
        await comes("faux/faux-1");
        await c.req("project.favorite", { project: ctx.ws, favorite: true });
        await c.wait(() => shown().favorite);
        // Lists built now run nothing. The first save resolved its target, so what counts is after it.
        await sleep(1000);
        const before = commands();
        const from = c.lines.length;
        for (let i = 0; i < 5; i++) await touch();
        await c.req("sessions.list");
        await sleep(1000);
        assert.ok(c.lines.slice(from).some((m) => m.type === "sessions"), "lists came");
        assert.equal(commands(), before, "fnox ran for a list");
        // A changed setting: the next list starts the look, and one with it comes by itself.
        settings("config.local.toml", '[sessions.defaults.models]\nmain = "faux/faux-2"\n');
        await touch();
        await comes("faux/faux-2");
        // A file fnox can't use, then can: as when the chat is opened.
        writeFileSync(join(ctx.ws, "fnox.toml"), "broken\n");
        await touch();
        await comes(undefined);
        writeFileSync(join(ctx.ws, "fnox.toml"), "[proxy]\n# repaired\n");
        await touch();
        await comes("faux/faux-2");
        // The same for one it imports from elsewhere, which fnox doesn't name while it's broken: seen before the retry, 30
        // seconds later.
        writeFileSync(imported, "broken\n");
        await touch();
        await comes(undefined);
        writeFileSync(imported, "# repaired\n");
        await touch();
        await comes("faux/faux-2");
        // One where fnox looks too, not there before: its profile's, in `.config`. The next list has it looked at again.
        await sleep(1000);
        const settled = commands();
        mkdirSync(join(ctx.ws, ".config"));
        writeFileSync(join(ctx.ws, ".config/fnox.agent.toml"), "");
        await touch();
        for (let i = 0; i < 100 && commands() === settled; i++) await sleep(50);
        assert.ok(commands() > settled, "a new file of fnox's wasn't seen");
        // Its checkout is gone: no favorite any more, and one again once it's back.
        renameSync(join(ctx.ws, ".git"), join(ctx.ws, "git"));
        await touch();
        await c.wait(() => !shown().favorite);
        renameSync(join(ctx.ws, "git"), join(ctx.ws, ".git"));
        await touch();
        await c.wait(() => shown().favorite);
        c.close();
    },

    async "the session list hears a trust answer from the command line, and what a fetch brings"(ctx) {
        const { c, comes, shown, touch, settings } = await listed(ctx);
        settings("config.toml", '[sessions.defaults.models]\nmain = "faux/faux-1"\n');
        git(ctx.ws, "add", ".piton");
        git(ctx.ws, "commit", "-qm", "settings");
        await touch();
        await sleep(1000);
        assert.equal(shown().models.default.model, undefined, "nobody trusted the repository's");
        // From here on the app asks for nothing.
        const piTrust = (word) => execFileSync(piton, pitonArgs(ctx.dir, ["trust", word, ctx.ws]), { env: ctx.env, stdio: "pipe" });
        piTrust("allow");
        await comes("faux/faux-1");
        piTrust("reset");
        await comes(undefined);
        // The user's own local file, until a fetch says the repository has it too: neither the index nor HEAD changes.
        settings("config.local.toml", '[sessions.defaults.models]\nmain = "faux/faux-2"\n');
        await touch();
        await comes("faux/faux-2");
        const other = join(ctx.dir, "other");
        git(ctx.dir, "clone", "-q", ctx.ws, other);
        mkdirSync(join(other, ".piton"), { recursive: true });
        writeFileSync(join(other, ".piton/config.local.toml"), "");
        git(other, "add", "-f", ".piton");
        git(other, "commit", "-qm", "local");
        git(ctx.ws, "fetch", "-q", other, "HEAD:refs/heads/theirs");
        await touch();
        await comes(undefined);
        c.close();
    },

    async "a model changed over a default that's another now is refused"(ctx) {
        const { c, chat, comes, shown, touch, settings } = await listed(ctx);
        settings("config.local.toml", '[sessions.defaults.models]\nmain = "faux/faux-1"\nreviewer = "@main:high"\n');
        await touch();
        await comes("faux/faux-1");
        const over = shown().models.default;
        assert.equal(over.reviewers[0].thinking, "high");
        settings("config.local.toml", '[sessions.defaults.models]\nmain = "faux/faux-1"\n');
        // The user changes the level; the reviewer comes along from the list that's behind.
        const pick = (from) => ({ chat, models: { kind: "own", choice: { ...from, thinking: "low" } }, over: from });
        const stale = await c.reqRaw("chat.choose", pick(over));
        assert.match(stale.error, /the models changed since they were shown/);
        const subject = { kind: "project", project: shown().subject.project.id };
        assert.deepEqual((await c.req("chat.open", { subject })).models.chosen, { kind: "default" });
        await c.wait(() => shown().models.default.reviewers[0].thinking === undefined);
        const chosen = await c.req("chat.choose", pick(shown().models.default));
        assert.equal(chosen.models.chosen.choice.thinking, "low");
        assert.equal(chosen.models.chosen.choice.reviewers[0].thinking, undefined);
        // Another device still shows the default this one's choice replaced.
        assert.ok(!(await c.reqRaw("chat.choose", pick(over))).ok);
        assert.ok(!(await c.reqRaw("chat.choose", pick(chosen.models.default))).ok, "the chat follows none now");
        c.close();
    },
};

/// The daemon's own tokens, with the user's own fnox.
const ownTokens = {
    async "tokens: one is read once, and again after a refresh, which needs no session"(ctx) {
        const { c, file, list, gets, server } = await tokenProject(ctx, viewClient(ctx, "mac"), TOKEN);
        writeFileSync(file("fake-fnox-daemon"), "");
        assert.equal((await c.req("credentials.list")).state, "fnox_off");
        for (let i = 0; i < 3; i++) await list();
        assert.equal(gets(), 1);
        assert.deepEqual(await c.req("credentials.list"), { state: "ready", secrets: [], sessions: [] });
        const reply = await c.req("credentials.refresh", { secrets: { kind: "all" } });
        assert.deepEqual(reply, { state: "done", restarted: [], failed: [] });
        assert.equal(readFileSync(file("fake-fnox-cleared"), "utf8"), "clear \n", "fnox's daemon forgot it too");
        assert.equal((await c.req("credentials.list")).state, "fnox_off");
        assert.match((await c.reqRaw("credentials.refresh", { secrets: { kind: "all" } })).error, /keeps no token/);
        for (let i = 0; i < 2; i++) await list();
        assert.equal(gets(), 2);
        // fnox's daemon can't be cleared: the refresh says so, and the token is read again all the same.
        writeFileSync(file("fake-fnox-stuck"), "");
        assert.match((await c.reqRaw("credentials.refresh", { secrets: { kind: "all" } })).error, /didn't answer within 10s/);
        rmSync(file("fake-fnox-stuck"));
        await list();
        assert.equal(gets(), 3);
        c.close();
        server.close();
    },

    async "tokens: what decides about one has it read again, or not at all"(ctx) {
        const { c, file, run, allow, list, gets, server } = await tokenProject(ctx, viewClient(ctx, "mac"), TOKEN);
        await list();
        writeFileSync(file("fake-fnox-config/config.toml"), "[secrets]\n");
        for (let i = 0; i < 2; i++) await list();
        assert.equal(gets(), 2, "fnox's file");
        run("agreements", "reset");
        await list(/hasn't asked you yet/);
        assert.equal(gets(), 2, "without a yes");
        allow();
        for (let i = 0; i < 2; i++) await list();
        assert.equal(gets(), 3, "after a new yes");
        run("trust", "allow");
        await list();
        assert.equal(gets(), 4, "after an answer about trust");
        // The global settings.
        const config = file("config/config.toml");
        writeFileSync(config, "# changed\n");
        for (let i = 0; i < 200 && !/config: reloaded/.test(readFileSync(file("piton.log"), "utf8")); i++) await sleep(50);
        await list();
        assert.equal(gets(), 5, "after the settings changed");
        c.close();
        server.close();
    },

    async "tokens: one is in no reply, log, or file"(ctx) {
        const { c, file, list, gets, server } = await tokenProject(ctx, viewClient(ctx, "mac"), TOKEN);
        await list();
        const key = await live(c, ctx, "env");
        await list();
        assert.equal(gets(), 1);
        await c.req("daemon.state");
        await c.req("credentials.list");
        assert.ok(c.items(key).length > 0);
        assert.ok(!JSON.stringify(c.lines).includes(TOKEN));
        assert.ok(server.seen.every((sent) => !sent.includes(TOKEN)));
        const { daemon } = ctx;
        daemon.kill("SIGABRT");
        await daemon.exited;
        assert.ok(!daemon.err().includes(TOKEN));
        assert.deepEqual(holding(ctx.dir, TOKEN), [file("fake-fnox-secret")], "only where it comes from");
        ctx.daemon = await startDaemon(ctx);
        c.close();
        server.close();
    },
};

/// The token in these tests.
const TOKEN = "ghp_1146canary";

/// With the fake fnox in the case's own folder, where it finds what steers it.
function withOwnFnox(dir) {
    const fnox = join(dir, "fnox");
    copyFileSync(fakeFnox, fnox);
    return setup(dir, { fnox: { enabled: true, command: [fnox] } });
}

const suites = [
    [tests, {}],
    [ownTokens, { prepare: withOwnFnox }],
    [lists, {}],
    [titled, { project: { sessions: { defaults: { models: { titles: "faux/faux-1" } } } } }],
    [keychainExposed, { project: { sandbox: { filesystem: { "~/Library/Keychains": "read" } } } }],
    [
        workspaceEnvironment,
        { mise: true, files: { "mise.toml": '[env]\nPITON_WORKSPACE_MARKER = "from-mise"\nFNOX_PROFILE = "repo"\n' } },
    ],
    [enabledButMissing, { fnox: { enabled: true, command: ["piton-no-such-fnox"] } }],
];
const cases = {};
for (const [suite, options] of suites) {
    for (const [name, run] of Object.entries(suite)) {
        assert.ok(!Object.hasOwn(cases, name), `duplicate fnox case: ${name}`);
        cases[name] = { run, options };
    }
}
await runCases(cases, ({ run, options }, dir) => {
    const { prepare = setup, ...rest } = options;
    return withDaemon(prepare(dir, rest), run);
});
