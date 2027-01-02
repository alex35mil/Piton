// End-to-end tests of messages between agents (`cli/src/daemon/messages.rs`) against real pi with the faux model and the
// pi package's queue extension, pi in host mode: addressing a session's parent, waking a stopped recipient, batching
// what arrives during a run at its next turn's end, a stop during a tool, a question and its reply, the loop limit, the daemon's own notices, and
// a restart of the daemon in each delivery state.
//
// Usage (in cli/): cargo build && node tests/e2e/messages.mjs [test-name...], or `mise run cli:test:host`. An Epic's
// chat runs in a worker, made with Git in the sandbox a launch there gets, and sandboxes don't nest: in a sandbox
// (`piton sandbox inside`) it fails at once, naming the group.
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import net from "node:net";
import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";

import { asParts, liveSession, piton, pitonArgs, projectID, requireHost, testEnv, writeConfig } from "./config.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const queueExt = join(root, "../pi/extensions/queue/index.ts");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { stdio: "pipe" }).toString().trim();

requireHost(piton, "messages.mjs", "an Epic's chat makes its worker with Git in the real sandbox, and sandboxes don't nest");

/// A project under a root (with an origin, so an Epic's chat can make its worker), with the queue extension in every pi
/// and sessions on the host (sandboxes don't nest).
function setup() {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "piton-messages-")));
    const projects = join(dir, "Projects");
    const source = join(projects, "repo");
    const agent = join(dir, "agent");
    const origin = join(dir, "origin.git");
    mkdirSync(join(source, ".piton"), { recursive: true });
    mkdirSync(agent);
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
    git(source, "init", "-q", "-b", "main");
    git(source, "config", "user.email", "t@t");
    git(source, "config", "user.name", "t");
    writeFileSync(join(source, ".gitignore"), "/.piton/.local\n/.piton/config.local.toml\n");
    git(source, "add", ".");
    git(source, "commit", "-q", "-m", "init");
    git(source, "remote", "add", "origin", origin);
    git(source, "push", "-q", "-u", "origin", "main");
    git(source, "remote", "set-head", "origin", "main");
    writeFileSync(join(agent, "settings.json"), "{}");
    // The daemon's state folder is its socket's: apart from pi's agent directory, as a sandboxed launch requires (a
    // parent's chat makes its worker with the sandboxed Git a launch there gets).
    mkdirSync(join(dir, "state"));
    const socket = join(dir, "state/piton.sock");
    writeConfig(dir, {
        host: {
            projects: { folders: [projects] },
            development: { socket },
            logging: { file: join(dir, "piton.log") },
            pi: { args: ["-e", ext, "-e", queueExt, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: false }, fnox: { enabled: false }, tailscale: { enabled: false } },
        },
        // A parent's chat runs in the project's default runtime: the host here.
        project: { sessions: { defaults: { runtime: "host" } } },
    });
    const env = testEnv({ PI_CODING_AGENT_DIR: agent, PITON_FAUX_TPS: "400" });
    return { dir, source, socket, env };
}

async function startDaemon(ctx) {
    const d = spawn(piton, pitonArgs(ctx.dir, ["daemon"]), { env: ctx.env, stdio: ["ignore", "ignore", "pipe"] });
    let err = "";
    d.stderr.on("data", (c) => (err += c));
    for (let i = 0; i < 100 && !err.includes("listening"); i++) await sleep(50);
    assert.ok(err.includes("listening"), "daemon didn't start: " + err);
    d.exited = new Promise((r) => d.on("exit", (code) => r(code)));
    d.err = () => err;
    return d;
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
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: "messages", device: "mac" }) + "\n");
    c.wait = (pred, ms = 30000) => {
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

async function until(read, ok, what, ms = 30000) {
    const deadline = Date.now() + ms;
    let last;
    while (Date.now() < deadline) {
        last = await read();
        if (ok(last)) return last;
        await sleep(100);
    }
    throw new Error(`${what}: ${JSON.stringify(last).slice(0, 800)}`);
}

const item = (n, title) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title });

/// Every item `session`'s view shows, as watched: the newest of each id.
function items(c, session) {
    const byId = new Map();
    for (const m of c.lines.filter((m) => m.session === session)) {
        const list = m.type === "snapshot" ? m.items : m.type === "catch_up" ? m.items : m.change?.item ? [m.change.item] : [];
        for (const i of list) if (i && typeof i === "object" && "id" in i) byId.set(i.id, i);
    }
    return [...byId.values()].sort((a, b) => a.id - b.id);
}

/// A session's pi channel (its token and relay), from the faux `env` tool's latest output.
async function channelOf(c, key) {
    await c.req("session.watch", { session: key });
    const tool = await until(
        () => items(c, key).filter((i) => i.type === "tool" && i.status === "done").at(-1),
        (t) => t !== undefined,
        "no env tool",
        60000,
    );
    return JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
}

/// The `agent_message` items `session`'s view shows, each one's messages flattened.
const agentMessages = (c, session) => items(c, session).filter((i) => i.type === "agent_message");

/// Records Epic #10 with Task #11 planned under it, from session `rec`'s pi, as the workflow tools do; then starts Task
/// #11 in session `task`'s pi.
async function recordEpic(ctx, rec, task) {
    const epic = await agentRequest(rec.relay, rec.token, {
        type: "workflow_entity_started",
        start: "new",
        directory: join(ctx.source, ".piton/.local/epics/10-e"),
        owner: { kind: "tracked", item: item(10, "Epic 10") },
        shape: { kind: "epic", branches: { base: "main", relation: "none" } },
        workflow: { kind: "epic" },
    });
    assert.equal(epic.type, "relations", JSON.stringify(epic));
    const planned = await agentRequest(rec.relay, rec.token, {
        type: "children_planned",
        parent: item(10).id,
        children: [item(11, "Task 11")],
    });
    assert.equal(planned.type, "relations", JSON.stringify(planned));
    const started = await agentRequest(task.relay, task.token, {
        type: "workflow_entity_started",
        start: "new",
        directory: join(ctx.source, ".piton/.local/epics/10-e/tasks/11-t"),
        owner: { kind: "tracked", item: item(11, "Task 11") },
        shape: { kind: "task", branch: { name: "11-t", start: "main", target: "main" } },
        parent: item(10).id,
        workflow: { kind: "task" },
    });
    assert.equal(started.type, "relations", JSON.stringify(started));
}

/// Moves Task #11's work, as its workflow tools do: its Status follows.
const moveTask = (ctx, pi, stage) =>
    agentRequest(pi.relay, pi.token, {
        type: "workflow_entity_stage",
        directory: join(ctx.source, ".piton/.local/epics/10-e/tasks/11-t"),
        to: { stage },
    });

/// Epic #10's chat, live and idle, watched by `c`, and the channel of its Task #11's pi.
async function epicChat(ctx, c) {
    const task = await liveSession(c, ctx.source, { prompt: "env", title: "Task 11", item: item(11, "Task 11") });
    const pi = await channelOf(c, task.key);
    await recordEpic(ctx, pi, pi);
    const subject = { kind: "parent", project: await projectID(c, ctx.source), item: item(10, "Epic 10") };
    const chat = (await c.req("chat.open", { subject })).chat;
    await c.req("chat.send", { chat, message_id: "a", text: "env" });
    const running = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live" && o.session.status === "idle", "no chat session", 60000);
    const chatKey = running.session.key;
    await c.req("session.watch", { session: chatKey });
    return { pi, task: task.key, subject, chat, chatKey };
}

const db = (ctx, query) => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]).toString().trim();
/// Where the delivery of each of messages `ids` is.
const deliveries = (ctx, ids) =>
    db(ctx, `SELECT json_extract(delivery, '$.state') FROM messages WHERE id IN (${ids.join()}) ORDER BY id`).split("\n");

/// The list's entry of session `key`, a chat's too.
async function entryOf(c, key) {
    const { sessions, chats } = await c.req("sessions.list");
    return [...sessions, ...chats.map((chat) => chat.session)].find((session) => session?.key === key);
}
const idle = (c, key) => until(() => entryOf(c, key), (e) => e?.state === "live" && e.status === "idle", `session ${key} isn't idle`, 60000);

/// Stops the daemon, runs `between`, and starts it again. Its clients have to connect again.
async function restart(ctx, between = () => {}) {
    ctx.daemon.kill("SIGTERM");
    await ctx.daemon.exited;
    between();
    ctx.daemon = await startDaemon(ctx);
}

/// Has `chat`'s agent run a tool that takes 2 s, and waits until it runs.
async function runTool(c, chat, chatKey, id) {
    await c.req("chat.send", { chat, message_id: id, text: "tool" });
    await until(() => items(c, chatKey), (all) => all.some((i) => i.type === "tool" && i.status === "running"), "the tool didn't start");
}

const tests = {
    async "a restart in each delivery state loses no message and sends none twice"(ctx) {
        let c = viewClient(ctx);
        const { pi, chat, chatKey } = await epicChat(ctx, c);
        const thread = (await liveSession(c, ctx.source, { title: "Pricing" })).key;
        await c.req("session.watch", { session: thread });
        const agents = [
            { to: { kind: "parent" }, key: chatKey, say: (said) => c.req("chat.send", { chat, ...said }) },
            {
                to: { kind: "agent", agent: { kind: "session", session: thread } },
                key: thread,
                say: (said) => c.req("session.send", { session: thread, ...said }),
            },
        ];
        const send = async (to, text) => {
            const sent = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "send", to, text });
            assert.equal(sent.type, "message_sent", JSON.stringify(sent));
            return sent.id;
        };
        const got = (key) => agentMessages(c, key).flatMap((i) => i.messages.map((m) => m.id));
        for (const agent of agents) {
            agent.ids = [await send(agent.to, "first")];
            await until(() => deliveries(ctx, agent.ids), ([first]) => first === "delivered", "the first message didn't arrive");
            await idle(c, agent.key);
            await agent.say({ message_id: `busy-${agent.key}`, text: "bash sleep 60" });
            await until(() => items(c, agent.key), (all) => all.some((i) => i.type === "tool" && i.status === "running"), "the tool didn't start");
        }
        // Eleven more to each while it's busy: ten wait, and the last is past the loop limit, counted from the user's message.
        for (const agent of agents) for (let n = 2; n <= 12; n++) agent.ids.push(await send(agent.to, `m${n}`));
        c.close();
        await restart(ctx, () => {
            for (const { ids } of agents) {
                assert.deepEqual(deliveries(ctx, ids), ["delivered", ...Array(10).fill("waiting"), "held"]);
                // The daemon ended between handing them over and seeing them arrive: pi's file has the first, not the second.
                db(ctx, `UPDATE messages SET delivery = '{"state":"handed"}' WHERE id IN (${ids[0]}, ${ids[1]})`);
            }
        });
        c = viewClient(ctx);
        for (const { key, ids } of agents) {
            const now = [...Array(11).fill("delivered"), "held"];
            await until(() => deliveries(ctx, ids), (states) => states.join() === now.join(), "not what the restart should leave", 60000);
            await idle(c, key);
            await c.req("session.watch", { session: key });
            await until(() => got(key), (found) => found.length > 0, "the view shows none");
            assert.deepEqual(got(key), ids.slice(0, 11), "each once, in order, and the held one not yet");
        }
        // Held over the restart, until the user writes.
        for (const { key, ids, say } of agents) {
            await say({ message_id: `on-${key}`, text: "go on" });
            await until(() => got(key), (found) => found.length > 11, "the held message was lost", 60000);
            assert.deepEqual(got(key), ids);
            await idle(c, key);
        }
        // All delivered: another restart sends nothing.
        c.close();
        await restart(ctx);
        c = viewClient(ctx);
        for (const { key } of agents) await idle(c, key);
        await sleep(1500);
        for (const { key, ids } of agents) {
            await c.req("session.watch", { session: key });
            await until(() => got(key), (found) => found.length > 0, "the view shows none");
            assert.deepEqual(got(key), ids);
            assert.deepEqual(new Set(deliveries(ctx, ids)), new Set(["delivered"]));
        }
        c.close();
    },

    async "an answer to a deleted session or chat is refused, also when it was answered before"(ctx) {
        const c = viewClient(ctx);
        const { pi, task, chat, chatKey } = await epicChat(ctx, c);
        const thread = (await liveSession(c, ctx.source, { prompt: "env", title: "Pricing" })).key;
        const ask = async (from, to) => {
            const asked = await agentRequest(from.relay, from.token, { type: "message_send", kind: "send", to, text: "which?", expects_reply: true });
            assert.equal(asked.type, "message_sent", JSON.stringify(asked));
            return asked.id;
        };
        const answer = (question) => agentRequest(pi.relay, pi.token, { type: "message_send", kind: "reply", question, text: "that" });
        const askers = [
            { from: await channelOf(c, chatKey), to: { kind: "child", child: { kind: "item", item: "#11" } }, refusal: "failed" },
            { from: await channelOf(c, thread), to: { kind: "agent", agent: { kind: "session", session: task } }, refusal: "recipient_gone" },
        ];
        for (const asker of askers) {
            asker.open = await ask(asker.from, asker.to);
            asker.answered = await ask(asker.from, asker.to);
            const replied = await answer(asker.answered);
            assert.equal(replied.type, "message_sent", JSON.stringify(replied));
            assert.equal((await answer(asker.answered)).refusal?.kind, "already_answered");
            await until(() => deliveries(ctx, [replied.id]), ([state]) => state === "delivered", "the answer didn't arrive", 60000);
        }
        await idle(c, thread);
        await c.req("session.stop", { session: thread });
        await until(async () => (await c.reqRaw("session.delete", { session: thread })).ok, (ok) => ok, "the session wasn't deleted");
        // The chat goes to History with its worker, and is deleted there.
        const { workspace } = await idle(c, chatKey);
        const check = await c.req("worker.delete_check", { path: workspace });
        await c.req("worker.delete", { path: workspace, seen: check.seen });
        await until(async () => (await c.reqRaw("chat.delete", { chat })).ok, (ok) => ok, "the chat wasn't deleted");
        const refusals = async (which) => {
            const kinds = [];
            for (const asker of askers) kinds.push((await answer(asker[which])).refusal?.kind);
            return kinds;
        };
        assert.deepEqual(await refusals("open"), askers.map((asker) => asker.refusal));
        assert.deepEqual(await refusals("answered"), askers.map((asker) => asker.refusal));
        c.close();
    },

    async "a Task messages its Epic's chat: the chat is made, woken, and its agent sees who sent it"(ctx) {
        const c = viewClient(ctx);
        const task = await liveSession(c, ctx.source, { prompt: "env", title: "Task 11", item: item(11, "Task 11") });
        assert.equal(task.state, "live", JSON.stringify(task));
        const pi = await channelOf(c, task.key);
        // No parent yet: the session's item has none, and the user started it.
        const orphan = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "parent" },
            text: "done",
        });
        assert.equal(orphan.type, "message_refused", JSON.stringify(orphan));
        assert.equal(orphan.refusal.kind, "no_parent");
        // A Task of Epic #10 now: its parent is the Epic's chat, which nobody opened yet.
        await recordEpic(ctx, pi, pi);
        const sent = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "parent" },
            text: "PR #80 is up",
        });
        assert.equal(sent.type, "message_sent", JSON.stringify(sent));
        assert.equal(sent.recipient, "Epic 10");
        assert.equal(sent.held, false);
        // The Epic's chat has no session yet: the message waits, and its entry says so.
        const listed = await until(
            () => c.req("sessions.list"),
            (l) => l.chats.some((chat) => chat.subject.kind === "parent" && chat.subject.item.id === item(10).id),
            "the Epic's chat isn't listed",
        );
        const chat = listed.chats.find((chat) => chat.subject.kind === "parent").chat;
        // Its first run (the user's message) takes it after the user's prompt: the chat's agent sees it as a message.
        await c.req("chat.send", { chat, message_id: "first", text: "hello" });
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: item(10, "Epic 10") };
        const opened = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live", "no chat session", 60000);
        await c.req("session.watch", { session: opened.session.key });
        const delivered = await until(
            () => agentMessages(c, opened.session.key),
            (found) => found.length > 0,
            "the message didn't reach the chat",
        );
        const message = delivered[0].messages[0];
        assert.equal(message.id, sent.id);
        assert.equal(message.kind, "message");
        assert.equal(message.from.name, "#11 Task 11");
        assert.equal(message.from.session, task.key, "it links to the sending session");
        assert.equal(message.text, "PR #80 is up");
        // The agent replied to it as a turn of its own: the faux model echoes what it got.
        await until(
            () => items(c, opened.session.key).filter((i) => i.type === "assistant"),
            (replies) => replies.some((r) => JSON.stringify(r.content).includes("PR #80 is up")),
            "the chat's agent didn't answer the message",
        );
        // Nothing waits any more.
        await until(
            () => c.req("sessions.list"),
            (l) => !l.chats.find((ch) => ch.chat === chat)?.session?.messages_waiting,
            "messages still wait",
        );
        c.close();
    },

    async "a stopped recipient resumes to take its messages; a question's reply goes back to the asker"(ctx) {
        const c = viewClient(ctx);
        const task = await liveSession(c, ctx.source, { prompt: "env", title: "Task 11", item: item(11, "Task 11") });
        const pi = await channelOf(c, task.key);
        await recordEpic(ctx, pi, pi);
        // The Epic's chat runs, learns its own channel, and stops.
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: item(10, "Epic 10") };
        const chat = (await c.req("chat.open", { subject })).chat;
        await c.req("chat.send", { chat, message_id: "a", text: "env" });
        const running = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live" && o.session.status === "idle", "no chat session", 60000);
        const chatKey = running.session.key;
        const chatPi = await channelOf(c, chatKey);
        await c.req("chat.stop", { chat });
        await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "stopped", "the chat didn't stop");
        // The Task asks its parent: the stopped chat resumes and gets the question.
        const asked = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "parent" },
            text: "auth.rs or session.rs?",
            expects_reply: true,
        });
        assert.equal(asked.type, "message_sent", JSON.stringify(asked));
        await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live", "the chat didn't resume", 60000);
        await c.req("session.watch", { session: chatKey });
        const question = await until(
            () => agentMessages(c, chatKey).flatMap((i) => i.messages).find((m) => m.id === asked.id),
            (m) => m !== undefined,
            "the question didn't reach the resumed chat",
            60000,
        );
        assert.equal(question.kind, "question");
        // Only the question's recipient answers it, once; the reply goes to the Task's session.
        const wrong = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "reply", question: asked.id, text: "x" });
        assert.equal(wrong.refusal?.kind, "not_a_question", JSON.stringify(wrong));
        // The chat's pi restarted on resume: its channel is new.
        await c.req("chat.send", { chat, message_id: "b", text: "env" });
        const chatPi2 = await until(
            async () => {
                const tools = items(c, chatKey).filter((i) => i.type === "tool" && i.status === "done");
                if (tools.length < 2) return undefined;
                return JSON.parse((await c.req("session.tool_output", { session: chatKey, call_id: tools.at(-1).call_id })).content[0].text);
            },
            (v) => v !== undefined && v.token !== chatPi.token,
            "no new channel for the resumed chat",
            60000,
        );
        const reply = await agentRequest(chatPi2.relay, chatPi2.token, { type: "message_send", kind: "reply", question: asked.id, text: "auth.rs" });
        assert.equal(reply.type, "message_sent", JSON.stringify(reply));
        assert.equal(reply.recipient, "#11 Task 11");
        const again = await agentRequest(chatPi2.relay, chatPi2.token, { type: "message_send", kind: "reply", question: asked.id, text: "x" });
        assert.equal(again.refusal?.kind, "already_answered", JSON.stringify(again));
        const answered = await until(
            () => agentMessages(c, task.key).flatMap((i) => i.messages).find((m) => m.id === reply.id),
            (m) => m !== undefined,
            "the reply didn't reach the Task",
        );
        assert.deepEqual([answered.kind, answered.to, answered.from.name], ["reply", asked.id, "Epic 10"]);
        c.close();
    },

    async "messages that arrive during a tool go together once it finishes, before the user's follow-up"(ctx) {
        const c = viewClient(ctx);
        const { pi, subject, chat, chatKey } = await epicChat(ctx, c);
        // A tool runs in the chat; meanwhile two messages and the user's follow-up arrive.
        await runTool(c, chat, chatKey, "busy");
        const one = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "send", to: { kind: "parent" }, text: "one" });
        const two = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "send", to: { kind: "parent" }, text: "two" });
        assert.equal(one.type, "message_sent");
        assert.equal(two.type, "message_sent");
        await c.req("chat.send", { chat, message_id: "user", text: "the user's", mode: "follow_up" });
        const waiting = (await c.req("chat.open", { subject })).session;
        assert.equal(waiting.messages_waiting, 2, "the list counts what waits");
        const batches = await until(() => agentMessages(c, chatKey), (found) => found.length > 0, "nothing delivered", 60000);
        assert.equal(batches.length, 1, "one batch");
        assert.deepEqual(batches[0].messages.map((m) => m.text), ["one", "two"]);
        // Right after the tool, in the same run; the user's follow-up is for the run's end, so it goes after.
        await until(() => c.req("chat.open", { subject }), (o) => o.session?.status === "idle", "the run didn't end", 60000);
        const after = items(c, chatKey);
        const tool = after.findLast((i) => i.type === "tool");
        assert.deepEqual(
            after.filter((i) => i.id > tool.id).map((i) => i.type),
            ["agent_message", "assistant", "user", "assistant", "run"],
        );
        c.close();
    },

    async "a notice alone waits for the run's end, after the user's follow-up"(ctx) {
        const c = viewClient(ctx);
        const { pi, subject, chat, chatKey } = await epicChat(ctx, c);
        await runTool(c, chat, chatKey, "busy");
        await moveTask(ctx, pi, "shipped");
        await c.req("chat.send", { chat, message_id: "user", text: "the user's", mode: "follow_up" });
        const [notice] = await until(() => agentMessages(c, chatKey), (found) => found.length > 0, "nothing delivered", 60000);
        assert.deepEqual(notice.messages.map((m) => [m.kind, m.text]), [["notice", "Done."]]);
        await until(() => c.req("chat.open", { subject }), (o) => o.session?.status === "idle", "the run didn't end", 60000);
        const after = items(c, chatKey);
        const tool = after.findLast((i) => i.type === "tool");
        const types = after.filter((i) => i.id > tool.id && i.type !== "run").map((i) => i.type);
        assert.deepEqual(types, ["assistant", "user", "assistant", "agent_message", "assistant"]);
        c.close();
    },

    async "a message that waits when the user stops the agent during a tool isn't delivered until the user writes"(ctx) {
        const c = viewClient(ctx);
        const { pi, subject, chat, chatKey } = await epicChat(ctx, c);
        await runTool(c, chat, chatKey, "busy");
        const sent = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "send", to: { kind: "parent" }, text: "late" });
        assert.equal(sent.type, "message_sent", JSON.stringify(sent));
        await c.req("session.abort", { session: chatKey });
        await until(() => items(c, chatKey).at(-1), (i) => i?.type === "run" && i.outcome === "aborted", "the run wasn't stopped");
        await sleep(1000);
        assert.equal(agentMessages(c, chatKey).length, 0, "nothing after a stop");
        assert.equal((await c.req("chat.open", { subject })).session.messages_waiting, 1, "kept");
        await c.req("chat.send", { chat, message_id: "on", text: "go on" });
        const batches = await until(() => agentMessages(c, chatKey), (found) => found.length > 0, "the message was lost", 60000);
        assert.deepEqual(batches.flatMap((i) => i.messages.map((m) => m.text)), ["late"]);
        c.close();
    },

    async "the loop limit holds a pair's eleventh message until the user writes; the daemon's notices go anyway"(ctx) {
        const c = viewClient(ctx);
        const task = await liveSession(c, ctx.source, { prompt: "env", title: "Task 11", item: item(11, "Task 11") });
        const pi = await channelOf(c, task.key);
        await recordEpic(ctx, pi, pi);
        const results = [];
        for (let n = 1; n <= 11; n++) {
            results.push(await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "send", to: { kind: "parent" }, text: `m${n}` }));
        }
        assert.deepEqual(results.map((r) => r.held), [...Array(10).fill(false), true]);
        // A Status change from the Task's workflow tool: a notice, never held.
        const shipped = await moveTask(ctx, pi, "shipped");
        assert.equal(shipped.type, "relations", JSON.stringify(shipped));
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: item(10, "Epic 10") };
        const chat = (await c.req("chat.open", { subject })).chat;
        // The chat's first message is the user's: it releases the held one too.
        await c.req("chat.send", { chat, message_id: "a", text: "hello" });
        const opened = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live", "no chat session", 60000);
        await c.req("session.watch", { session: opened.session.key });
        const texts = await until(
            () => agentMessages(c, opened.session.key).flatMap((i) => i.messages.map((m) => m.text)),
            (found) => found.includes("m11") && found.includes("Done."),
            "the held message and the notice didn't arrive",
            60000,
        );
        assert.ok(texts.includes("m1"));
        const notice = agentMessages(c, opened.session.key).flatMap((i) => i.messages).find((m) => m.kind === "notice");
        assert.equal(notice.from.name, "#11 Task 11", "from the child");
        assert.equal(notice.from.session, task.key);
        assert.equal(notice.text, "Done.");
        assert.ok(notice.sent_at > 0);
        // The same Status again sends nothing.
        await moveTask(ctx, pi, "shipped");
        await sleep(1500);
        const notices = agentMessages(c, opened.session.key).flatMap((i) => i.messages).filter((m) => m.kind === "notice");
        assert.equal(notices.length, 1, "one notice per change");
        c.close();
    },

    async "a parent hears what it acts on, and In Review once it subscribed: each wakes it"(ctx) {
        const c = viewClient(ctx);
        const task = await liveSession(c, ctx.source, { prompt: "env", title: "Task 11", item: item(11, "Task 11") });
        const pi = await channelOf(c, task.key);
        await recordEpic(ctx, pi, pi);
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: item(10, "Epic 10") };
        const chat = (await c.req("chat.open", { subject })).chat;
        await c.req("chat.send", { chat, message_id: "a", text: "env" });
        const opened = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live" && o.session.status === "idle", "no chat session", 60000);
        const key = opened.session.key;
        await c.req("session.watch", { session: key });
        // In Progress and In Review aren't news to a chat that didn't subscribe: nothing is kept for them.
        const pull = await agentRequest(pi.relay, pi.token, {
            type: "pull_request_recorded",
            directory: join(ctx.source, ".piton/.local/epics/10-e/tasks/11-t"),
            repository: "o/r",
            number: 3,
            url: "https://github.com/o/r/pull/3",
            head: "11-t",
            target: "main",
        });
        assert.equal(pull.type, "relations", JSON.stringify(pull));
        await moveTask(ctx, pi, "ready");
        await sleep(1500);
        assert.equal((await c.req("chat.open", { subject })).session.messages_waiting ?? 0, 0, "nothing kept");
        assert.equal(agentMessages(c, key).length, 0);
        // The chat subscribes to In Review: the next one wakes it, from the child.
        const chatPi = await channelOf(c, key);
        const subscribed = await agentRequest(chatPi.relay, chatPi.token, { type: "message_send", kind: "subscribe", events: ["in_review"] });
        assert.deepEqual(subscribed, { type: "subscriptions", events: ["in_review"] });
        await moveTask(ctx, pi, "implementing");
        await moveTask(ctx, pi, "ready");
        const delivered = await until(() => agentMessages(c, key), (found) => found.length > 0, "In Review didn't wake the chat", 60000);
        assert.deepEqual(delivered.flatMap((i) => i.messages.map((m) => m.text)), ["In Review."]);
        // Unsubscribed, In Review is quiet again; Done is always sent, and wakes it.
        const unsubscribed = await agentRequest(chatPi.relay, chatPi.token, { type: "message_send", kind: "unsubscribe", events: ["in_review"] });
        assert.deepEqual(unsubscribed, { type: "subscriptions", events: [] });
        await until(() => c.req("chat.open", { subject }), (o) => o.session?.status === "idle", "the chat didn't settle", 60000);
        await moveTask(ctx, pi, "shipped");
        const done = await until(
            () => agentMessages(c, key).flatMap((i) => i.messages.map((m) => m.text)),
            (texts) => texts.includes("Done."),
            "Done didn't wake the chat",
            60000,
        );
        assert.deepEqual(done, ["In Review.", "Done."]);
        // A standalone session's agent can't subscribe.
        const refused = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "subscribe", events: ["in_review"] });
        assert.equal(refused.refusal?.kind, "not_a_parent");
        c.close();
    },

    async "a message to a chat past its idle gap starts a new session first, as the user's would"(ctx) {
        const c = viewClient(ctx);
        // The project's chat starts a session for work the user asked for. It's no manager: the session has no parent,
        // and writes to the chat as to any agent of its project.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.permissions]\nstart_session = "allow"\n');
        const subject = { kind: "project", project: await projectID(c, ctx.source) };
        const chat = (await c.req("chat.open", { subject })).chat;
        await c.req("chat.send", { chat, message_id: "a", text: "env" });
        const running = await until(() => c.req("chat.open", { subject }), (o) => o.session?.state === "live" && o.session.status === "idle", "no chat session", 60000);
        const chatPi = await channelOf(c, running.session.key);
        const started = await agentRequest(chatPi.relay, chatPi.token, {
            type: "session_start",
            work: { kind: "prompt", text: "env", title: "child" },
        });
        assert.equal(started.type, "session_started", JSON.stringify(started));
        const childKey = started.started.session.key;
        await until(
            async () => (await c.req("sessions.list")).sessions.find((s) => s.key === childKey),
            (s) => s?.state === "live",
            "the started session didn't go live",
            60000,
        );
        const child = await channelOf(c, childKey);
        // A project's chat hears nothing of its children's events, and can't subscribe to them: only their messages.
        const refused = await agentRequest(chatPi.relay, chatPi.token, { type: "message_send", kind: "subscribe", events: ["in_review"] });
        assert.equal(refused.refusal?.kind, "not_a_parent");
        const links = () => {
            const out = execFileSync("sqlite3", [join(ctx.dir, "state/piton.db"), `SELECT COUNT(*) FROM conversations WHERE chat = ${chat}`]);
            return Number(out.toString().trim());
        };
        const before = links();
        // The gap passes; the child's message wakes the chat, which first starts a new session.
        writeFileSync(
            join(ctx.source, ".piton/config.local.toml"),
            '[sessions.permissions]\nstart_session = "allow"\n[chats.project]\nidle_gap = "1s"\n',
        );
        await sleep(1500);
        const orphan = await agentRequest(child.relay, child.token, { type: "message_send", kind: "send", to: { kind: "parent" }, text: "done" });
        assert.equal(orphan.refusal?.kind, "no_parent", JSON.stringify(orphan));
        const sent = await agentRequest(child.relay, child.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "agent", agent: { kind: "project" } },
            text: "done",
        });
        assert.equal(sent.type, "message_sent", JSON.stringify(sent));
        await until(() => links(), (n) => n === before + 1, "the chat didn't rotate before taking the message");
        await c.req("session.watch", { session: running.session.key });
        await until(
            () => agentMessages(c, running.session.key).flatMap((i) => i.messages).find((m) => m.id === sent.id),
            (m) => m !== undefined,
            "the message didn't reach the new session",
            60000,
        );
        assert.equal(
            agentMessages(c, running.session.key).flatMap((i) => i.messages).filter((m) => m.kind === "notice").length,
            0,
            "no notices in a project's chat",
        );
        c.close();
    },

    async "a thread lists its project's agents and writes to them; another project's are refused"(ctx) {
        const c = viewClient(ctx);
        // A session at the source is a thread; one in a worker, a session.
        const thread = await liveSession(c, ctx.source, { prompt: "env", title: "Pricing" });
        assert.equal(thread.kind, "thread", JSON.stringify(thread));
        const other = await liveSession(c, ctx.source, { prompt: "env", title: "Auth" });
        const pi = await channelOf(c, thread.key);
        const listed = await agentRequest(pi.relay, pi.token, { type: "message_send", kind: "list_agents" });
        assert.equal(listed.type, "agents", JSON.stringify(listed));
        const kinds = listed.agents.map((a) => [a.kind, a.name]);
        assert.deepEqual(kinds[0], ["project_chat", "repo's agent"], "the project's chat first");
        assert.ok(kinds.some(([kind, name]) => kind === "thread" && name === "Auth"), JSON.stringify(kinds));
        assert.ok(!listed.agents.some((a) => a.address.kind === "session" && a.address.session === thread.key), "not itself");
        // To the other thread, by the address the list gave.
        const auth = listed.agents.find((a) => a.name === "Auth");
        const sent = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "agent", agent: auth.address },
            text: "see the pricing thread",
        });
        assert.equal(sent.type, "message_sent", JSON.stringify(sent));
        assert.equal(sent.recipient, "Auth");
        await c.req("session.watch", { session: other.key });
        await until(
            () => agentMessages(c, other.key).flatMap((i) => i.messages).find((m) => m.id === sent.id),
            (m) => m?.from.name === "Pricing",
            "the message didn't reach the other thread",
            60000,
        );
        // Not to itself, and not to a chat of another project.
        const self = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "agent", agent: { kind: "session", session: thread.key } },
            text: "x",
        });
        assert.equal(self.refusal?.kind, "to_self", JSON.stringify(self));
        const elsewhere = (await c.req("chat.open", { subject: { kind: "app" } })).chat;
        const foreign = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "agent", agent: { kind: "chat", chat: elsewhere } },
            text: "x",
        });
        assert.equal(foreign.refusal?.kind, "other_project", JSON.stringify(foreign));
        // A thread has no children, and no parent.
        const child = await agentRequest(pi.relay, pi.token, {
            type: "message_send",
            kind: "send",
            to: { kind: "child", child: { kind: "session", session: other.key } },
            text: "x",
        });
        assert.equal(child.refusal?.kind, "not_a_parent", JSON.stringify(child));
        c.close();
    },
};

const only = process.argv.slice(2);
let failed = 0;
for (const [name, run] of Object.entries(tests)) {
    if (only.length && !only.some((o) => name.includes(o))) continue;
    const ctx = setup();
    ctx.daemon = await startDaemon(ctx);
    const t = Date.now();
    console.log(`run  ${name}`);
    try {
        await run(ctx);
        console.log(`ok   ${name} (${Date.now() - t} ms)`);
    } catch (e) {
        failed++;
        console.log(`FAIL ${name}\n     ${e.stack?.split("\n").slice(0, 25).join("\n     ")}\n     daemon: ${ctx.daemon.err().slice(-2500)}`);
    } finally {
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
    }
}
process.exit(failed ? 1 : 0);
