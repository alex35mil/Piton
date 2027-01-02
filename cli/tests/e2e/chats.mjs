// End-to-end tests of chats in the daemon: app, project, and parent chats over internal sessions, with real pi (the faux
// model) in the real sandbox. Rotation by the idle gap, the token budget, and Clear Context; the handoff after a daemon
// restart; the hidden sessions; a parent chat's worker, new and reused; and the archive's search and reads.
//
// Usage (in cli/): cargo build && node tests/e2e/chats.mjs, or `mise run cli:test:host`. App and project chats run
// sandboxed and sandboxes don't nest, so in a sandbox (`piton sandbox inside`) it fails at once, naming the group.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

import { asParts, boxDraft, configHome, liveSession, newDrafts, newSession, piton, pitonArgs, projectID, projectNow, requireHost, testEnv, writeConfig } from "./config.mjs";
import { answering, said } from "./questions.mjs";
import { pausedCheckout } from "./worker-fixture.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { stdio: "pipe" }).toString().trim();

requireHost(piton, "chats.mjs", "app and project chats run pi in the real sandbox, and sandboxes don't nest");

/// A scratch folder: a project under a root (with an origin, so a parent chat's worker can be made), pi's agent
/// directory, the daemon's state folder, Piton's data folder (the Assistant's), and `[chats]` from `chats`.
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
        host: {
            projects: { folders: [projects], favorites: [source] },
            development: { socket },
            logging: { file: join(dir, "piton.log") },
            pi: { args: ["-e", ext, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: false }, fnox: { enabled: false }, tailscale: { enabled: false } },
        },
        // The project is a favorite: the list always carries its chat.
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
        sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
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
const idle = (c, subject) =>
    until(
        () => c.req("chat.open", { subject }),
        (chat) => chat.session?.state === "live" && chat.session.status === "idle",
        "the chat's session didn't settle",
    );

/// The chain of chat `chat` as the state database keeps it.
function chain(ctx, chat) {
    const out = execFileSync("sqlite3", [
        "-json",
        join(ctx.dir, "state/piton.db"),
        `SELECT path AS file, message_at AS last_message_at, ended_at, indexed FROM conversations WHERE chat = ${chat} ORDER BY position`,
    ]).toString();
    return out.trim() ? JSON.parse(out) : [];
}

/// The model that answered last in the chat's current file, as pi saved it.
function answeredBy(ctx, chat) {
    const entries = readFileSync(chain(ctx, chat).at(-1).file, "utf8").trim().split("\n").map((l) => JSON.parse(l));
    return entries.findLast((e) => e.type === "message" && e.message.role === "assistant").message.model;
}

/// Sends `text` and waits for the chat to settle again.
async function say(c, chat, subject, text, id) {
    await c.req("chat.send", { chat, message_id: id, text });
    return idle(c, subject);
}

/// The token and relay of a chat session's pi, from the faux `env` tool's output.
async function piChannel(c, chat, subject) {
    const { session } = await idle(c, subject);
    await c.req("session.watch", { session: session.key });
    const snapshot = await c.wait((m) => m.type === "snapshot" && m.session === session.key);
    const tool = snapshot.items.findLast((i) => i.type === "tool" && i.status === "done");
    assert.ok(tool, "the env tool ran");
    await c.req("session.unwatch", { session: session.key });
    return JSON.parse((await c.req("session.tool_output", { session: session.key, call_id: tool.call_id })).content[0].text);
}

/// The token and relay of a session's pi, from the faux `env` tool's latest output once the session's view shows at
/// least `count` finished `env` calls (a restarted pi's own comes after the earlier ones in the same file).
async function sessionChannel(c, key, count = 1) {
    await c.req("session.watch", { session: key });
    const tools = () => {
        const byId = new Map();
        for (const m of c.lines.filter((m) => m.session === key)) {
            const items = m.type === "snapshot" ? m.items : m.change?.item ? [m.change.item] : [];
            for (const i of items) if (i?.type === "tool" && i.status === "done") byId.set(i.call_id, i);
        }
        return [...byId.values()];
    };
    const tool = (await until(tools, (found) => found.length >= count, "no env tool", 60000)).at(-1);
    await c.req("session.unwatch", { session: key });
    return JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
}

/// The session list as the apps get it.
const list = (c) => c.req("sessions.list");

/// Another repository with a history and a bare `origin` of its own, as `setup` makes the project's.
function repository(ctx, path) {
    const origin = `${path}-origin.git`;
    mkdirSync(path, { recursive: true });
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
    git(path, "init", "-q", "-b", "main");
    git(path, "config", "user.email", "t@t");
    git(path, "config", "user.name", "t");
    writeFileSync(join(path, ".gitignore"), "/.piton/.local\n");
    git(path, "add", ".");
    git(path, "commit", "-q", "-m", basename(path));
    git(path, "remote", "add", "origin", origin);
    git(path, "push", "-q", "-u", "origin", "main");
    git(path, "remote", "set-head", "origin", "main");
}

const item10 = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };

/// Records Epic #10 in `source`, as the workflow tools of the session with channel `pi` do.
async function recordEpic(source, pi) {
    const recorded = await agentRequest(pi.relay, pi.token, {
        type: "workflow_entity_started",
        start: "new",
        directory: join(source, ".piton/.local/epics/10-e"),
        owner: { kind: "tracked", item: item10 },
        shape: { kind: "epic", branches: { base: "main", relation: "none" } },
        workflow: { kind: "epic" },
    });
    assert.equal(recorded.type, "relations", JSON.stringify(recorded));
}

/// Stops the chat's session, and waits until it did.
async function stopChat(c, chat, subject) {
    await c.req("chat.stop", { chat });
    await until(() => list(c), (l) => l.chats.find((one) => one.chat === chat).session?.state === "stopped", "the chat didn't stop");
}

const tests = {
    async "the list carries the chats: the app's, every favorite's, and a parent's heading its group"(ctx, d) {
        const c = viewClient(ctx);
        // At start: the Assistant, and the favorite project's (saved so the sidebar lists it), named by the daemon.
        const first = await list(c);
        assert.deepEqual(
            first.chats.map((chat) => [chat.subject.kind, chat.name, chat.favorite]),
            [
                ["app", "Assistant", false],
                ["project", "repo's agent", true],
            ],
        );
        assert.equal(first.chats[1].subject.project.path, ctx.source);
        assert.equal(first.chats[1].session, undefined, "no pi until the first message");
        // The favorite was never worked in: its chat is saved, but has no message, so opening it says it's new.
        const fresh = await c.req("project.open", { project: ctx.source });
        assert.equal(fresh.project.first_open, true, "a favorite's saved chat isn't use");
        // A chat's session is listed only with its chat, once it has one.
        const projectChat = first.chats[1].chat;
        await c.req("chat.send", { chat: projectChat, message_id: "m1", text: "hello" });
        const running = await until(
            () => list(c),
            // pi reports its last message apart from the session going live.
            (l) => {
                const chat = l.chats.find((chat) => chat.chat === projectChat);
                return chat?.session?.state === "live" && chat.message_at;
            },
            "the project chat's live session, or its last message, isn't in its entry",
        );
        assert.equal(running.sessions.length, 0, "not among the sessions");
        assert.equal((await c.req("project.open", { project: ctx.source })).project.first_open, false, "its chat was used");
        // A parent's chat: the Epic's own earlier session (in a worker: at the source it would be a thread, which no group
        // holds) is a child of its group, headed by the chat.
        const epic = await liveSession(c, ctx.source, {
            prompt: "env",
            title: "epic",
            checkout: "new_worker",
            item: { id: "github:o/r#10", reference: "#10", title: "Epic 10" },
        });
        await c.req("session.watch", { session: epic.key });
        const tools = () =>
            c.lines
                .filter((m) => m.session === epic.key)
                .flatMap((m) => (m.type === "snapshot" ? m.items : m.change?.item ? [m.change.item] : []))
                .filter((i) => i?.type === "tool" && i.status === "done");
        const tool = (await until(tools, (found) => found.length > 0, "no env tool"))[0];
        const pi = JSON.parse((await c.req("session.tool_output", { session: epic.key, call_id: tool.call_id })).content[0].text);
        const item = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        // It goes on with an Epic started before: it stays a session of its own.
        const started = await agentRequest(pi.relay, pi.token, {
            type: "workflow_entity_started",
            start: "resumed",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        assert.equal(started.type, "relations", JSON.stringify(started));
        // Recorded, its chat is listed at once, before anyone opens it (an Epic in progress shows in ⌘T and heads its
        // group), with no pi.
        const listed = await until(
            () => list(c),
            (l) => l.chats.some((chat) => chat.subject.kind === "parent" && chat.subject.item.id === item.id),
            "the recorded Epic's chat isn't listed",
        );
        const epicChat = listed.chats.find((chat) => chat.subject.kind === "parent").chat;
        assert.equal(listed.chats.find((chat) => chat.chat === epicChat).session, undefined, "no pi until its first message");
        assert.equal((await c.req("chat.open", { subject: { kind: "parent", project: await projectID(c, ctx.source), item } })).chat, epicChat);
        const grouped = await until(
            () => list(c),
            (l) => l.groups.some((g) => g.chat === epicChat),
            "no group headed by the Epic's chat",
        );
        const group = grouped.groups.find((g) => g.chat === epicChat);
        assert.deepEqual(group.children, [{ kind: "session", session: epic.key }], "the Epic's own session is a child");
        assert.equal(group.session, undefined, "no parent session card any more");
        const entry = grouped.chats.find((chat) => chat.chat === epicChat);
        assert.equal(entry.name, "Epic 10");
        assert.equal(entry.parent, "epic");
        c.close();
    },

    async "each project has its own chats"(ctx, d) {
        let c = viewClient(ctx);
        const app = ctx.source;
        const away = (name) => join(ctx.dir, "Projects", name);
        const theirsHere = () => {
            for (const more of ["", ".workers"]) if (existsSync(app + more)) renameSync(app + more, away("mine") + more);
            for (const more of ["", ".workers"]) if (existsSync(away("theirs") + more)) renameSync(away("theirs") + more, app + more);
        };
        const mineHere = () => {
            for (const more of ["", ".workers"]) if (existsSync(app + more)) renameSync(app + more, away("theirs") + more);
            for (const more of ["", ".workers"]) if (existsSync(away("mine") + more)) renameSync(away("mine") + more, app + more);
        };
        repository(ctx, away("theirs"));
        const elsewhere = /another project's repository is at/;
        const chatOp = (pi, op) => agentRequest(pi.relay, pi.token, { type: "chat", op });
        const texts = async (chat) => (await c.req("chat.memory", { chat })).entries.map((e) => e.text);
        // Each project has defaults of its own, which the list shows for its chats: none for one whose repository isn't there.
        const configure = (path, model, gate) => {
            mkdirSync(join(path, ".piton"), { recursive: true });
            writeFileSync(join(path, ".piton/config.local.toml"), `[sessions.defaults.models]\nmain = "${model}"\n[sessions.defaults.gates]\n${gate}\n`);
        };
        configure(app, "faux/faux-1", "plan = true\nsubmit = false");
        configure(away("theirs"), "faux/faux-2", "plan = false");
        const shows = (wanted) =>
            until(
                () => list(c),
                (l) => wanted.every(([one, model, gates]) => {
                    const entry = l.chats.find((entry) => entry.chat === one);
                    return entry.models.default.model === model && JSON.stringify(entry.gates) === JSON.stringify(gates);
                }),
                `the list doesn't show ${JSON.stringify(wanted)}`,
            );
        const waits = (plan, submit) => ({ plan, submit, ship: true });

        // The first project: its chat with an earlier conversation and a memory, a thread, and an Epic's chat in its worker.
        const mine = await projectID(c, app);
        const subject = { kind: "project", project: mine };
        const { chat } = await c.req("chat.open", { subject });
        await say(c, chat, subject, "remember solarized", "a");
        await c.req("chat.clear", { chat });
        await say(c, chat, subject, "env", "b");
        await c.req("chat.memory_change", { chat, change: { kind: "add", text: "Mine only" } });
        const thread = await liveSession(c, app, { prompt: "env", title: "thread" });
        const threadChannel = await sessionChannel(c, thread.key);
        await recordEpic(app, threadChannel);
        const epicSubject = { kind: "parent", project: mine, item: item10 };
        const epic = (await c.req("chat.open", { subject: epicSubject })).chat;
        await say(c, epic, epicSubject, "env", "c");
        // The Epic has a Task, which a session in each project works on.
        const item11 = { id: "github:o/r#11", reference: "#11", title: "Task 11" };
        const planned = await agentRequest(threadChannel.relay, threadChannel.token, { type: "children_planned", parent: item10.id, children: [item11] });
        assert.equal(planned.type, "relations", JSON.stringify(planned));
        const task = await liveSession(c, app, { prompt: "env", title: "task", item: item11 });
        await c.req("session.stop", { session: task.key });
        const favorite = (wanted) =>
            until(() => list(c), (l) => l.chats.filter((one) => one.favorite).map((one) => one.subject.project.id).join() === String(wanted), "the star isn't its");
        await favorite(mine);
        await shows([[chat, "faux/faux-1"], [epic, "faux/faux-1", waits(true, false)]]);
        await until(() => chain(ctx, chat), (links) => links[0]?.indexed === 1, "its first conversation isn't in the archive");
        const files = chain(ctx, chat).map((l) => l.file);
        for (const [one, about] of [[chat, subject], [epic, epicSubject]]) await stopChat(c, one, about);
        await c.req("session.stop", { session: thread.key });

        // The second one has chats of its own, and none of the first one's.
        theirsHere();
        const theirs = await projectID(c, app);
        assert.notEqual(theirs, mine);
        assert.equal((await c.req("project.open", { project: app })).project.first_open, true);
        // No list was made while the folder was empty.
        await favorite(theirs);
        const other = { kind: "project", project: theirs };
        const opened = await c.req("chat.open", { subject: other });
        assert.deepEqual([opened.chat === chat, opened.session, opened.memory.size], [false, undefined, 0]);
        for (const about of [subject, epicSubject]) assert.match((await c.reqRaw("chat.open", { subject: about })).error, elsewhere);
        for (const one of [chat, epic]) {
            assert.match((await c.reqRaw("chat.send", { chat: one, message_id: `no-${one}`, text: "hi" })).error, elsewhere);
            assert.match((await c.reqRaw("models.list", { chat: one })).error, elsewhere);
        }
        // The user can still read it.
        const first = (await list(c)).chats.find((one) => one.chat === chat);
        assert.deepEqual([first.subject.project.id, first.session.state], [mine, "stopped"]);
        await c.req("session.watch", { session: first.session.key });
        const shown = await c.wait((m) => m.type === "snapshot" && m.session === first.session.key);
        const read = await c.req("conversation.history", { session: first.session.key, before: shown.first_id, limit: 50 });
        assert.match(JSON.stringify(read.items), /remember solarized/);
        await c.req("session.unwatch", { session: first.session.key });
        await say(c, opened.chat, other, "env", "d");
        const pi = await piChannel(c, opened.chat, other);
        const state = await chatOp(pi, { kind: "state" });
        assert.deepEqual([state.chat, state.previous], [opened.chat, undefined]);
        assert.deepEqual((await chatOp(pi, { kind: "memory_read" })).memory.entries, []);
        assert.deepEqual((await chatOp(pi, { kind: "history_search", query: "solarized" })).hits, []);
        assert.equal((await chatOp(pi, { kind: "history_read", file: files[0], turn: 0 })).error.kind, "not_in_chain");
        assert.equal((await chatOp(pi, { kind: "memory_write", change: { kind: "add", text: "Theirs" } })).type, "memory");
        // So has a thread of it, whose memory is its project's chat's.
        const second = await liveSession(c, app, { prompt: "env", title: "second" });
        const threadPi = await sessionChannel(c, second.key);
        assert.deepEqual((await chatOp(threadPi, { kind: "memory_read" })).memory.entries.map((e) => e.text), ["Theirs"]);
        assert.equal((await chatOp(threadPi, { kind: "memory_write", change: { kind: "add", text: "Their thread's" } })).type, "memory");
        assert.deepEqual([await texts(chat), await texts(opened.chat)], [["Mine only"], ["Theirs", "Their thread's"]]);
        const sends = (channel, to) => agentRequest(channel.relay, channel.token, { type: "message_send", kind: "send", to, text: "hello" });
        const refuses = async (channel, chats) => {
            for (const one of chats) {
                const agent = { kind: "chat", chat: one };
                for (const op of [{ kind: "read", agent }, { kind: "search", agent, query: "env" }]) {
                    const answer = await agentRequest(channel.relay, channel.token, { type: "agent_conversation", op });
                    assert.equal(answer.refusal?.kind, "other_project", JSON.stringify(answer));
                }
                assert.equal((await sends(channel, { kind: "agent", agent })).refusal?.kind, "other_project");
            }
        };
        await refuses(threadPi, [chat, epic]);
        const toProject = await sends(threadPi, { kind: "agent", agent: { kind: "project" } });
        assert.equal(toProject.type, "message_sent", JSON.stringify(toProject));
        const db = (query) => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]).toString().trim();
        const recipient = (sent) => {
            assert.equal(sent.type, "message_sent", JSON.stringify(sent));
            // Nothing takes messages in these sessions: one that waits would keep its chat from being idle.
            return db(`DELETE FROM messages WHERE id = ${sent.id} RETURNING coalesce('chat:' || to_chat, 'session:' || to_session)`);
        };
        assert.equal(recipient(toProject), `chat:${opened.chat}`);
        const agents = await agentRequest(threadPi.relay, threadPi.token, { type: "message_send", kind: "list_agents" });
        assert.deepEqual(agents.agents.map((agent) => agent.address), [{ kind: "chat", chat: opened.chat }], JSON.stringify(agents));
        const resumed = await c.reqRaw("session.resume", { project: theirs, file: files[0] });
        assert.match(resumed.error, new RegExp(`is chat ${chat}'s`));

        // The same Epic in both: each has its chat, and a worker's deletion takes only its own project's.
        const otherEpic = { kind: "parent", project: theirs, item: item10 };
        const secondEpic = (await c.req("chat.open", { subject: otherEpic })).chat;
        assert.notEqual(secondEpic, epic);
        await shows([[chat], [epic, undefined, waits(true, true)], [opened.chat, "faux/faux-2"], [secondEpic, "faux/faux-2", waits(false, true)]]);
        await say(c, secondEpic, otherEpic, "env", "e");
        const worker = (await c.req("chat.open", { subject: otherEpic })).session.workspace;
        // The Task's session there has that Epic's chat as its parent, and is its child.
        const secondTask = await liveSession(c, app, { prompt: "env", title: "second task", item: item11 });
        const taskPi = await sessionChannel(c, secondTask.key);
        assert.equal(recipient(await sends(taskPi, { kind: "parent" })), `chat:${secondEpic}`);
        const toChild = { kind: "child", child: { kind: "item", item: "#11" } };
        assert.equal(recipient(await sends(await piChannel(c, secondEpic, otherEpic), toChild)), `session:${secondTask.key}`);
        await c.req("session.stop", { session: secondTask.key });
        const groups = (await list(c)).groups.map((group) => group.chat).sort();
        assert.deepEqual(groups, [epic, secondEpic].sort(), "one group each");
        const check = await c.req("worker.delete_check", { path: worker });
        assert.deepEqual([check.chat.chat, check.chat.fate], [secondEpic, "history"]);
        await c.req("worker.delete", { path: worker, seen: check.seen });
        await until(() => list(c), (l) => !l.chats.some((one) => one.chat === secondEpic), "its chat is still listed");
        assert.ok((await list(c)).chats.some((one) => one.chat === epic), "the first one's stays");
        const retired = async (project) => (await c.req("project.sessions", { project })).sessions.filter((e) => e.kind === "chat").map((e) => e.chat);
        assert.deepEqual(await retired(theirs), [secondEpic]);

        // The same after a restart.
        await stopChat(c, opened.chat, other);
        await c.req("session.stop", { session: second.key });
        c.close();
        await stopDaemon(d.current);
        d.current = await startDaemon(ctx);
        c = viewClient(ctx);
        assert.equal((await c.req("chat.open", { subject: other })).chat, opened.chat);
        assert.match((await c.reqRaw("chat.send", { chat, message_id: "still", text: "hi" })).error, elsewhere);

        // The first one back: everything of it is there, and nothing of the other.
        mineHere();
        assert.equal(await projectID(c, app), mine);
        assert.match((await c.reqRaw("chat.send", { chat: opened.chat, message_id: "f", text: "hi" })).error, elsewhere);
        assert.equal((await c.req("chat.open", { subject })).chat, chat);
        assert.deepEqual([await texts(chat), await retired(mine)], [["Mine only"], []]);
        await say(c, chat, subject, "env", "g");
        assert.deepEqual(chain(ctx, chat).map((l) => l.file), files, "the same conversation");
        const back = await piChannel(c, chat, subject);
        assert.equal((await chatOp(back, { kind: "history_search", query: "solarized" })).hits.length, 1);
        assert.equal((await c.req("chat.open", { subject: epicSubject })).chat, epic);
        await favorite(mine);
        await shows([[chat, "faux/faux-1"], [epic, "faux/faux-1", waits(true, false)], [opened.chat]]);
        await say(c, epic, epicSubject, "env", "h");
        // And the other way round: none of the second one's is read, written to, or a parent or child.
        const firstTask = await liveSession(c, app, { prompt: "env", title: "task again", item: item11 });
        const firstPi = await sessionChannel(c, firstTask.key);
        await refuses(firstPi, [opened.chat, secondEpic]);
        assert.equal((await chatOp(firstPi, { kind: "memory_write", change: { kind: "add", text: "Our thread's" } })).type, "memory");
        assert.deepEqual((await chatOp(back, { kind: "memory_read" })).memory.entries.map((e) => e.text), ["Mine only", "Our thread's"]);
        assert.deepEqual(await texts(opened.chat), ["Theirs", "Their thread's"]);
        assert.equal(recipient(await sends(firstPi, { kind: "agent", agent: { kind: "project" } })), `chat:${chat}`);
        assert.equal(recipient(await sends(firstPi, { kind: "parent" })), `chat:${epic}`);
        assert.equal(recipient(await sends(await piChannel(c, epic, epicSubject), toChild)), `session:${firstTask.key}`);
        c.close();
    },

    async "a chat's first session starts only for its own project"(ctx, d) {
        const c = viewClient(ctx);
        const app = ctx.source;
        const away = (name) => join(ctx.dir, "Projects", name);
        repository(ctx, away("theirs"));
        const thread = await liveSession(c, app, { prompt: "env", title: "thread" });
        await recordEpic(app, await sessionChannel(c, thread.key));
        await c.req("session.stop", { session: thread.key });
        const subject = { kind: "parent", project: await projectID(c, app), item: item10 };
        const { chat } = await c.req("chat.open", { subject });
        const shown = async () => (await list(c)).chats.find((one) => one.chat === chat).session;
        // Its worker is being made while another repository comes to the folder.
        const checkout = pausedCheckout(ctx, app);
        await c.req("chat.send", { chat, message_id: "a", text: "only for mine" });
        await until(checkout.reached, (there) => there, "no worker is at its checkout");
        renameSync(app, away("mine"));
        renameSync(away("theirs"), app);
        checkout.release();
        const failed = await until(shown, (session) => session?.state === "failed", "it didn't fail");
        assert.match(failed.message, /another (repository|folder|project's repository)/);
        assert.ok(failed.draft, "its prompt is kept");
        assert.deepEqual(chain(ctx, chat), [], "no pi started");
        // At home it goes on.
        renameSync(app, away("theirs"));
        renameSync(away("mine"), app);
        await c.req("session.retry", { session: failed.key });
        await idle(c, subject);
        assert.match(readFileSync(chain(ctx, chat)[0].file, "utf8"), /only for mine/);
        c.close();
    },

    async "a running chat keeps to its own project's settings"(ctx, d) {
        const c = viewClient(ctx);
        const app = ctx.source;
        mkdirSync(join(app, ".piton"), { recursive: true });
        writeFileSync(join(app, ".piton/config.local.toml"), '[sessions.defaults.gates]\nplan = true\n[chats.project]\nhistory_search = { enabled = false }\nmemory = { write_mode = "manual" }\n');
        repository(ctx, join(ctx.dir, "Projects/theirs"));
        const project = await projectID(c, app);
        const subject = { kind: "project", project };
        const { chat } = await c.req("chat.open", { subject });
        await say(c, chat, subject, "env", "a");
        const pi = await piChannel(c, chat, subject);
        const thread = await liveSession(c, app, { prompt: "env", title: "thread" });
        await recordEpic(app, await sessionChannel(c, thread.key));
        const epicSubject = { kind: "parent", project, item: item10 };
        const epic = (await c.req("chat.open", { subject: epicSubject })).chat;
        await say(c, epic, epicSubject, "env", "b");
        const epicPi = await piChannel(c, epic, epicSubject);
        const gates = async () => (await agentRequest(epicPi.relay, epicPi.token, { type: "facts" })).gates;
        const asks = (op) => agentRequest(pi.relay, pi.token, { type: "chat", op });
        const write = { kind: "memory_write", change: { kind: "add", text: "x" } };
        assert.deepEqual(await gates(), { plan: true, submit: true, ship: true });
        assert.equal((await asks(write)).error.error.kind, "manual");
        // Another repository is there: nothing of it counts, and what its own settings say can't be read.
        renameSync(app, join(ctx.dir, "Projects/mine"));
        renameSync(join(ctx.dir, "Projects/theirs"), app);
        assert.deepEqual(await gates(), { plan: true, submit: true, ship: true });
        const changed = await c.reqRaw("chat.set_gates", { chat: epic, gates: { submit: false } });
        assert.match(changed.error, /can't read the gates it follows: another project's repository/);
        for (const op of [write, { kind: "history_search", query: "env" }]) {
            assert.match((await asks(op)).error.message, /another project's repository/, op.kind);
        }
        // The user's own entry goes in.
        await c.req("chat.memory_change", { chat, change: { kind: "add", text: "Mine" } });
        renameSync(app, join(ctx.dir, "Projects/theirs"));
        renameSync(join(ctx.dir, "Projects/mine"), app);
        // The same when its own file says something that can't be used.
        const local = join(app, ".piton/config.local.toml");
        const settings = readFileSync(local, "utf8");
        writeFileSync(local, settings.replace("plan = true", 'plan = "yes"'));
        assert.deepEqual(await gates(), { plan: true, submit: true, ship: true });
        assert.match((await c.reqRaw("chat.set_gates", { chat: epic, gates: { submit: false } })).error, /can't read the gates it follows: .*config\.local\.toml/);
        writeFileSync(local, settings);
        assert.deepEqual((await c.req("chat.set_gates", { chat: epic, gates: { submit: false } })).gates, { plan: true, submit: false, ship: true });
        assert.equal((await asks({ kind: "history_search", query: "env" })).error.kind, "search_off");
        c.close();
    },

    async "a moved project's chats go on through the link left in its place"(ctx, d) {
        const c = viewClient(ctx);
        const unused = join(ctx.dir, "Projects/unused");
        repository(ctx, unused);
        const subjects = [];
        for (const path of [ctx.source, unused]) subjects.push({ kind: "project", project: await projectID(c, path) });
        const chats = [];
        for (const subject of subjects) chats.push((await c.req("chat.open", { subject })).chat);
        await say(c, chats[0], subjects[0], "hello", "a");
        await stopChat(c, chats[0], subjects[0]);
        for (const path of [ctx.source, unused]) {
            renameSync(path, `${path}-moved`);
            symlinkSync(`${path}-moved`, path);
        }
        // One goes on with its session, the other starts its first.
        for (const [chat, files] of [[chats[0], 1], [chats[1], 1]]) {
            await c.req("chat.send", { chat, message_id: "b", text: "again" });
            const settled = (l) => l.chats.find((one) => one.chat === chat)?.session;
            await until(() => list(c), (l) => settled(l)?.state === "live" && settled(l).status === "idle", "its session didn't settle", 60000);
            await until(() => chain(ctx, chat), (links) => links.length === files && links[0].last_message_at, "its message isn't kept");
        }
        c.close();
    },

    // Stopped right after Clear Context, its newest conversation has no file yet.
    async "a chat goes on where its project was moved to, with its memory and its earlier conversations"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const { chat } = await c.req("chat.open", { subject });
        await say(c, chat, subject, "remember solarized", "a");
        await say(c, chat, subject, "env", "b");
        const pi = await piChannel(c, chat, subject);
        const added = await agentRequest(pi.relay, pi.token, { type: "chat", op: { kind: "memory_write", change: { kind: "add", text: "Solarized" } } });
        assert.equal(added.type, "memory", JSON.stringify(added));
        const [entry] = added.memory.entries;
        await c.req("chat.clear", { chat });
        await idle(c, subject);
        await stopChat(c, chat, subject);
        const before = chain(ctx, chat).map((link) => basename(link.file));
        const text = readFileSync(chain(ctx, chat)[0].file, "utf8");
        const to = join(ctx.dir, "Projects/web");
        execFileSync(piton, pitonArgs(ctx.dir, ["project", "move", ctx.source, to]), { env: ctx.env });
        const cited = await c.req("chat.memory_source", { chat, entry: entry.id });
        assert.equal(cited.turn.turn, entry.source.turn, JSON.stringify(cited));
        await say(c, chat, subject, "env", "c");
        const links = chain(ctx, chat);
        assert.deepEqual(links.map((link) => basename(link.file)), before, "its chain is the one it had");
        for (const { file } of links) assert.equal(JSON.parse(readFileSync(file, "utf8").split("\n")[0]).cwd, to);
        assert.equal(readFileSync(links[0].file, "utf8").split("\n").slice(1).join("\n"), text.split("\n").slice(1).join("\n"));
        // Another client: the first one still has the snapshot of before.
        const other = viewClient(ctx);
        const now = await piChannel(other, chat, subject);
        other.close();
        const found = await until(
            () => agentRequest(now.relay, now.token, { type: "chat", op: { kind: "history_search", query: "solarized" } }),
            (r) => r.hits?.length > 0,
            "the earlier conversation isn't found",
        );
        assert.equal(found.hits[0].file, links[0].file);
        const read = await agentRequest(now.relay, now.token, { type: "chat", op: { kind: "history_read", file: links[0].file, turn: found.hits[0].turn } });
        assert.match(read.turns[0].user, /remember solarized/);
        c.close();
    },

    async "a moved project's agent starts an Epic in the chat it has"(ctx, d) {
        let c = viewClient(ctx);
        // The project and its workers are in one folder, which is moved with both.
        const team = join(ctx.dir, "Projects/team");
        const app = join(team, "app");
        repository(ctx, app);
        mkdirSync(join(app, ".piton"), { recursive: true });
        writeFileSync(join(app, ".piton/config.local.toml"), '[sessions.permissions]\nstart_session = "allow"\n');
        const project = await projectID(c, app);
        const subject = { kind: "project", project };
        const epicSubject = { kind: "parent", project, item: item10 };
        const { chat } = await c.req("chat.open", { subject });
        await say(c, chat, subject, "env", "a");
        await recordEpic(app, await piChannel(c, chat, subject));
        const epic = (await c.req("chat.open", { subject: epicSubject })).chat;
        await say(c, epic, epicSubject, "hello", "b");
        const gates = { plan: true, submit: false, ship: false };
        await c.req("chat.set_gates", { chat: epic, gates });
        await stopChat(c, chat, subject);
        await stopChat(c, epic, epicSubject);
        renameSync(team, join(ctx.dir, "Projects/moved"));
        symlinkSync(join(ctx.dir, "Projects/moved"), team);
        // Anew, so what it shows is only from here on.
        c.close();
        c = viewClient(ctx);
        await say(c, chat, subject, "env", "c");
        const pi = await piChannel(c, chat, subject);
        const started = await agentRequest(pi.relay, pi.token, { type: "session_start", work: { kind: "item", item: "#10" }, instructions: "go on here" });
        assert.equal(started.started?.chat, epic, JSON.stringify(started));
        const parents = async () => (await list(c)).chats.filter((one) => one.subject.kind === "parent");
        const entry = async () => (await parents()).find((one) => one.chat === epic);
        await until(entry, (one) => one.session?.status === "idle", "the Epic's chat didn't take it", 60000);
        assert.deepEqual((await entry()).gates, gates, "its own gates");
        const links = chain(ctx, epic);
        assert.equal(links.length, 1, "the same conversation");
        assert.match(readFileSync(links[0].file, "utf8"), /go on here/);
        assert.deepEqual((await parents()).map((one) => one.chat), [epic], "no second chat");
        c.close();
    },

    async "a project never worked in says so when it opens"(ctx, d) {
        const c = viewClient(ctx);
        const other = join(ctx.dir, "Projects/other");
        mkdirSync(other);
        git(other, "init", "-q", "-b", "main");
        const opened = await c.req("project.open", { project: other });
        assert.equal(opened.state, "ready", JSON.stringify(opened));
        assert.equal(opened.project.first_open, true);
        // Its chat opened but never used: still new.
        await c.req("chat.open", { subject: { kind: "project", project: await projectID(c, other) } });
        assert.equal((await c.req("project.open", { project: other })).project.first_open, true);
        assert.ok((await list(c)).chats.some((chat) => chat.subject.project?.path === other), "the opened chat is listed");
        // A session there: worked in.
        const made = await liveSession(c, other, { title: "work" });
        assert.equal(made.state, "live", JSON.stringify(made));
        assert.equal((await c.req("project.open", { project: other })).project.first_open, false);
        c.close();
    },

    async "a project with a session of the user's has its chat listed, favorite or not"(ctx, d) {
        const c = viewClient(ctx);
        const other = join(ctx.dir, "Projects/other");
        mkdirSync(other);
        git(other, "init", "-q", "-b", "main");
        const chatOf = (l) => l.chats.find((chat) => chat.subject.kind === "project" && chat.subject.project?.path === other);
        assert.equal(chatOf(await list(c)), undefined, "not listed before it's worked in");
        // A session there, its chat never opened: the list carries the chat, with no pi.
        await liveSession(c, other, { title: "work" });
        const listed = await until(() => list(c), (l) => chatOf(l), "the project's chat isn't listed");
        assert.equal(chatOf(listed).favorite, false);
        assert.equal(chatOf(listed).session, undefined, "no pi until its first message");
        assert.equal((await c.req("project.open", { project: other })).project.first_open, false);
        c.close();
    },

    async "a project chat is opened, starts on its first prompt, and stays out of the session list and History"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const opened = await c.req("chat.open", { subject });
        assert.equal(opened.session, undefined, "no pi until the first prompt");
        assert.equal(opened.settings.kind, "rotating");
        assert.equal((await c.req("chat.open", { subject })).chat, opened.chat, "one chat per subject");
        await c.req("chat.send", { chat: opened.chat, message_id: "m1", text: "hello" });
        const live = await idle(c, subject);
        assert.equal(live.session.runtime, "sandbox", "a project chat runs sandboxed");
        assert.equal(live.session.workspace, ctx.source);
        const { sessions, groups } = await c.req("sessions.list");
        assert.equal(sessions.length, 0, "a chat's session isn't listed");
        assert.equal(groups.length, 0);
        assert.deepEqual((await c.req("projects.list")).recent, [], "a chat's session makes no recent project");
        // Clear Context, then the earlier file stays out of the project's History.
        assert.deepEqual(await c.req("chat.clear", { chat: opened.chat }), { cleared: true });
        await say(c, opened.chat, subject, "again", "m2");
        const files = chain(ctx, opened.chat);
        assert.equal(files.length, 2, JSON.stringify(files));
        assert.ok(files[0].ended_at && files[0].last_message_at, "the first file closed with its messages");
        const history = await c.req("project.sessions", { project: await projectID(c, ctx.source) });
        assert.deepEqual(history.sessions, [], "the chat's files aren't the project's History");
        // `piton attach` in the source never joins the chat's session.
        const attach = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.source, env: ctx.env, stdio: ["pipe", "pipe", "pipe"] });
        const code = await new Promise((r) => attach.on("exit", r));
        assert.equal(code, 3, "nothing to join in the source");
        c.close();
    },

    async "a chat's commands: looked up in the sandbox before its first message, the ones its pi then has"(ctx) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const skill = join(ctx.agent, "skills/probe");
        mkdirSync(skill, { recursive: true });
        writeFileSync(join(skill, "SKILL.md"), "---\nname: probe\ndescription: A probe.\n---\n\nbody\n");
        const { chat } = await c.req("chat.open", { subject });
        const before = (await c.req("commands.list", { chat })).commands;
        assert.ok(before.some((command) => command.name === "probe" && command.kind === "skill"), JSON.stringify(before));
        await say(c, chat, subject, "one", "a");
        assert.deepEqual((await c.req("commands.list", { chat })).commands, before);
        c.close();
    },

    async "a chat's models: chosen before its first message, kept across a rotation, a stop, and a choice in its session"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const { chat } = await c.req("chat.open", { subject });
        const entry = async () => (await list(c)).chats.find((x) => x.chat === chat);
        assert.deepEqual(
            (await entry()).models,
            { chosen: { kind: "default" }, default: { reviewers: [{ kind: "follow" }] } },
            "it follows the configured default",
        );
        const own = (choice) => ({ models: { kind: "own", choice } });
        // Before its first message: the list is where it runs, and a choice is the chat's.
        const before = await c.req("models.list", { chat });
        assert.ok(before.models.some((m) => m.id === "faux-2"), JSON.stringify(before.models));
        const faux2 = { model: { provider: "faux", id: "faux-2" }, thinking: "high", reviewers: [{ kind: "follow" }] };
        const chosen = await c.req("chat.choose", { chat, ...own(faux2) });
        assert.deepEqual(chosen.models.chosen, { kind: "own", choice: faux2 });
        assert.deepEqual((await entry()).models.chosen.choice.model, faux2.model);
        // Its first session launches with it; pi says so in its model list's default.
        await say(c, chat, subject, "one", "a");
        const running = async () => c.req("models.list", { chat });
        assert.deepEqual((await running()).default, { model: faux2.model, thinking: "high" });
        // Clear Context: pi's new conversation starts at its own default; the daemon sets the chat's again.
        await c.req("chat.clear", { chat });
        assert.equal(chain(ctx, chat).length, 2);
        assert.deepEqual((await running()).default, { model: faux2.model, thinking: "high" }, "kept across the rotation");
        // A choice in its session's prompt box is the chat's too.
        const { session } = await idle(c, subject);
        const faux1 = { model: { provider: "faux", id: "faux-1" }, reviewers: [{ kind: "follow" }] };
        await c.req("session.choose", { session: session.key, ...faux1 });
        assert.deepEqual((await entry()).models.chosen, { kind: "own", choice: faux1 });
        await say(c, chat, subject, "two", "b");
        await c.req("chat.clear", { chat });
        assert.equal((await running()).default.model.id, "faux-1", "the session's choice outlives its rotation");
        // Stopped, then chosen: the resumed pi takes the chat's choice before the next message.
        await c.req("chat.stop", { chat });
        await until(() => entry(), (e) => e.session?.state === "stopped", "the chat's session didn't stop");
        await c.req("chat.choose", { chat, ...own(faux2) });
        await say(c, chat, subject, "three", "c");
        assert.deepEqual((await running()).default, { model: faux2.model, thinking: "high" }, "taken on resume");
        c.close();
    },

    async "a chat that follows the default takes a changed one at its next conversation or resume; its own choice stays"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        // The daemon reads the project's defaults at each decision.
        const configure = (models, chats = "") =>
            writeFileSync(
                join(ctx.source, ".piton/config.local.toml"),
                `[sessions.defaults.models]\n${models}\n[chats.project]\n${chats}\n`,
            );
        configure('main = "faux/faux-1"');
        const { chat } = await c.req("chat.open", { subject });
        const models = async () => (await c.req("chat.open", { subject })).models;
        const before = await c.req("models.list", { chat });
        const startsAt = before.models.find((m) => m.id === "faux-2").default_thinking;
        assert.ok(startsAt && startsAt !== "high" && startsAt !== "low", `the model's own level differs: ${startsAt}`);
        await say(c, chat, subject, "one", "a");
        assert.equal(answeredBy(ctx, chat), "faux-1");
        const running = async () => {
            const { model, thinking } = (await c.req("models.list", { chat })).default;
            return [model.id, thinking];
        };
        const reviewers = async () => (await idle(c, subject)).session.reviewers;

        // The default changes: the conversation going on stays, and Clear Context's new one takes all of it.
        configure('main = "faux/faux-2:high"\nreviewer = "@main:low"');
        const changed = await models();
        assert.deepEqual(changed.chosen, { kind: "default" });
        assert.equal(changed.default.model, "faux/faux-2", "what the default is now");
        await say(c, chat, subject, "two", "b");
        assert.equal(answeredBy(ctx, chat), "faux-1", "not in the middle of a conversation");
        assert.deepEqual(await reviewers(), [{ kind: "follow" }]);
        await c.req("chat.clear", { chat });
        assert.deepEqual(await running(), ["faux-2", "high"]);
        assert.deepEqual(await reviewers(), [{ kind: "follow", thinking: "low" }]);
        // One that names no level: the model's own, not the one the last conversation had.
        await say(c, chat, subject, "three", "c");
        configure('main = "faux/faux-2"');
        await c.req("chat.clear", { chat });
        assert.deepEqual(await running(), ["faux-2", startsAt]);

        // The idle gap: the prompt that starts the new conversation already runs on it.
        await say(c, chat, subject, "four", "d");
        assert.equal(answeredBy(ctx, chat), "faux-2");
        configure('main = "faux/faux-1"', 'idle_gap = "1s"');
        const files = chain(ctx, chat).length;
        await sleep(1500);
        await say(c, chat, subject, "five", "e");
        assert.equal(chain(ctx, chat).length, files + 1, "rotated by the gap");
        assert.equal(answeredBy(ctx, chat), "faux-1", "the prompt waited for the model");

        // Its own choice: a changed default doesn't touch it.
        const mine = { model: { provider: "faux", id: "faux-2" }, thinking: "low", reviewers: [{ kind: "follow" }] };
        await c.req("chat.choose", { chat, models: { kind: "own", choice: mine } });
        configure('main = "faux/faux-1"');
        await c.req("chat.clear", { chat });
        assert.deepEqual(await running(), ["faux-2", "low"], "kept across the rotation");
        // Following again, live: the default at once.
        const followed = await c.req("chat.choose", { chat, models: { kind: "default" } });
        assert.deepEqual(followed.models.chosen, { kind: "default" });
        assert.equal((await running())[0], "faux-1");
        // And while stopped: at the resume.
        await c.req("chat.choose", { chat, models: { kind: "own", choice: mine } });
        await say(c, chat, subject, "six", "f");
        await c.req("chat.stop", { chat });
        await until(
            () => c.req("chat.open", { subject }),
            (view) => view.session?.state === "stopped",
            "the chat's session didn't stop",
        );
        await c.req("chat.choose", { chat, models: { kind: "default" } });
        configure('main = "faux/faux-2"\nreviewer = "@main:high"');
        await say(c, chat, subject, "seven", "g");
        assert.deepEqual(await running(), ["faux-2", startsAt]);
        assert.deepEqual(await reviewers(), [{ kind: "follow", thinking: "high" }]);

        // A configuration that names nothing: pi's own default, not what the last conversation ran on. The running
        // chat's list says what that is, beside what its pi runs on.
        configure("");
        const listed = await c.req("models.list", { chat });
        assert.equal(listed.default.model.id, "faux-2");
        assert.deepEqual(listed.chat_default, { model: before.default.model, thinking: before.default.thinking });
        await c.req("chat.clear", { chat });
        assert.equal((await running())[0], before.default.model.id);
        c.close();
    },

    async "a chat's refused first prompt retries on what the chat's models are then, the default complete"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        // A provider with no credentials: pi starts, and refuses the prompt.
        writeFileSync(
            join(ctx.agent, "models.json"),
            JSON.stringify({
                providers: {
                    unconfigured: {
                        baseUrl: "http://127.0.0.1:1",
                        api: "openai-completions",
                        apiKey: "$PITON_TEST_MISSING_KEY",
                        models: [{ id: "test" }],
                    },
                },
            }),
        );
        const { chat } = await c.req("chat.open", { subject });
        const starts = (await c.req("models.list", { chat })).default;
        const own = (id, provider = "faux") => ({ kind: "own", choice: { model: { provider, id }, reviewers: [{ kind: "follow" }] } });
        await c.req("chat.choose", { chat, models: own("test", "unconfigured") });
        await c.req("chat.send", { chat, message_id: "a", text: "one" });
        const failed = await until(
            () => c.req("chat.open", { subject }),
            (view) => view.session?.state === "failed",
            "the first prompt wasn't refused",
        );
        assert.equal(failed.session.step, "prompt", JSON.stringify(failed.session));
        const choice = async () => (await c.req("chat.open", { subject })).session.choice;
        // Its own choice reaches the retry.
        await c.req("chat.choose", { chat, models: own("faux-2") });
        assert.deepEqual((await choice()).model, { provider: "faux", id: "faux-2" });
        // So does the default, which names nothing here: pi's own, not the refused model.
        await c.req("chat.choose", { chat, models: { kind: "default" } });
        assert.deepEqual([(await choice()).model, (await choice()).thinking], [starts.model, starts.thinking]);
        await c.req("session.retry", { session: failed.session.key });
        await idle(c, subject);
        assert.equal(answeredBy(ctx, chat), starts.model.id);
        c.close();
    },

    async "a parent's chat whose worker wasn't created follows a default its project has to look up"(ctx, d) {
        const c = viewClient(ctx);
        // A default whose provider only pi can tell: `gateway`, or a longer name.
        writeFileSync(
            join(ctx.agent, "models.json"),
            JSON.stringify({
                providers: {
                    gateway: {
                        baseUrl: "http://127.0.0.1:1",
                        api: "openai-completions",
                        apiKey: "fixture",
                        models: [{ id: "team/model" }],
                    },
                },
            }),
        );
        const recorder = await liveSession(c, ctx.source, { prompt: "env", title: "recorder" });
        const pi = await sessionChannel(c, recorder.key);
        const item = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        await agentRequest(pi.relay, pi.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item };
        const { chat } = await c.req("chat.open", { subject });
        const own = { model: { provider: "faux", id: "faux-1" }, reviewers: [{ kind: "follow" }] };
        await c.req("chat.choose", { chat, models: { kind: "own", choice: own } });
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        writeFileSync(
            join(ctx.source, ".piton/config.local.toml"),
            '[sessions.defaults.models]\nmain = "gateway/team/model:off"\n',
        );
        // The new worker can't fetch its base: the first run fails before there's a worker.
        renameSync(join(ctx.dir, "origin.git"), join(ctx.dir, "gone.git"));
        await c.req("chat.send", { chat, message_id: "a", text: "one" });
        const failed = await until(
            () => c.req("chat.open", { subject }),
            (view) => view.session?.state === "failed",
            "the worker was created",
        );
        assert.equal(failed.session.step, "worker", JSON.stringify(failed.session));
        const followed = await c.req("chat.choose", { chat, models: { kind: "default" } });
        assert.deepEqual(followed.models.chosen, { kind: "default" });
        assert.equal(followed.session.choice.model, "gateway/team/model", "the retry launches with the default");
        assert.equal(followed.session.choice.thinking, "off");
        c.close();
    },

    async "an Epic its agent hasn't recorded is listed from its start, stays when its worker fails, and keeps its place"(ctx, d) {
        const c = viewClient(ctx);
        const recorder = await liveSession(c, ctx.source, { prompt: "env", title: "recorder" });
        const pi = await sessionChannel(c, recorder.key);
        const item = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        const record = async () => {
            const reply = await agentRequest(pi.relay, pi.token, {
                type: "workflow_entity_started",
                start: "new",
                directory: join(ctx.source, ".piton/.local/epics/10-e"),
                owner: { kind: "tracked", item },
                shape: { kind: "epic", branches: { base: "main", relation: "none" } },
                workflow: { kind: "epic" },
            });
            assert.equal(reply.type, "relations", JSON.stringify(reply));
        };
        // No tracker here can say #10 is an Epic, so its record does while its chat is opened, and then goes: what's left
        // is what a start from the tracker leaves, a chat with its kind and no record.
        await record();
        const { chat } = await c.req("chat.open", { subject: { kind: "parent", project: await projectID(c, ctx.source), item } });
        execFileSync("sqlite3", [
            "-cmd",
            ".timeout 5000",
            join(ctx.dir, "state/piton.db"),
            "DELETE FROM workflow_entities",
        ]);
        const groupsOf = (l) => l.groups.filter((g) => g.parent.id === item.id);
        const [opened, ...others] = groupsOf(await list(c));
        assert.deepEqual(others, []);
        assert.deepEqual(opened.parent, { id: item.id, reference: "#10", title: "Epic 10", kind: "epic" });
        assert.equal(opened.chat, chat);
        // The new worker can't fetch its base: the agent never runs, so it never records the Epic.
        renameSync(join(ctx.dir, "origin.git"), join(ctx.dir, "gone.git"));
        await c.req("chat.send", { chat, message_id: "a", text: "one" });
        const failed = await until(
            () => list(c),
            (l) => l.chats.find((entry) => entry.chat === chat)?.session?.state === "failed",
            "the worker was created",
        );
        assert.deepEqual(groupsOf(failed), [opened], "still listed, in its place");
        assert.equal(failed.chats.find((entry) => entry.chat === chat).parent, "epic");
        // Recorded: the same group, once.
        await record();
        assert.deepEqual(groupsOf(await list(c)), [opened]);
        c.close();
    },

    async "rotation by the idle gap, the token budget, and Clear Context; never twice without a message"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const { chat } = await c.req("chat.open", { subject });
        await say(c, chat, subject, "one", "a");
        assert.equal(chain(ctx, chat).length, 1);
        // Past the budget (a few faux tokens): the settled session rotates on its own. The daemon reads `[chats]` at
        // each decision, so the project's own file changes it between prompts.
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), "[chats.project]\ncontext_budget = 1\n");
        await say(c, chat, subject, "two", "b");
        await until(() => chain(ctx, chat), (links) => links.length === 2, "no rotation past the budget");
        // The new session has no message: a prompt after the gap doesn't rotate it again.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[chats.project]\nidle_gap = "1s"\n');
        await sleep(1500);
        await say(c, chat, subject, "three", "c");
        let links = chain(ctx, chat);
        assert.equal(links.length, 2, `rotated a session with no message: ${JSON.stringify(links)}`);
        // Now it has one: after the gap, the next prompt starts a new session first.
        await sleep(1500);
        await say(c, chat, subject, "four", "d");
        links = chain(ctx, chat);
        assert.equal(links.length, 3, JSON.stringify(links));
        // Clear Context rotates at once.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[chats.project]\nidle_gap = "1h"\n');
        await c.req("chat.clear", { chat });
        assert.equal(chain(ctx, chat).length, 4);
        // A cleared session has no message: clearing again changes nothing.
        await c.req("chat.clear", { chat });
        assert.equal(chain(ctx, chat).length, 4);
        // One conversation: the session's history pages on past its current file into the earlier ones, newest first,
        // with a rotation item (its reason) before each newer file's items, and ids rising through the whole chat.
        // The current file is the cleared one, with no message yet: nothing of its own.
        await say(c, chat, subject, "five", "e");
        const { session } = await idle(c, subject);
        await c.req("session.watch", { session: session.key });
        const snapshot = await c.wait((m) => m.type === "snapshot" && m.session === session.key);
        assert.equal(snapshot.has_more, true, "the snapshot says the earlier sessions are there");
        let before = snapshot.items[0]?.id ?? snapshot.first_id;
        let items = [...snapshot.items];
        for (let page = 0; page < 10; page++) {
            const older = await c.req("conversation.history", { session: session.key, before, limit: 50 });
            items = [...older.items, ...items];
            if (!older.has_more) break;
            before = older.items[0].id;
        }
        const ids = items.map((i) => i.id);
        assert.deepEqual(ids, [...ids].sort((a, b) => a - b), "ids rise through the whole chat");
        assert.equal(new Set(ids).size, ids.length, "each once");
        assert.deepEqual(
            items.filter((i) => i.type === "rotation").map((i) => i.reason),
            ["token_budget", "idle_gap", "clear"],
            "each rotation's divider, with its reason, oldest first",
        );
        const said = items.filter((i) => i.type === "user").map((i) => JSON.stringify(i.content));
        for (const word of ["one", "two", "three", "four", "five"]) {
            assert.ok(said.some((s) => s.includes(word)), `the chat's "${word}" is in its one conversation`);
        }
        await c.req("session.unwatch", { session: session.key });
        c.close();
    },

    async "a restart keeps the chain, and the extension learns the session before"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "app" };
        const { chat } = await c.req("chat.open", { subject });
        await say(c, chat, subject, "remember solarized", "a");
        assert.ok(existsSync(join(ctx.dir, "chat/.git")), "the Assistant runs beside the moved state folder");
        // Settings' model list belongs to no project: what this chat can use, with the global profiles.
        const profile = { scope: "project", key: "models.profiles", entry: "e2e", file: "shared" };
        const models = { model: { provider: "faux", id: "faux-2" }, thinking: "low" };
        await c.req("settings.entry", { ...profile, change: { kind: "set", value: models } });
        const listed = await c.req("models.list", { settings: "models" });
        assert.ok(listed.models.some((m) => m.id === "faux-2"), JSON.stringify(listed));
        assert.deepEqual(listed.profiles.e2e, { model: "faux/faux-2", thinking: "low", reviewers: [{ kind: "follow" }] });
        await c.req("settings.entry", { ...profile, change: { kind: "remove" } });
        await c.req("chat.clear", { chat });
        await say(c, chat, subject, "env", "b");
        const before = chain(ctx, chat);
        assert.equal(before.length, 2);
        c.close();
        await stopDaemon(d.current);
        d.current = await startDaemon(ctx);
        const again = viewClient(ctx);
        const reopened = await idle(again, subject);
        assert.equal(reopened.chat, chat);
        assert.deepEqual(chain(ctx, chat).map((l) => l.file), before.map((l) => l.file), "the restart resumed the same file");
        // The extension asks which session came before: the saved chain says, after the restart too.
        await say(again, chat, subject, "env", "c");
        const pi = await piChannel(again, chat, subject);
        const state = await agentRequest(pi.relay, pi.token, { type: "chat", op: { kind: "state" } });
        assert.equal(state.type, "state", JSON.stringify(state));
        assert.equal(state.previous.file, before[0].file);
        assert.deepEqual(state.subject, { kind: "app" });
        // The session's facts name its chat, which turns the chat extension on.
        const facts = await agentRequest(pi.relay, pi.token, { type: "facts" });
        assert.deepEqual(facts.owner, { kind: "chat", chat, subject: { kind: "app" } });
        // The Assistant has no gates to change: its session keeps the defaults.
        assert.deepEqual(facts.gates, { plan: false, submit: true, ship: true });
        const gates = { plan: true, submit: false, ship: false };
        await assert.rejects(again.req("chat.set_gates", { chat, gates }), /only an Epic's or a parent Task's chat has gates/);
        await assert.rejects(again.req("session.set_gates", { session: reopened.session.key, gates }), /follows its chat's gates/);
        assert.deepEqual((await agentRequest(pi.relay, pi.token, { type: "facts" })).gates, facts.gates, "unchanged");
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
        writeFileSync(join(ctx.dir, "config/config.toml"), 'tools.permissions.default_mode = "allow"\n[chats.assistant]\nidle_gap = "1s"\n');
        await sleep(1500);
        await say(again, chat, subject, "after the gap", "d");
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
        // The memory editor reads the exchange an agent's entry cites; the user's has none.
        const cited = await again.req("chat.memory_source", { chat, entry: memory.entries[0].id });
        assert.equal(cited.turn.turn, added.memory.entries[0].source.turn, JSON.stringify(cited));
        assert.match(cited.turn.user, /after the gap|env/);
        assert.deepEqual(await again.req("chat.memory_source", { chat, entry: memory.entries[1].id }), {});
        const missing = await again.reqRaw("chat.memory_source", { chat, entry: 99 });
        assert.equal(missing.ok, false);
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
                start: "new",
                directory: join(ctx.source, `.piton/.local/epics/${n}-e`),
                owner: { kind: "tracked", item: item(n) },
                shape: { kind: "epic", branches: { base: "main", relation: "none" } },
                workflow: { kind: "epic" },
            });
            assert.equal(started.type, "relations", JSON.stringify(started));
        }
        // Epic 20 plans Task 21 (it gets its own worker below).
        const planned = await agentRequest(pi.relay, pi.token, {
            type: "children_planned",
            parent: item(20).id,
            children: [{ id: "github:o/r#21", reference: "#21", title: "Task 21" }],
        });
        assert.equal(planned.type, "relations", JSON.stringify(planned));
        await c.req("session.stop", { session: key });
        // Not a recorded parent: refused.
        const unknown = await c.reqRaw("chat.open", { subject: { kind: "parent", project: await projectID(c, ctx.source), item: item(30) } });
        assert.equal(unknown.ok, false);
        assert.match(unknown.error, /isn't an Epic or a parent Task/);
        // A new worker, named from the item.
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: item(10) };
        const { chat, settings } = await c.req("chat.open", { subject });
        assert.equal(settings.kind, "parent");
        await c.req("chat.send", { chat, message_id: "a", text: "env" });
        const live = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live", "no parent session", 60000);
        assert.deepEqual(live.session.checkout, { kind: "worker", name: "10-epic-10" });
        assert.deepEqual((await c.req("sessions.list")).sessions.map((s) => s.key), [key], "only the recorder is listed");
        // Its session's gates are the chat's: the defaults until the user changes them in the chat, then kept, read live.
        const chatPi = await piChannel(c, chat, subject);
        const gatesNow = async () => (await agentRequest(chatPi.relay, chatPi.token, { type: "facts" })).gates;
        assert.deepEqual(await gatesNow(), { plan: false, submit: true, ship: true });
        // Two flipped at once over the defaults: both hold.
        await Promise.all([{ plan: true }, { submit: false }].map((change) => c.req("chat.set_gates", { chat, gates: change })));
        assert.deepEqual(await gatesNow(), { plan: true, submit: false, ship: true });
        const gates = { plan: true, submit: false, ship: false };
        assert.deepEqual((await c.req("chat.set_gates", { chat, gates })).gates, gates);
        assert.deepEqual(await gatesNow(), gates);
        assert.deepEqual((await c.req("chat.open", { subject })).gates, gates, "kept until changed");
        // One changed alone leaves the others as they are, not as an app's list showed them.
        const one = { ...gates, plan: false };
        assert.deepEqual((await c.req("chat.set_gates", { chat, gates: { plan: false } })).gates, one);
        assert.deepEqual(await gatesNow(), one);
        await assert.rejects(c.req("session.set_gates", { session: live.session.key, gates }), /follows its chat's gates/);
        // It shows a mockup, and the user comments on it: both go on with the chat below.
        const page = { kind: "page", html: "<p>first" };
        const shown = await agentRequest(chatPi.relay, chatPi.token, {
            type: "preview_show", title: "Settings page", variants: [{ name: "Cards", content: page }],
        });
        assert.equal(shown.type, "preview_shown", JSON.stringify(shown));
        const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1]).toString("base64");
        await c.req("comment.add", {
            preview: shown.preview, revision: 1, variant: 0, key: "k1", size: { name: "mobile", width: 390, height: 844 },
            target: { kind: "position", on: "page", x: 5, y: 6 }, text: "Bigger", picture: png,
        });
        const mockups = async (session) => (await c.req("previews.list", { session })).previews;
        const before = await mockups(live.session.key);
        assert.deepEqual(before.map((p) => [p.id, p.comments.map((m) => m.text)]), [[shown.preview, ["Bigger"]]]);
        // A parent's chat doesn't clear.
        const clear = await c.reqRaw("chat.clear", { chat });
        assert.equal(clear.ok, false);
        assert.match(clear.error, /doesn't clear/);
        // The other Epic's worker exists already: its chat runs there.
        const made = execFileSync(piton, pitonArgs(ctx.dir, ["worker", "create", "epic twenty", "--source", ctx.source, "--item-id", "github:o/r#20", "--json"]), { env: ctx.env }).toString();
        const worker = JSON.parse(made).worker.path;
        const other = { kind: "parent", project: await projectID(c, ctx.source), item: item(20) };
        const opened = await c.req("chat.open", { subject: other });
        await c.req("chat.send", { chat: opened.chat, message_id: "b", text: "hello" });
        const reused = await until(() => c.req("chat.open", { subject: other }), (o) => o.session?.state === "live", "no reused session", 60000);
        assert.equal(reused.session.workspace, worker);
        assert.equal(readdirSync(join(ctx.dir, "Projects/repo.workers")).length, 2, "no third worker");
        // Task 21 has its own worker: deleting the Epic's worker takes the child's with it.
        const childMade = execFileSync(piton, pitonArgs(ctx.dir, ["worker", "create", "task twenty-one", "--source", ctx.source, "--item-id", "github:o/r#21", "--json"]), { env: ctx.env }).toString();
        const childWorker = JSON.parse(childMade).worker.path;
        // `piton worker delete` refuses without --with-children, naming the child's worker.
        const refused = spawnSync(piton, pitonArgs(ctx.dir, ["worker", "delete", worker, "--json"]), { env: ctx.env });
        assert.equal(refused.status, 4, refused.stderr.toString());
        const refusal = JSON.parse(refused.stdout.toString()).refusal;
        assert.equal(refusal.kind, "has_children", JSON.stringify(refusal));
        assert.match(refusal.children[0], /#21 task-twenty-one \(not done\)/);
        assert.ok(existsSync(childWorker) && existsSync(worker), "nothing deleted");
        // Deleting the Epic's worker: its work is done, so its chat goes to the project's History, named in the
        // confirmation, out of the list; the confirmation lists the child's worker, deleted with it.
        const check = await c.req("worker.delete_check", { path: worker });
        assert.deepEqual([check.chat?.chat, check.chat?.name], [opened.chat, "Epic 20"], JSON.stringify(check));
        assert.equal(typeof check.chat.now, "string", "what its session is doing");
        assert.deepEqual(check.children.map((child) => [child.reference, child.worker.path, child.unfinished]), [["#21", childWorker, true]]);
        assert.deepEqual(check.seen.children.map((child) => child.path), [childWorker]);
        await c.req("worker.delete", { path: worker, seen: check.seen });
        await until(() => existsSync(worker), (there) => !there, "the Epic's worker is still there");
        assert.ok(!existsSync(childWorker), "the child's worker is deleted with its Epic's");
        assert.ok(!existsSync(worker));
        await until(() => list(c), (l) => !l.chats.some((chat) => chat.chat === opened.chat), "the chat is still listed");
        const history = await c.req("project.sessions", { project: await projectID(c, ctx.source) });
        const retired = history.sessions.find((e) => e.kind === "chat");
        assert.equal(retired?.chat, opened.chat, JSON.stringify(history));
        assert.equal(retired.name, "Epic 20");
        // Restored, it's listed again; its next message would make a new worker.
        await c.req("chat.restore", { chat: opened.chat });
        await until(() => list(c), (l) => l.chats.some((chat) => chat.chat === opened.chat), "the chat isn't listed again");
        // A listed chat isn't deleted; one in History is, with its files.
        assert.equal((await c.reqRaw("chat.delete", { chat: opened.chat })).ok, false, "a listed chat isn't deleted");
        const files = chain(ctx, opened.chat).map((l) => l.file);
        assert.ok(files.length > 0);
        const epic10 = live.session.workspace;
        const check10 = await c.req("worker.delete_check", { path: epic10 });
        assert.equal(check10.chat?.chat, chat);
        assert.ok(!check10.sessions.some((s) => s.key === live.session.key), "the chat's session is the chat's, not listed");
        await c.req("worker.delete", { path: epic10, seen: check10.seen, delete_sessions: true });
        await until(() => list(c), (l) => !l.chats.some((c2) => c2.chat === chat), "Epic 10's chat is still listed");
        assert.ok(chain(ctx, chat).every((l) => existsSync(l.file)), "Delete all worker sessions keeps the chat's conversation");
        // A message to it (an outbox's, from before the deletion) brings it back to the list, as Restore would, and it
        // runs in a new worker; running, it isn't deleted.
        await c.req("chat.send", { chat, message_id: "again", text: "hello" });
        await until(() => list(c), (l) => l.chats.some((c2) => c2.chat === chat), "the message didn't bring the chat back");
        await idle(c, subject);
        assert.equal((await c.reqRaw("chat.delete", { chat })).ok, false, "a listed, running chat isn't deleted");
        const again = (await c.req("chat.open", { subject })).session;
        // The new session has the chat's mockup, with its comment, and the old one doesn't any more.
        assert.notEqual(again.key, live.session.key);
        assert.deepEqual(await mockups(again.key), before);
        assert.deepEqual(await mockups(live.session.key), []);
        const kept = await c.req("preview.page", { preview: shown.preview, revision: 1, variant: 0 });
        assert.equal(Buffer.from(kept.data, "base64").toString(), "<p>first");
        const check10b = await c.req("worker.delete_check", { path: again.workspace });
        await c.req("worker.delete", { path: again.workspace, seen: check10b.seen });
        await until(() => list(c), (l) => !l.chats.some((c2) => c2.chat === chat), "Epic 10's chat is still listed");
        await c.req("chat.delete", { chat });
        assert.ok(!(await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.some((e) => e.kind === "chat" && e.chat === chat));
        assert.equal(chain(ctx, chat).length, 0, "its chain is gone");
        assert.deepEqual(readdirSync(join(ctx.dir, "state/previews")), [], "its mockup's pages are gone");
        c.close();
    },

    async "a draft goes to a parent's chat only as its item's first prompt, also after the project was moved"(ctx, d) {
        const c = viewClient(ctx);
        const png = Buffer.from("89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd49a730000001449444154789c63f8cfc0c000c20cffffffff0f001fee05fbb0b897c90000000049454e44ae426082", "hex").toString("base64");
        const team = join(ctx.dir, "Projects/team");
        const path = join(team, "app");
        const origin = join(ctx.dir, "team-origin.git");
        mkdirSync(team);
        execFileSync("git", ["clone", "-q", "--bare", ctx.source, origin]);
        execFileSync("git", ["clone", "-q", origin, path]);
        const other = join(ctx.dir, "Projects/other");
        mkdirSync(other);
        git(other, "init", "-q", "-b", "main");
        const [mine, theirs] = [await projectNow(c, path), await projectNow(c, other)];
        const item = { id: "github:o/r#60", reference: "#60", title: "Epic 60" };
        /// The project at `place` records the Epic, as its agent does.
        const record = async (place) => {
            const recorder = await liveSession(c, place, { prompt: "env", title: "recorder" });
            const pi = await sessionChannel(c, recorder.key);
            const recorded = await agentRequest(pi.relay, pi.token, {
                type: "workflow_entity_started",
                start: "resumed",
                directory: join(place, ".piton/.local/epics/60-e"),
                owner: { kind: "tracked", item },
                shape: { kind: "epic", branches: { base: "main", relation: "none" } },
                workflow: { kind: "epic" },
            });
            assert.equal(recorded.type, "relations", JSON.stringify(recorded));
            await c.req("session.stop", { session: recorder.key });
        };
        await record(path);
        const { chat } = await c.req("chat.open", { subject: { kind: "parent", project: mine.id, item } });
        const own = (await c.req("chat.open", { subject: { kind: "project", project: mine.id } })).chat;
        const draft = async (key, project) => {
            const target = { ...newSession(project, "source", "host", item), gates: { plan: false, submit: true, ship: true } };
            await c.req("draft.save", { draft: key, target, text: key, at: 1 });
            return (await c.req("draft.attach", { draft: key, image: "i1", target, mime_type: "image/png", data: png, at: 2 })).draft;
        };
        const kept = await draft("own", mine);
        const foreign = await draft("foreign", theirs);
        const assistant = (await list(c)).chats.find((one) => one.subject.kind === "app").chat;
        for (const [to, key] of [[chat, "foreign"], [assistant, "own"], [own, "own"], [chat, "own"]]) {
            const refused = await c.reqRaw("chat.send", { chat: to, message_id: `m-${to}-${key}`, text: key, draft: key });
            assert.equal(refused.ok, false, JSON.stringify(refused));
            assert.match(refused.error, /another prompt box's/);
        }
        const drafts = async () => Object.fromEntries((await newDrafts(c)).map((one) => [one.key, one.target]));
        assert.deepEqual(await drafts(), { own: kept.target, foreign: foreign.target });
        renameSync(team, join(ctx.dir, "Projects/moved"));
        symlinkSync(join(ctx.dir, "Projects/moved"), team);
        await record(join(ctx.dir, "Projects/moved/app"));
        const sent = await c.req("session.create", { draft: "own", expected: kept.target });
        assert.ok(sent.chat, `it goes to the Epic's chat: ${JSON.stringify(sent)}`);
        const running = async () => (await list(c)).chats.find((one) => one.chat === sent.chat)?.session;
        const session = await until(running, (one) => one?.state === "live", "no session in the chat", 60000);
        await c.req("session.watch", { session: session.key });
        const items = () => c.lines.filter((m) => m.session === session.key).flatMap((m) => (m.type === "snapshot" ? m.items : m.change?.item ? [m.change.item] : []));
        const first = await until(() => items().find((i) => i?.type === "user"), (u) => u !== undefined, "no first prompt");
        assert.ok(first.content.some((b) => b.type === "image"), JSON.stringify(first));
        assert.deepEqual(Object.keys(await drafts()), ["foreign"]);
        // Once it runs, another first prompt for the item joins it, with its image; no other draft does.
        const more = await draft("more", mine);
        for (const key of ["more", "foreign"]) {
            const refused = await c.reqRaw("chat.send", { chat: sent.chat, message_id: `r-${key}`, text: key, draft: key });
            assert.match(refused.error ?? "", /another prompt box's/, JSON.stringify(refused));
        }
        // What's unsent in the chat's own box isn't that prompt's.
        await c.req("draft.save", { draft: "reply", target: { kind: "session", session: session.key }, text: "not done yet", at: 1 });
        assert.equal((await c.req("session.create", { draft: "more", expected: more.target })).chat, sent.chat);
        assert.equal((await boxDraft(c, (await running()).key))?.key, "reply", "the chat's own draft stays");
        const pictured = () => items().filter((i) => i?.type === "user" && i.content.some((b) => b.type === "image")).map((i) => i.id);
        await until(() => new Set(pictured()).size, (n) => n >= 2, "its image didn't come", 60000);
        assert.deepEqual(Object.keys(await drafts()), ["foreign"]);
        c.close();
    },

    async "an Epic's item starts in its chat, and a Task that becomes a parent moves its session into its own"(ctx, d) {
        const c = viewClient(ctx);
        const item = (n, title) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title });
        // A session for Task #50: no tracker here and nothing recorded, so a session of its own.
        const task = await liveSession(c, ctx.source, { prompt: "env", title: "Task 50", item: item(50, "Task 50") });
        assert.equal(task.state, "live", JSON.stringify(task));
        const pi = await sessionChannel(c, task.key);
        // It records Epic #40, as an Epic's workflow tools do; starting #40 then goes to the Epic's chat.
        const epic = await agentRequest(pi.relay, pi.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/40-e"),
            owner: { kind: "tracked", item: item(40, "Epic 40") },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        assert.equal(epic.type, "relations", JSON.stringify(epic));
        // Started from a draft with an image (the tracker step's Edit Prompt): the image goes with the chat's first prompt.
        const target = { kind: "new_session", project: ctx.source, checkout: { kind: "source" }, runtime: "host", item: item(40, "Epic 40") };
        const png = Buffer.from("89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd49a730000001449444154789c63f8cfc0c000c20cffffffff0f001fee05fbb0b897c90000000049454e44ae426082", "hex").toString("base64");
        await c.req("draft.attach", { draft: "epic-40", image: "e1", target, mime_type: "image/png", data: png, at: 1 });
        const saved = await c.req("draft.save", { draft: "epic-40", target, text: "/epic #40 Epic 40", at: 2 });
        const started = await c.req("session.create", { draft: "epic-40", expected: saved.draft.target });
        assert.ok(started.chat, `the Epic's prompt went to its chat: ${JSON.stringify(started)}`);
        const subject40 = { kind: "parent", project: await projectID(c, ctx.source), item: item(40, "Epic 40") };
        const opened = await until(() => c.req("chat.open", { subject: subject40 }), (o) => o.session?.state === "live", "no Epic chat session", 60000);
        assert.equal(opened.chat, started.chat);
        assert.ok(!(await c.req("sessions.list")).sessions.some((s) => s.key === opened.session.key), "the chat's session isn't listed");
        assert.equal((await newDrafts(c)).length, 0, "the draft went with the prompt");
        await c.req("session.watch", { session: opened.session.key });
        const first = await until(
            () =>
                c.lines
                    .filter((m) => m.session === opened.session.key)
                    .flatMap((m) => (m.type === "snapshot" ? m.items : m.change?.item ? [m.change.item] : []))
                    .find((i) => i?.type === "user"),
            (u) => u !== undefined,
            "no first prompt in the Epic's chat",
        );
        assert.ok(first.content.some((b) => b.type === "image"), `the image went with it: ${JSON.stringify(first)}`);
        await c.req("session.unwatch", { session: opened.session.key });
        // Another Epic, started directly with its prompt (`piton start`): the prompt goes to its chat, never listed as a draft.
        const other = await agentRequest(pi.relay, pi.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/41-e"),
            owner: { kind: "tracked", item: item(41, "Epic 41") },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        assert.equal(other.type, "relations", JSON.stringify(other));
        await c.req("sessions.subscribe");
        const from = c.lines.length;
        const direct = await c.req("session.create", { target: { ...target, item: item(41, "Epic 41") }, text: "/epic #41 Epic 41" });
        assert.ok(direct.chat, JSON.stringify(direct));
        const subject41 = { kind: "parent", project: await projectID(c, ctx.source), item: item(41, "Epic 41") };
        await until(() => c.req("chat.open", { subject: subject41 }), (o) => o.session?.state === "live", "no session in Epic 41's chat", 60000);
        const lists = c.lines.slice(from).filter((m) => m.type === "sessions");
        assert.ok(lists.length > 0, "the lists were sent");
        const told = c.lines.slice(from).flatMap((m) => (m.type === "drafts" ? m.drafts : m.type === "draft" && m.draft ? [m.draft] : []));
        assert.ok(told.every((draft) => draft.target.kind === "session"), "the apps never had the Epic's prompt as a new session's draft");
        // Task #50's plan lists subtasks: it's recorded as a parent Task, and its session becomes its chat's. Sent here
        // while the session is idle, so its pi restarts at once and may close this channel before the reply (from pi's
        // own tool, mid-run, the restart waits for the run to end).
        const parent = await agentRequest(pi.relay, pi.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/tasks/50-t"),
            owner: { kind: "tracked", item: item(50, "Task 50") },
            shape: { kind: "parent_task", branches: { base: "main", relation: "none" } },
            workflow: { kind: "feature" },
        });
        assert.ok(parent === null || parent.type === "relations", JSON.stringify(parent));
        const subject50 = { kind: "parent", project: await projectID(c, ctx.source), item: item(50, "Task 50") };
        const moved = await until(() => c.req("chat.open", { subject: subject50 }), (o) => o.session?.key === task.key, "the Task's session didn't move");
        assert.equal(chain(ctx, moved.chat).length, 1, "its file is the chain's first link");
        assert.ok(!(await c.req("sessions.list")).sessions.some((s) => s.key === task.key), "it left the session list");
        // pi restarts on its file once idle, as the chat's: the new pi's facts name the chat.
        await until(
            () => readFileSync(join(ctx.dir, "piton.log"), "utf8"),
            (log) => log.includes(`session ${task.key}: restarting as its chat's`),
            "pi didn't restart as the chat's",
            60000,
        );
        await idle(c, subject50);
        await c.req("chat.send", { chat: moved.chat, message_id: "m", text: "env" });
        const now = await sessionChannel(c, task.key, 2);
        const facts = await agentRequest(now.relay, now.token, { type: "facts" });
        assert.deepEqual(facts.owner?.chat, moved.chat, JSON.stringify(facts));
        assert.equal(chain(ctx, moved.chat).length, 1, "the restart kept the same file");
        c.close();
    },

    async "a session in a worker that starts an Epic, or turns its Task into one, becomes the Epic's chat's"(ctx, d) {
        const c = viewClient(ctx);
        const item = (n) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title: `Item ${n}` });
        const project = await projectID(c, ctx.source);
        const subject = (n) => ({ kind: "parent", project, item: item(n) });
        const epic = { kind: "epic", branches: { base: "main", relation: "none" } };
        const task = { kind: "task", branch: { name: "t", start: "main", target: "main" } };
        // An idle session's pi may restart, closing this channel, before the reply: `null`.
        const record = async (pi, n, { start, from, revision, shape = epic }) => {
            const dir = (kind) => join(ctx.source, `.piton/.local/${kind === "epic" ? "epics" : "tasks"}/${n}-x`);
            const reply = await agentRequest(pi.relay, pi.token, {
                ...(start ? { type: "workflow_entity_started", start } : { type: "workflow_entity_changed" }),
                ...(from ? { from: dir(from) } : {}),
                ...(revision ? { revision } : {}),
                directory: dir(shape.kind),
                owner: { kind: "tracked", item: item(n) },
                shape,
                workflow: { kind: shape.kind },
            });
            assert.ok(reply === null || reply.type === "relations", JSON.stringify(reply));
            return reply?.workflow_entity.revision;
        };
        const inWorker = async (title, more) => {
            const entry = await liveSession(c, ctx.source, { prompt: "env", title, checkout: "new_worker", ...more });
            assert.equal(entry.state, "live", JSON.stringify(entry));
            return { ...entry, pi: await sessionChannel(c, entry.key) };
        };
        const listed = async (key) => (await list(c)).sessions.some((s) => s.key === key);
        const chatOf = async (n) => (await list(c)).chats.find((chat) => chat.subject.item?.id === item(n).id);
        const workers = () => readdirSync(join(ctx.dir, "Projects/repo.workers")).length;
        const restarted = (key) =>
            until(
                () => readFileSync(join(ctx.dir, "piton.log"), "utf8"),
                (log) => log.includes(`session ${key}: restarting as its chat's`),
                "pi didn't restart as the chat's",
                60000,
            );

        // An idea discussed in a worker, with gates of its own; and a newer session made for the item it becomes.
        const planning = await inWorker("An idea");
        const gates = { plan: true, submit: false, ship: true };
        await c.req("session.set_gates", { session: planning.key, gates });
        const newer = await inWorker("Newer", { item: item(10) });
        await record(planning.pi, 10, { start: "new" });
        const moved = await until(() => c.req("chat.open", { subject: subject(10) }), (o) => o.session?.key === planning.key, "the session didn't move");
        assert.equal(chain(ctx, moved.chat).length, 1, "its file is the chain's first link");
        assert.deepEqual(moved.gates, gates, "what waits for the user is unchanged");
        assert.equal(moved.models.chosen.kind, "own", JSON.stringify(moved.models));
        assert.deepEqual(moved.models.chosen.choice.model, { provider: "faux", id: "faux-1" });
        // One row: the chat, heading its group. The newer session stays a session.
        const shown = await list(c);
        assert.ok(!shown.sessions.some((s) => s.key === planning.key), "it left the session list");
        assert.deepEqual(shown.groups.find((g) => g.chat === moved.chat)?.children, [{ kind: "session", session: newer.key }]);
        // It goes on in its worker, on the same file, as the chat's.
        await restarted(planning.key);
        await idle(c, subject(10));
        const before = workers();
        await c.req("chat.send", { chat: moved.chat, message_id: "m", text: "env" });
        const now = await sessionChannel(c, planning.key, 2);
        const facts = await agentRequest(now.relay, now.token, { type: "facts" });
        assert.equal(facts.owner?.chat, moved.chat, JSON.stringify(facts));
        const after = await idle(c, subject(10));
        assert.deepEqual([after.session.key, after.session.workspace], [planning.key, planning.workspace]);
        assert.equal(workers(), before, "no other worker");
        assert.equal(chain(ctx, moved.chat).length, 1, "the same file");
        // The worker is the Epic's: deleting it retires the chat.
        const check = await c.req("worker.delete_check", { path: planning.workspace });
        assert.equal(check.chat?.chat, moved.chat, JSON.stringify(check));
        await c.req("worker.delete", { path: planning.workspace, seen: check.seen });
        await until(() => list(c), (l) => !l.chats.some((chat) => chat.chat === moved.chat), "the chat is still listed");

        // A Task's session that restores an Epic to start its own work stays the Task's.
        const child = await inWorker("Task 12", { item: item(12) });
        await record(child.pi, 30, { start: "restored" });
        assert.ok(await listed(child.key), "restoring an Epic doesn't move a Task's session");
        assert.equal((await chatOf(30)).session, undefined);
        // Turned into an Epic itself, its session moves.
        const revision = await record(child.pi, 12, { start: "new", shape: task });
        assert.ok(await listed(child.key), "a Task's session is its own");
        await record(child.pi, 12, { from: "task", revision });
        const converted = await until(() => c.req("chat.open", { subject: subject(12) }), (o) => o.session?.key === child.key, "the Task's session didn't move");
        assert.ok(!(await listed(child.key)));
        assert.equal((await c.req("worker.delete_check", { path: child.workspace })).chat?.chat, converted.chat);

        // A thread stays a thread: the Epic's chat has no session until its first message.
        const thread = await liveSession(c, ctx.source, { prompt: "env", title: "Thread" });
        const threadPi = await sessionChannel(c, thread.key);
        await record(threadPi, 40, { start: "new" });
        assert.ok(await listed(thread.key), "a thread isn't moved");
        const used = await chatOf(40);
        assert.equal(used.session, undefined);
        // An Epic whose chat was used keeps it: recorded as a Task and as an Epic again, it takes no session.
        await c.req("chat.send", { chat: used.chat, message_id: "u", text: "hello" });
        const own = await until(() => c.req("chat.open", { subject: subject(40) }), (o) => o.session?.state === "live", "no session in Epic 40's chat", 60000);
        const late = await inWorker("Late");
        const again = await record(late.pi, 40, { from: "epic", revision: 1, shape: task });
        await record(late.pi, 40, { from: "task", revision: again });
        assert.ok(await listed(late.key), "a used chat takes no session");
        assert.equal((await c.req("chat.open", { subject: subject(40) })).session.key, own.session.key);
        c.close();
    },

    async "a project chat starts sessions the user asked for: each answer, the limit, gates, and placement"(ctx, d) {
        const c = viewClient(ctx);
        const item = (n, title) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title });
        // A session in the source records the work, as the workflow tools do: Tasks #61 to #64 and Epic #70.
        const recorder = await liveSession(c, ctx.source, { prompt: "env", title: "recorder" });
        const rec = await sessionChannel(c, recorder.key);
        const record = (n, title, shape, dir) =>
            agentRequest(rec.relay, rec.token, {
                type: "workflow_entity_started",
                start: "new",
                directory: join(ctx.source, `.piton/.local/${dir}`),
                owner: { kind: "tracked", item: item(n, title) },
                shape,
                workflow: { kind: "feature" },
            });
        const task = (n) => ({ kind: "task", branch: { name: `${n}-t`, start: "main", target: "main" } });
        for (const n of [61, 62, 63, 64]) assert.equal((await record(n, `Task ${n}`, task(n), `tasks/${n}-t`)).type, "relations");
        const epic = { kind: "epic", branches: { base: "main", relation: "none" } };
        assert.equal((await record(70, "Epic 70", epic, "epics/70-e")).type, "relations");
        await c.req("session.stop", { session: recorder.key });
        // #64 has a worker already.
        const made = execFileSync(piton, pitonArgs(ctx.dir, ["worker", "create", "task 64", "--source", ctx.source, "--item-id", "github:o/r#64", "--json"]), { env: ctx.env }).toString();
        const worker64 = JSON.parse(made).worker.path;
        // A cap of 2 working sessions: the project's own pool.
        writeFileSync(join(ctx.source, ".git/info/exclude"), "/.piton/*.local.*\n");
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), "[sessions]\nmax_working = 2\n");

        // The project's chat, and its pi's channel.
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const { chat } = await c.req("chat.open", { subject });
        await c.req("chat.send", { chat, message_id: "m1", text: "env" });
        const pi = await piChannel(c, chat, subject);
        const { session: chatSession } = await idle(c, subject);
        await c.req("session.watch", { session: chatSession.key });
        const answered = new Set();
        const question = async () => {
            const shown = (q) => q?.id.startsWith("piton:start:") && !answered.has(q.id);
            const st = await c.wait((m) => m.type === "change" && m.change.op === "state" && shown(m.change.state.question), 30000);
            return st.change.state.question;
        };
        const answer = async (shown, kind, more) => {
            answered.add(shown.id);
            await c.req("session.answer", { session: chatSession.key, question: shown.id, answer: answering(shown, kind, more) });
        };
        const start = (request) => agentRequest(pi.relay, pi.token, { type: "session_start", ...request });
        const itemStart = (n, settings) => start({ work: { kind: "item", item: `#${n}` }, ...(settings ? { settings } : {}) });

        // Deny: nothing starts.
        const denied = itemStart(61);
        const asked = await question();
        assert.match(said(asked), /Task: #61 Task 61/);
        assert.match(said(asked), /In a new worker/);
        await answer(asked, "deny", { reason: "after #60" });
        assert.match((await denied).reason, /denied it.*after #60/);
        // #65 is split into subtasks while its question is open: it starts its chat, with the gates the user chose.
        const recordFromChat = (request, shape) =>
            agentRequest(pi.relay, pi.token, {
                ...request,
                directory: join(ctx.source, ".piton/.local/tasks/65-t"),
                owner: { kind: "tracked", item: item(65, "Task 65") },
                shape,
                workflow: { kind: "feature" },
            });
        const planned65 = await recordFromChat({ type: "workflow_entity_started", start: "new" }, task(65));
        assert.equal(planned65.type, "relations", JSON.stringify(planned65));
        const splitting = itemStart(65, { gates: { plan: true, ship: false } });
        const asked65 = await question();
        assert.match(said(asked65), /Task: #65 Task 65/);
        const split = await recordFromChat(
            { type: "workflow_entity_changed", revision: planned65.workflow_entity.revision },
            { kind: "parent_task", branches: { base: "main", relation: "none" } },
        );
        assert.equal(split.type, "relations", JSON.stringify(split));
        await answer(asked65, "once");
        const started65 = await splitting;
        assert.equal(started65.started?.kind, "chat", JSON.stringify(started65));
        const chat65 = await idle(c, { kind: "parent", project: await projectID(c, ctx.source), item: item(65, "Task 65") });
        assert.equal(chat65.chat, started65.started.chat);
        assert.deepEqual(chat65.gates, { plan: true, submit: true, ship: false }, "the chat took the chosen gates");
        // Once, with the gates the user chose: a new worker for the item, the first prompt the item's, started by the chat.
        const once = itemStart(61, { gates: { plan: true } });
        const second = await question();
        assert.match(said(second), /Gates: plan asks you, submit asks you, ship asks you/);
        await answer(second, "once");
        const started61 = await once;
        assert.equal(started61.type, "session_started", JSON.stringify(started61));
        const s61 = started61.started.session;
        assert.equal(s61.item.id, "github:o/r#61");
        assert.deepEqual(s61.started_by, { kind: "chat", chat });
        assert.deepEqual(s61.gates, { plan: true, submit: true, ship: true }, "the starter's choice");
        // For this chat: no more questions.
        const forChat = itemStart(62, { gates: { submit: false, ship: false } });
        await answer(await question(), "session");
        const started62 = await forChat;
        assert.equal(started62.type, "session_started", JSON.stringify(started62));
        assert.deepEqual(started62.started.session.gates, { plan: false, submit: false, ship: false }, "beyond the chat's own");
        // Two started sessions waiting idle don't count: the chat's grant starts #63 without asking.
        const settled = (keys) =>
            until(
                () => list(c),
                (l) => keys.every((key) => l.sessions.find((s) => s.key === key)?.status === "idle"),
                "the started sessions didn't settle",
                60000,
            );
        const s62 = started62.started.session;
        await settled([s61.key, s62.key]);
        const started63 = await itemStart(63);
        assert.equal(started63.type, "session_started", JSON.stringify(started63));
        await settled([started63.started.session.key]);
        // Two working sessions reach the cap: any agent start is refused, naming them.
        for (const key of [s61.key, s62.key]) await c.req("session.send", { session: key, message_id: "long", text: "slow 6000" });
        await until(
            () => list(c),
            (l) => [s61.key, s62.key].every((key) => l.sessions.find((s) => s.key === key)?.status === "working"),
            "the long runs didn't start",
        );
        const limited = await itemStart(64);
        assert.equal(limited.type, "start_refused", JSON.stringify(limited));
        assert.equal(limited.refusal.kind, "limit_reached");
        assert.equal(limited.refusal.max_working, 2);
        assert.equal(limited.refusal.pool.kind, "folder");
        assert.deepEqual(limited.refusal.working.map((w) => w.session).sort(), [s61.key, s62.key].sort());
        assert.deepEqual(limited.refusal.working.map((w) => w.item).sort(), ["#61", "#62"]);
        const limitedPrompt = await start({ work: { kind: "prompt", text: "env" } });
        assert.equal(limitedPrompt.refusal?.kind, "limit_reached", "prompts are checked too");
        // Once they stop, #64 starts in its existing worker.
        for (const key of [s61.key, s62.key]) await c.req("session.stop", { session: key });
        const started64 = await until(() => itemStart(64), (r) => r.type === "session_started", "#64 didn't start");
        assert.equal(started64.started.session.workspace, worker64, "the item's own worker");
        // An Epic's item starts the Epic's chat.
        const startedEpic = await itemStart(70);
        assert.equal(startedEpic.type, "session_started", JSON.stringify(startedEpic));
        assert.equal(startedEpic.started.kind, "chat");
        // Both count while they work: a prompt starts once they settle. Instructions go with items only.
        await settled([started64.started.session.key]);
        await idle(c, { kind: "parent", project: await projectID(c, ctx.source), item: item(70, "Epic 70") });
        const prompt = await start({ work: { kind: "prompt", text: "env", title: "Look around" } });
        assert.equal(prompt.type, "session_started", JSON.stringify(prompt));
        const instructed = await start({ work: { kind: "prompt", text: "x" }, instructions: "y" });
        assert.equal(instructed.refusal?.kind, "instructions_with_prompt", JSON.stringify(instructed));
        // Every start is listed, in the background: none was selected.
        const listed = (await list(c)).sessions.filter((s) => s.started_by?.kind === "chat").map((s) => s.item?.id ?? s.title);
        for (const id of ["github:o/r#61", "github:o/r#62", "github:o/r#63", "github:o/r#64", "Look around"]) assert.ok(listed.includes(id), id);
        // A setting decides first: deny refuses even with the chat's grant.
        writeFileSync(join(ctx.source, ".git/info/exclude"), "/.piton/*.local.*\n");
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.permissions]\nstart_session = "deny"\n');
        const off = await start({ work: { kind: "prompt", text: "env" } });
        assert.equal(off.type, "not_done");
        assert.match(off.reason, /start_session/);
        const offAhead = await agentRequest(pi.relay, pi.token, { type: "session_start_permission", reason: "drive it" });
        assert.equal(offAhead.type, "not_done");
        // Allowed by the setting, asking up front answers at once.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.permissions]\nstart_session = "allow"\n');
        const ahead = await agentRequest(pi.relay, pi.token, { type: "session_start_permission", reason: "drive it" });
        assert.equal(ahead.type, "start_allowed", JSON.stringify(ahead));
        c.close();
    },

    async "asking up front, and always in this project"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const { chat } = await c.req("chat.open", { subject });
        await c.req("chat.send", { chat, message_id: "m1", text: "env" });
        const pi = await piChannel(c, chat, subject);
        const { session } = await idle(c, subject);
        await c.req("session.watch", { session: session.key });
        const shown = async () =>
            (await c.wait((m) => m.type === "change" && m.change.op === "state" && m.change.state.question?.id.startsWith("piton:start:"), 30000)).change.state.question;
        const asking = agentRequest(pi.relay, pi.token, { type: "session_start_permission", reason: "Drive Epic #70 overnight" });
        const question = await shown();
        assert.equal(question.asker.reason, "Drive Epic #70 overnight");
        assert.ok(!question.answers.some((a) => a.answer === "once"), "nothing to start yet");
        await c.req("session.answer", { session: session.key, question: question.id, answer: answering(question, "always", { fields: { scope: { option: "project" } } }) });
        assert.equal((await asking).type, "start_allowed");
        const saved = readFileSync(join(ctx.source, ".piton/config.local.toml"), "utf8");
        assert.match(saved, /start_session = "allow"/);
        // A start now doesn't ask.
        const started = await agentRequest(pi.relay, pi.token, { type: "session_start", work: { kind: "prompt", text: "env" } });
        assert.equal(started.type, "session_started", JSON.stringify(started));
        c.close();
    },

    async "for this chat outlives its rotation; always everywhere saves the global file"(ctx, d) {
        const c = viewClient(ctx);
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const { chat } = await c.req("chat.open", { subject });
        await c.req("chat.send", { chat, message_id: "m1", text: "env" });
        let pi = await piChannel(c, chat, subject);
        let { session } = await idle(c, subject);
        await c.req("session.watch", { session: session.key });
        // Each session numbers its own questions: one is known by its session and id.
        const seen = new Set();
        const fresh = (m) => {
            const question = m.type === "change" && m.change.op === "state" ? m.change.state.question : undefined;
            return question?.id.startsWith("piton:start:") && !seen.has(`${m.session}/${question.id}`) ? question : undefined;
        };
        const shown = async () => {
            const line = await c.wait(fresh, 30000);
            const question = fresh(line);
            seen.add(`${line.session}/${question.id}`);
            return question;
        };
        const answer = (question, kind, more) => c.req("session.answer", { session: session.key, question: question.id, answer: answering(question, kind, more) });
        const asking = agentRequest(pi.relay, pi.token, { type: "session_start_permission", reason: "Drive it" });
        const forChat = await shown();
        assert.equal(forChat.answers.find((a) => a.answer === "session").label, "Allow for this chat");
        await answer(forChat, "session");
        assert.equal((await asking).type, "start_allowed");
        // Clear Context rotates the chat to a new pi session (a new token): the chat's grant still answers.
        assert.deepEqual(await c.req("chat.clear", { chat }), { cleared: true });
        await say(c, chat, subject, "env", "m2");
        assert.equal(chain(ctx, chat).length, 2, "rotated");
        // The new pi's own env call (the second the view shows across the chain): its token.
        await c.req("session.unwatch", { session: session.key });
        pi = await sessionChannel(c, session.key, 2);
        const after = await agentRequest(pi.relay, pi.token, { type: "session_start", work: { kind: "prompt", text: "env" } });
        assert.equal(after.type, "session_started", `the grant outlived the rotation: ${JSON.stringify(after)}`);

        // Another project's chat has no grant: always, everywhere, saves the global file.
        const other = join(ctx.dir, "Projects/other");
        mkdirSync(other, { recursive: true });
        git(other, "init", "-q", "-b", "main");
        git(other, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
        const otherSubject = { kind: "project", project: await projectID(c, other) };
        const otherChat = (await c.req("chat.open", { subject: otherSubject })).chat;
        await c.req("chat.send", { chat: otherChat, message_id: "o1", text: "env" });
        const otherPi = await piChannel(c, otherChat, otherSubject);
        ({ session } = await idle(c, otherSubject));
        await c.req("session.watch", { session: session.key });
        const everywhere = agentRequest(otherPi.relay, otherPi.token, { type: "session_start_permission", reason: "Drive it" });
        // Answered without a question would be a bug: say what came back instead of timing out.
        const asked = await Promise.race([shown(), everywhere.then((r) => ({ answeredWithout: r }))]);
        assert.ok(!asked.answeredWithout, `answered without asking: ${JSON.stringify(asked.answeredWithout)}`);
        await answer(asked, "always", { fields: { scope: { option: "global" } } });
        assert.equal((await everywhere).type, "start_allowed");
        assert.match(readFileSync(join(configHome(ctx.dir), "config.toml"), "utf8"), /start_session = "allow"/);
        assert.ok(!existsSync(join(other, ".piton/config.local.toml")), "not the project's file");
        c.close();
    },
};

let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    const ctx = setup();
    const d = { current: await startDaemon(ctx) };
    console.log(`run  ${name}`);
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
