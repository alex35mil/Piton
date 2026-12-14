// End-to-end tests of chats in the daemon: app, project, and parent chats over internal sessions, with real pi (the faux
// model) in the real sandbox. Rotation by the idle gap, the token budget, and Clear Context; the handoff after a daemon
// restart; the hidden sessions; a parent chat's worker, new and reused; and the archive's search and reads.
//
// Usage (in cli/): cargo build && node tests/e2e/chats.mjs, or `mise run cli:test:host`. App and project chats run
// sandboxed and sandboxes don't nest, so in a sandbox (`piton sandbox inside`) it fails at once, naming the group.
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

import { liveSession, pitonArgs, requireHost, testEnv, writeConfig } from "./config.mjs";

const root = resolve(import.meta.dirname, "../..");
const piton = join(root, "target/debug/piton");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { stdio: "pipe" }).toString().trim();

requireHost(piton, "chats.mjs", "app and project chats run pi in the real sandbox, and sandboxes don't nest");

/// A scratch folder: a project under a root (with an origin, so a parent chat's worker can be made), pi's agent
/// directory, the daemon's state folder, Piton's data folder (the app chat's), and `[chats]` from `chats`.
function setup(chats = {}) {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "piton-chats-")));
    const projects = join(dir, "Projects");
    const source = join(projects, "repo");
    const origin = join(dir, "origin.git");
    const agent = join(dir, "agent");
    mkdirSync(source, { recursive: true });
    mkdirSync(agent);
    writeFileSync(join(agent, "settings.json"), JSON.stringify({ extensions: [ext] }));
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
    git(source, "init", "-q", "-b", "main");
    git(source, "config", "user.email", "t@t");
    git(source, "config", "user.name", "t");
    writeFileSync(join(source, ".gitignore"), "/.piton/.local\n");
    git(source, "add", ".");
    git(source, "commit", "-q", "-m", "init");
    git(source, "remote", "add", "origin", origin);
    git(source, "push", "-q", "-u", "origin", "main");
    git(source, "remote", "set-head", "origin", "main");
    mkdirSync(join(dir, "state"));
    const socket = join(dir, "state/piton.sock");
    writeConfig(dir, {
        daemon: {
            socket,
            log: join(dir, "piton.log"),
            pi: { args: ["-e", ext, "--model", "faux/faux-1"] },
            env: { login_shell: false },
            integrations: { mise: { enabled: false }, fnox: { enabled: false }, tailscale: { enabled: false } },
            stop: { terminate_after: "3s", kill_after: "1s" },
        },
        host: { roots: [projects] },
        project: { tools: { permissions: { default_mode: "allow" } }, ...(Object.keys(chats).length ? { chats } : {}) },
    });
    const data = join(dir, "data");
    const env = testEnv({ PI_CODING_AGENT_DIR: agent, XDG_DATA_HOME: data, PITON_FAUX_TPS: "400" });
    return { dir, source, socket, data, agent, env };
}

async function startDaemon(ctx) {
    const d = spawn(piton, pitonArgs(ctx.dir, ["daemon"]), { env: ctx.env, stdio: ["ignore", "ignore", "pipe"] });
    let err = "";
    d.stderr.on("data", (c) => (err += c));
    for (let i = 0; i < 100 && !err.includes("listening"); i++) await sleep(50);
    assert.ok(err.includes("listening"), "daemon didn't start: " + err);
    d.exited = new Promise((r) => d.on("exit", (code) => r(code)));
    return d;
}

async function stopDaemon(d) {
    d.kill("SIGTERM");
    await d.exited;
}

function viewClient(ctx) {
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
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: "chats", device: "mac" }) + "\n");
    c.wait = (pred, ms = 20000) => {
        const hit = c.lines.find(pred);
        if (hit) return Promise.resolve(hit);
        return new Promise((res, rej) => {
            c.waiters.push({ pred, resolve: res });
            setTimeout(() => rej(new Error(`timeout; last ${JSON.stringify(c.lines.slice(-3)).slice(0, 600)}`)), ms);
        });
    };
    c.reqRaw = async (type, args = {}) => {
        const id = `c-${++c.n}`;
        sock.write(JSON.stringify({ id, type, ...args }) + "\n");
        return c.wait((m) => m.type === "reply" && m.id === id, 60000);
    };
    c.req = async (type, args = {}) => {
        const reply = await c.reqRaw(type, args);
        if (!reply.ok) throw new Error(`${type}: ${reply.error}`);
        return reply.data;
    };
    c.close = () => sock.end();
    return c;
}

function agentRequest(socket, token, request) {
    return new Promise((resolve, reject) => {
        const sock = net.connect(socket);
        let buf = "";
        sock.on("data", (chunk) => (buf += chunk));
        sock.on("close", () => {
            try {
                resolve(buf.trim() ? JSON.parse(buf) : null);
            } catch (e) {
                reject(e);
            }
        });
        sock.on("error", reject);
        sock.write(JSON.stringify({ token, request }) + "\n");
    });
}

/// Polls `read` until `ok` holds of its value; fails with the last value.
async function until(read, ok, what, ms = 30000) {
    const deadline = Date.now() + ms;
    let last;
    while (Date.now() < deadline) {
        last = await read();
        if (ok(last)) return last;
        await sleep(100);
    }
    throw new Error(`${what}: ${JSON.stringify(last).slice(0, 600)}`);
}

/// The chat once its session is live and idle, with `files` pi files in its chain (the state database's view, through
/// `chat.open`'s entry and the daemon's own records).
const idle = (c, scope) =>
    until(
        () => c.req("chat.open", { scope }),
        (chat) => chat.session?.state === "live" && chat.session.status === "idle",
        "the chat's session didn't settle",
    );

/// The chain of chat `chat` as the state database keeps it.
function chain(ctx, chat) {
    const out = execFileSync("sqlite3", [
        "-json",
        join(ctx.dir, "state/piton.db"),
        `SELECT file, last_message_at, ended_at, indexed FROM chat_links WHERE chat = ${chat} ORDER BY position`,
    ]).toString();
    return out.trim() ? JSON.parse(out) : [];
}

/// Sends `text` and waits for the chat to settle again.
async function say(c, chat, scope, text, id) {
    await c.req("chat.send", { chat, message_id: id, text });
    return idle(c, scope);
}

/// The token and relay of a chat session's pi, from the faux `env` tool's output.
async function piChannel(c, chat, scope) {
    const { session } = await idle(c, scope);
    await c.req("session.watch", { session: session.key });
    const snapshot = await c.wait((m) => m.type === "snapshot" && m.session === session.key);
    const tool = snapshot.items.findLast((i) => i.type === "tool" && i.status === "done");
    assert.ok(tool, "the env tool ran");
    await c.req("session.unwatch", { session: session.key });
    return JSON.parse((await c.req("session.tool_output", { session: session.key, call_id: tool.call_id })).content[0].text);
}

const tests = {
    async "a project chat is opened, starts on its first prompt, and stays out of the session list and History"(ctx, d) {
        const c = viewClient(ctx);
        const scope = { kind: "project", source: ctx.source };
        const opened = await c.req("chat.open", { scope });
        assert.equal(opened.session, undefined, "no pi until the first prompt");
        assert.equal(opened.settings.kind, "rotating");
        assert.equal((await c.req("chat.open", { scope })).chat, opened.chat, "one chat per scope");
        await c.req("chat.send", { chat: opened.chat, message_id: "m1", text: "hello" });
        const live = await idle(c, scope);
        assert.equal(live.session.runtime, "sandbox", "a project chat runs sandboxed");
        assert.equal(live.session.workspace, ctx.source);
        const { sessions, groups } = await c.req("sessions.list");
        assert.equal(sessions.length, 0, "a chat's session isn't listed");
        assert.equal(groups.length, 0);
        assert.deepEqual((await c.req("projects.list")).recent, [], "a chat's session makes no recent project");
        // Clear Context, then the earlier file stays out of the project's History.
        assert.deepEqual(await c.req("chat.clear", { chat: opened.chat }), { cleared: true });
        await say(c, opened.chat, scope, "again", "m2");
        const files = chain(ctx, opened.chat);
        assert.equal(files.length, 2, JSON.stringify(files));
        assert.ok(files[0].ended_at && files[0].last_message_at, "the first file closed with its messages");
        const history = await c.req("project.sessions", { project: ctx.source });
        assert.deepEqual(history.sessions, [], "the chat's files aren't the project's History");
        // `piton attach` in the source never joins the chat's session.
        const attach = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.source, env: ctx.env, stdio: ["pipe", "pipe", "pipe"] });
        const code = await new Promise((r) => attach.on("exit", r));
        assert.equal(code, 3, "nothing to join in the source");
        c.close();
    },

    async "rotation by the idle gap, the token budget, and Clear Context; never twice without a message"(ctx, d) {
        const c = viewClient(ctx);
        const scope = { kind: "project", source: ctx.source };
        const { chat } = await c.req("chat.open", { scope });
        await say(c, chat, scope, "one", "a");
        assert.equal(chain(ctx, chat).length, 1);
        // Past the budget (a few faux tokens): the settled session rotates on its own. The daemon reads `[chats]` at
        // each decision, so the project's own file changes it between prompts.
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), "[chats.project]\ntoken_budget = 1\n");
        await say(c, chat, scope, "two", "b");
        await until(() => chain(ctx, chat), (links) => links.length === 2, "no rotation past the budget");
        // The new session has no message: a prompt after the gap doesn't rotate it again.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[chats.project]\nidle_gap = "1s"\n');
        await sleep(1500);
        await say(c, chat, scope, "three", "c");
        let links = chain(ctx, chat);
        assert.equal(links.length, 2, `rotated a session with no message: ${JSON.stringify(links)}`);
        // Now it has one: after the gap, the next prompt starts a new session first.
        await sleep(1500);
        await say(c, chat, scope, "four", "d");
        links = chain(ctx, chat);
        assert.equal(links.length, 3, JSON.stringify(links));
        // Clear Context rotates at once.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[chats.project]\nidle_gap = "1h"\n');
        await c.req("chat.clear", { chat });
        assert.equal(chain(ctx, chat).length, 4);
        // A cleared session has no message: clearing again changes nothing.
        await c.req("chat.clear", { chat });
        assert.equal(chain(ctx, chat).length, 4);
        // The history pages the earlier sessions, newest first, each with its boundary.
        const page = await c.req("chat.history", { chat, limit: 2 });
        assert.equal(page.sessions.length, 2);
        assert.ok(page.has_more);
        assert.ok(page.sessions[0].ended_at >= page.sessions[1].ended_at);
        assert.ok(page.sessions[0].items.some((i) => i.type === "user"), "a page carries the session's items");
        const older = await c.req("chat.history", { chat, before: page.sessions[1].ended_at });
        assert.equal(older.sessions.length, 1);
        assert.equal(older.has_more, false);
        c.close();
    },

    async "a restart keeps the chain, and the extension learns the session before"(ctx, d) {
        const c = viewClient(ctx);
        const scope = { kind: "app" };
        const { chat } = await c.req("chat.open", { scope });
        await say(c, chat, scope, "remember solarized", "a");
        assert.ok(existsSync(join(ctx.data, "piton/chat/.git")), "the app chat runs in Piton's data folder");
        await c.req("chat.clear", { chat });
        await say(c, chat, scope, "env", "b");
        const before = chain(ctx, chat);
        assert.equal(before.length, 2);
        c.close();
        await stopDaemon(d.current);
        d.current = await startDaemon(ctx);
        const again = viewClient(ctx);
        const reopened = await idle(again, scope);
        assert.equal(reopened.chat, chat);
        assert.deepEqual(chain(ctx, chat).map((l) => l.file), before.map((l) => l.file), "the restart resumed the same file");
        // The extension asks which session came before: the saved chain says, after the restart too.
        await say(again, chat, scope, "env", "c");
        const pi = await piChannel(again, chat, scope);
        const state = await agentRequest(pi.relay, pi.token, { type: "chat", op: { kind: "state" } });
        assert.equal(state.type, "state", JSON.stringify(state));
        assert.equal(state.previous.file, before[0].file);
        assert.deepEqual(state.scope, { kind: "app" });
        // The session's facts name its chat, which turns the chat extension on.
        const facts = await agentRequest(pi.relay, pi.token, { type: "facts" });
        assert.deepEqual(facts.owner, { kind: "chat", chat, scope: { kind: "app" } });
        // And the archive: the first session's turn is found and read back.
        const found = await until(
            () => agentRequest(pi.relay, pi.token, { type: "chat", op: { kind: "history_search", query: "solarized" } }),
            (r) => r.hits?.length === 1,
            "no archive hit",
        );
        assert.equal(found.hits[0].file, before[0].file);
        assert.match(found.hits[0].snippet, /solarized/);
        const read = await agentRequest(pi.relay, pi.token, {
            type: "chat",
            op: { kind: "history_read", file: found.hits[0].file, turn: found.hits[0].turn },
        });
        assert.equal(read.type, "turns", JSON.stringify(read));
        assert.match(read.turns[0].user, /remember solarized/);
        // Only the chat's own earlier files are read.
        const current = chain(ctx, chat).at(-1).file;
        const refused = await agentRequest(pi.relay, pi.token, { type: "chat", op: { kind: "history_read", file: current, turn: 0 } });
        assert.equal(refused.type, "chat_refused");
        assert.equal(refused.error.kind, "not_in_chain");
        // The current link's last message was saved: after the restart, a prompt past the gap still rotates (the app's
        // chat reads the global file at each decision).
        writeFileSync(join(ctx.dir, "config/config.toml"), 'tools.permissions.default_mode = "allow"\n[chats.app]\nidle_gap = "1s"\n');
        await sleep(1500);
        await say(again, chat, scope, "after the gap", "d");
        assert.equal(chain(ctx, chat).length, 3, "a gap rotation after the restart");
        // Memory: the agent's entry cites its session; over budget the agent can't grow it, the user can.
        const added = await agentRequest(pi.relay, pi.token, {
            type: "chat",
            op: { kind: "memory_write", change: { kind: "add", text: "Prefers solarized" } },
        });
        assert.equal(added.type, "memory", JSON.stringify(added));
        assert.equal(added.memory.entries[0].source.kind, "session");
        assert.equal(added.memory.entries[0].source.file, basename(chain(ctx, chat).at(-1).file), "it cites the current session");
        const { memory } = await again.req("chat.memory_change", { chat, change: { kind: "add", text: "Keyboard first" } });
        assert.deepEqual(memory.entries.map((e) => e.source.kind), ["session", "user"]);
        assert.deepEqual((await again.req("chat.memory", { chat })).entries.length, 2);
        again.close();
    },

    async "a parent's chat runs in the parent's worker, made from its item or reused"(ctx, d) {
        const c = viewClient(ctx);
        // A session in the source records the Epic, as its workflow tools do.
        const recorder = await liveSession(c, ctx.source, { prompt: "env", title: "recorder" });
        assert.equal(recorder.state, "live", JSON.stringify(recorder));
        const key = recorder.key;
        await c.req("session.watch", { session: key });
        // The env tool may have finished before the watch: in the snapshot, or in a change after it.
        const tools = () =>
            c.lines
                .filter((m) => m.session === key)
                .flatMap((m) => (m.type === "snapshot" ? m.items : m.change?.item ? [m.change.item] : []))
                .filter((i) => i?.type === "tool" && i.status === "done");
        const tool = (await until(tools, (found) => found.length > 0, "no env tool"))[0];
        const pi = JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
        const item = (n) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title: `Epic ${n}` });
        for (const n of [10, 20]) {
            const started = await agentRequest(pi.relay, pi.token, {
                type: "workflow_entity_started",
                directory: join(ctx.source, `.piton/.local/epics/${n}-e`),
                owner: { kind: "tracked", item: item(n) },
                shape: { kind: "epic", branches: { base: "main", relation: "none" } },
                workflow: { kind: "epic" },
            });
            assert.equal(started.type, "relations", JSON.stringify(started));
        }
        await c.req("session.stop", { session: key });
        // Not a recorded parent: refused.
        const unknown = await c.reqRaw("chat.open", { scope: { kind: "parent", source: ctx.source, item: item(30) } });
        assert.equal(unknown.ok, false);
        assert.match(unknown.error, /isn't an Epic or a parent Task/);
        // A new worker, named from the item.
        const scope = { kind: "parent", source: ctx.source, item: item(10) };
        const { chat, settings } = await c.req("chat.open", { scope });
        assert.equal(settings.kind, "parent");
        await c.req("chat.send", { chat, message_id: "a", text: "hello" });
        const live = await until(() => c.req("chat.open", { scope }), (o) => o.session?.state === "live", "no parent session", 60000);
        assert.deepEqual(live.session.checkout, { kind: "worker", name: "10-epic-10" });
        assert.deepEqual((await c.req("sessions.list")).sessions.map((s) => s.key), [key], "only the recorder is listed");
        // A parent's chat doesn't clear.
        await idle(c, scope);
        const clear = await c.reqRaw("chat.clear", { chat });
        assert.equal(clear.ok, false);
        assert.match(clear.error, /doesn't clear/);
        // The other Epic's worker exists already: its chat runs there.
        const made = execFileSync(piton, pitonArgs(ctx.dir, ["worker", "create", "epic twenty", "--source", ctx.source, "--item-id", "github:o/r#20", "--json"]), { env: ctx.env }).toString();
        const worker = JSON.parse(made).worker.path;
        const other = { kind: "parent", source: ctx.source, item: item(20) };
        const opened = await c.req("chat.open", { scope: other });
        await c.req("chat.send", { chat: opened.chat, message_id: "b", text: "hello" });
        const reused = await until(() => c.req("chat.open", { scope: other }), (o) => o.session?.state === "live", "no reused session", 60000);
        assert.equal(reused.session.workspace, worker);
        assert.equal(readdirSync(join(ctx.dir, "Projects/repo.workers")).length, 2, "no third worker");
        c.close();
    },
};

let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    const ctx = setup();
    const d = { current: await startDaemon(ctx) };
    try {
        await test(ctx, d);
        console.log(`ok    ${name}`);
    } catch (e) {
        failed++;
        console.log(`FAIL  ${name}\n${e.stack}`);
        try {
            console.log(execFileSync("tail", ["-40", join(ctx.dir, "piton.log")]).toString());
        } catch {}
    } finally {
        await stopDaemon(d.current);
        rmSync(ctx.dir, { recursive: true, force: true });
    }
}
process.exit(failed ? 1 : 0);
