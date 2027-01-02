// End-to-end tests of notifications: the debug daemon with real pi (the faux model), the relay as it runs on a Mac
// (`relay/src/`), and a stand-in for Apple over HTTP/2. Usage (in cli/): cargo build && node tests/e2e/notifications.mjs, or `mise run cli:test`.
import { execFileSync } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import { chmodSync, mkdirSync, readFileSync, realpathSync, renameSync, writeFileSync } from "node:fs";
import http2 from "node:http2";
import net from "node:net";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";

import { http2Post, serve } from "../../../relay/src/node.ts";
import { Relay } from "../../../relay/src/relay.ts";
import { runCases, startDaemon, withDaemon } from "./cases.mjs";
import { asParts, configHome, liveSession, newSession, projectID, testEnv, writeConfig } from "./config.mjs";
import { picking } from "./questions.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const queueExt = join(root, "../pi/extensions/queue/index.ts");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/// Longer than a settled run waits before it's told, and a push takes.
const QUIET = 2500;

/// Apple's service, which keeps each push and answers with `answers[token]` or 200, and the relay in front of it, with a
/// key for the app installed from a Mac only.
async function pushService() {
    const service = { pushes: [], answers: {} };
    const server = http2.createServer();
    server.on("stream", (stream, headers) => {
        let body = "";
        stream.on("data", (chunk) => (body += chunk));
        stream.on("end", () => {
            const token = headers[":path"].split("/").at(-1);
            service.pushes.push({ token, headers, body: JSON.parse(body), at: Date.now() });
            const { status, reason } = service.answers[token] ?? { status: 200 };
            stream.respond({ ":status": status });
            stream.end(reason ? JSON.stringify({ reason }) : "");
        });
    });
    await new Promise((r) => server.listen(0, "127.0.0.1", r));
    const post = http2Post();
    const pem = generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey.export({ type: "pkcs8", format: "pem" });
    const relay = await serve(
        new Relay({
            app: { team_id: "TEAM", key_id: "KEY", topics: ["com.example.app"], environment: "development" },
            key: pem,
            post,
            apple: `http://127.0.0.1:${server.address().port}`,
        }),
        0,
    );
    service.relay = `http://127.0.0.1:${relay.address().port}`;
    service.close = () => {
        post.close();
        server.close();
        relay.close();
        relay.closeAllConnections();
    };
    /// The first push from the `from`th on that `pred` holds for.
    service.wait = async (pred, from = 0) => {
        for (let i = 0; i < 300; i++) {
            const hit = service.pushes.slice(from).find(pred);
            if (hit) return hit;
            await sleep(50);
        }
        throw new Error(`no such push; got ${JSON.stringify(service.pushes.slice(from).map((p) => p.body))}`);
    };
    return service;
}

/// `options.push` replaces the host file's `[notifications.push]`: on, with the relay. `options.hold` is how long a
/// notification is held while the user seems to be there, `options.approvals` how long an approval waits for its answer.
/// `options.slowPi` is an extension's source every pi loads first: one that takes a while keeps a session at its launch.
function setup(dir, service, options = {}) {
    const projects = join(dir, "Projects");
    const ws = join(projects, "ws");
    const agent = join(dir, "agent");
    mkdirSync(join(dir, "state"), { recursive: true });
    mkdirSync(agent);
    // With an origin, so an Epic's chat can have its worker.
    const git = (...args) => execFileSync("git", args, { stdio: "pipe" });
    const origin = join(dir, "origin.git");
    git("init", "-q", "--bare", "-b", "main", origin);
    git("init", "-q", "-b", "main", ws);
    git("-C", ws, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
    git("-C", ws, "remote", "add", "origin", origin);
    git("-C", ws, "push", "-q", "-u", "origin", "main");
    git("-C", ws, "remote", "set-head", "origin", "main");
    writeFileSync(join(agent, "settings.json"), JSON.stringify({ extensions: [ext] }));
    const socket = join(dir, "state/piton.sock");
    const slow = join(dir, "slow-extension.ts");
    if (options.slowPi) writeFileSync(slow, options.slowPi);
    writeConfig(dir, {
        host: {
            projects: { folders: [projects] },
            // Long enough that nothing held is told in the other tests.
            development: { socket, notification_hold: options.hold ?? "60s" },
            logging: { file: join(dir, "piton.log") },
            notifications: { push: options.push ?? { enabled: true, relay: service.relay } },
            ...(options.approvals ? { approvals: { timeout: options.approvals } } : {}),
            pi: { args: [...(options.slowPi ? ["-e", slow] : []), "-e", ext, "-e", queueExt, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: false }, fnox: { enabled: false }, tailscale: { enabled: false } },
        },
        // What an agent starts runs like the rest here: on the host, without asking.
        project: { sessions: { defaults: { runtime: "host" }, permissions: { start_session: "allow" } } },
    });
    return { dir, ws, origin, socket, env: testEnv({ PI_CODING_AGENT_DIR: agent, PITON_FAUX_TPS: "40" }) };
}

/// How long a request may go without its reply, and a test may take: a hang fails there, naming itself.
const REPLY_LIMIT = 10_000;
const TEST_LIMIT = 60_000;

function viewClient(ctx, name, device) {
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
            if (msg.type === "notification") (msg.notification.kind === "show" ? c.shown : c.handled).push(msg.notification);
            const state = msg.type === "snapshot" ? msg.state : msg.change?.op === "state" ? msg.change.state : undefined;
            if (state) c.questions.set(msg.session, state.question);
        }
    });
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: name, device }) + "\n");
    const c = {
        /// The question that shows in each session it watches.
        questions: new Map(),
        /// What the daemon left to the app to show itself.
        shown: [],
        /// What it left the app to take back.
        handled: [],
        reqRaw: (type, args = {}) =>
            new Promise((res, rej) => {
                const id = `${name}-${++n}`;
                const late = setTimeout(() => rej(new Error(`${name}: no reply to ${type} in ${REPLY_LIMIT / 1000} s`)), REPLY_LIMIT);
                replies.set(id, (reply) => {
                    clearTimeout(late);
                    res(reply);
                });
                sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
            }),
        req: async (type, args) => {
            const reply = await c.reqRaw(type, args);
            if (!reply.ok) throw new Error(`${type}: ${reply.error}`);
            return reply.data;
        },
        close: () => sock.end(),
    };
    return c;
}

const address = (token) => ({ token, topic: "com.example.app", environment: "development" });
const register = (c, device, token) => c.req("devices.register", { device, address: address(token) });
let messages = 0;
const send = (c, session, text) => c.req("session.send", { session, message_id: `m${++messages}`, text });
const shows = (session) => (p) => p.body.piton.kind === "show" && p.body.piton.session === session;
const handled = (session) => (p) => p.body.piton.kind === "handled" && p.body.piton.session === session;

/// A live session whose first run was told, and the phone that heard it.
async function told(ctx, service, title) {
    const phone = viewClient(ctx, "phone", "iphone");
    await register(phone, "phone", "aa01");
    const { key, error } = await liveSession(phone, ctx.ws, { title });
    assert.ok(key, error);
    const push = await service.wait(shows(key));
    return { phone, key, push };
}

/// One request on the daemon's agent socket, through the faux extension's relay (it comes from pi's process).
function agentRequest(relay, token, request) {
    return new Promise((resolve, reject) => {
        const sock = net.connect(relay);
        let buf = "";
        sock.on("data", (chunk) => (buf += chunk));
        // A session that stops closes it with no answer.
        sock.on("end", () => (buf ? resolve(JSON.parse(buf)) : reject(new Error("closed with no answer"))));
        sock.on("error", reject);
        sock.write(JSON.stringify({ token, request }) + "\n");
    });
}

/// Requests as session `key`'s pi, whose last prompt was `env`.
async function asPi(c, key) {
    const { items } = await c.req("conversation.history", { session: key, before: Number.MAX_SAFE_INTEGER, limit: 50 });
    const call = items.findLast((i) => i.type === "tool");
    const output = await c.req("session.tool_output", { session: key, call_id: call.call_id });
    const { token, relay } = JSON.parse(output.content[0].text);
    return (request) => agentRequest(relay, token, request);
}

/// A live session a phone was told of, whose pi asks for approvals: `approve` asks one and gives its outcome.
async function approving(ctx, service) {
    const phone = viewClient(ctx, "phone", "iphone");
    await register(phone, "phone", "aa01");
    const { key, error } = await liveSession(phone, ctx.ws, { title: "Approves", prompt: "env" });
    assert.ok(key, error);
    await service.wait(shows(key));
    const pi = await asPi(phone, key);
    return {
        phone,
        key,
        approve: (title, command) =>
            pi({ type: "approve", title, asker: { kind: "agent", reason: "hooks" }, subject: { kind: "command", command } }),
        save: (title, files) => pi({ type: "save", title, asker: { kind: "extension" }, files }),
        unread: async () => (await phone.req("sessions.list")).sessions.find((s) => s.key === key).unread === true,
    };
}

/// Waits until `check` returns something.
async function until(check, what) {
    for (let i = 0; i < 600; i++) {
        const hit = await check();
        if (hit) return hit;
        await sleep(50);
    }
    throw new Error(`never: ${what}`);
}

/// Session `key`'s entry in the list.
const entryOf = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);

/// Waits until session `key`'s start failed, and answers its entry.
const failedStart = (c, key) =>
    until(async () => {
        const entry = await entryOf(c, key);
        return entry?.state === "failed" ? entry : undefined;
    }, `session ${key} failed`);

/// With the project's origin gone, no new worker can be created: its fetch fails.
const originGone = (ctx) => renameSync(ctx.origin, `${ctx.origin}.gone`);
const originBack = (ctx) => renameSync(`${ctx.origin}.gone`, ctx.origin);

const sql = (ctx, query) => execFileSync("sqlite3", [join(ctx.dir, "state/piton.db"), query]).toString().trim();

/// The daemon's notices about session `key` that a recipient of `kind` gets: a chat, or a session.
const notices = (ctx, key, kind = "chat") =>
    JSON.parse(sql(ctx, "SELECT json_group_array(json_object('sender', json(sender), 'to', iif(to_chat IS NULL, 'session', 'chat'), 'text', text)) FROM messages WHERE json_extract(kind, '$.kind') = 'notice'"))
        .filter((m) => m.sender.about === key && m.to === kind)
        .map((m) => m.text);

/// Epic #40's chat, idle, and requests as its pi.
async function epicChat(ctx, c) {
    const recorder = await liveSession(c, ctx.ws, { title: "Recorder", prompt: "env" });
    assert.ok(recorder.key, recorder.error);
    const pi = await until(() => asPi(c, recorder.key).catch(() => undefined), "the recorder's channel");
    const item = { id: "github:o/r#40", reference: "#40", title: "Epic 40" };
    const recorded = await pi({
        type: "workflow_entity_started",
        start: "new",
        directory: join(ctx.ws, ".piton/.local/epics/40-e"),
        owner: { kind: "tracked", item },
        shape: { kind: "epic", branches: { base: "main", relation: "none" } },
        workflow: { kind: "epic" },
    });
    assert.equal(recorded.type, "relations", JSON.stringify(recorded));
    const subject = { kind: "parent", project: await projectID(c, ctx.ws), item };
    const { chat } = await c.req("chat.open", { subject });
    await c.req("chat.send", { chat, message_id: "env", text: "env" });
    const key = await until(async () => {
        const { session } = await c.req("chat.open", { subject });
        return session?.state === "live" && session.status === "idle" ? session.key : undefined;
    }, "the Epic's chat");
    const epic = await until(() => asPi(c, key).catch(() => undefined), "the chat's channel");
    return { recorder: { key: recorder.key, pi }, epic, chat: { chat, key } };
}

/// Stops the daemon, runs `between`, and starts it again. Its clients have to connect again.
async function restart(ctx, between = () => {}) {
    ctx.daemon.kill("SIGTERM");
    await ctx.daemon.exited;
    await between();
    ctx.daemon = await startDaemon(ctx);
}

/// Requests as the pi that session `key` runs in since a restart: its channel is a new one. `say` sends it a prompt.
async function resumedPi(c, key, say) {
    await until(() => say({ message_id: `m${++messages}`, text: "env" }).then(() => true, () => false), "it takes a prompt");
    return until(async () => {
        const pi = await asPi(c, key).catch(() => undefined);
        // The channel it had before is closed.
        const answer = await pi?.({ type: "session_retry", session: 999_999 }).catch(() => undefined);
        return answer?.refusal?.kind === "not_yours" ? pi : undefined;
    }, "its channel since the restart");
}
const resumedChat = (c, { chat, key }) => resumedPi(c, key, (said) => c.req("chat.send", { chat, ...said }));
const resumedThread = (c, key) => resumedPi(c, key, (said) => c.req("session.send", { session: key, ...said }));

/// What's kept about session `key`'s failed start: its state's name, or nothing.
const keptStart = (ctx, key) => sql(ctx, `SELECT json_extract(start, '$.state') FROM failed_starts WHERE session = ${key}`);
/// Moves the time the user is told of session `key`'s failed start, while the daemon is down.
const tellAt = (ctx, key, at) =>
    sql(ctx, `UPDATE failed_starts SET start = json_set(start, '$.tell_at', ${at}) WHERE session = ${key}`);

/// Epic #40's agent starts a session in a new worker.
async function startChild(epic, title) {
    const started = await epic({ type: "session_start", work: { kind: "prompt", text: "hello", title } });
    assert.equal(started.type, "session_started", JSON.stringify(started));
    return started.started.session.key;
}

/// Takes 4 s to load, so a session stays at its launch that long.
const SLOW_PI = "export default async () => { await new Promise((r) => setTimeout(r, 4000)); };\n";

/// Each departure gets its own daemon and clock. A run finishes about a second after sending. Leave before
/// or after the three-second notice window, then observe through the full five-second hold plus delivery.
function heldNews(expected, depart, wait = QUIET) {
    return {
        options: { hold: "5s" },
        async run(ctx, service) {
            const { phone, key } = await told(ctx, service, "Held");
            const mac = viewClient(ctx, "mac", "mac");
            const here = (user) => mac.req("presence", { user });
            await here({ at: key });
            const from = service.pushes.length;
            const count = () => service.pushes.slice(from).filter(shows(key)).length;
            await send(phone, key, "hello");
            await sleep(wait);
            assert.equal(count(), 0, "held");
            const session = await entryOf(phone, key);
            assert.equal(session.status, "idle", "the run finished before leaving");
            await depart({ here, phone, mac, key });
            await sleep(7500 - wait);
            assert.equal(count(), expected);
            phone.close();
            mac.close();
        },
    };
}

const noticed = 4800;
const leaveIdle = (here) => here({ left: { idle_ms: 60_000 } });
const tests = {
    async "a session the user started that can't start is told, and unread"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        originGone(ctx);
        const target = newSession(ctx.ws, "new_worker");
        const { session } = await phone.req("session.create", { target, text: "hi", title: "Doomed" });
        const entry = await failedStart(phone, session.key);
        assert.equal(entry.step, "worker", JSON.stringify(entry));
        const push = await service.wait(shows(session.key));
        assert.equal(push.body.aps.alert.title, "Doomed");
        assert.match(push.body.aps.alert.body, /^Couldn't start: /);
        assert.equal(push.body.aps.category, "open");
        assert.equal((await entryOf(phone, session.key)).unread, true);
        // Retried by the user, it's told again.
        const from = service.pushes.length;
        await phone.req("session.retry", { session: session.key });
        await service.wait(shows(session.key), from);
        originBack(ctx);
        await phone.req("session.retry", { session: session.key });
        await until(async () => (await entryOf(phone, session.key)).state === "live", "it starts");
        assert.equal(sql(ctx, "SELECT COUNT(*) FROM failed_starts"), "0", "its next failure is a new one");
        phone.close();
    },
    async "an Epic's agent retries its child's failed start once, then it's the user's"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { recorder, epic } = await epicChat(ctx, phone);
        originGone(ctx);
        const child = await startChild(epic, "Child");
        await failedStart(phone, child);
        const [first] = await until(() => (notices(ctx, child).length === 1 ? notices(ctx, child) : undefined), "the chat is told");
        assert.match(first, /^Couldn't start: /);
        assert.match(first, /retry_session/);
        await sleep(QUIET);
        assert.deepEqual(service.pushes.filter(shows(child)), [], "the agent has it");
        assert.ok(!(await entryOf(phone, child)).unread);
        // Only the agent that started it retries it, and an Epic's agent only its own children.
        const stranger = await recorder.pi({ type: "session_retry", session: child });
        assert.equal(stranger.refusal?.kind, "not_yours", JSON.stringify(stranger));
        const other = await epic({ type: "session_retry", session: recorder.key });
        assert.equal(other.refusal?.kind, "not_yours", JSON.stringify(other));
        const count = async () => (await phone.req("sessions.list")).sessions.length;
        const before = await count();
        assert.deepEqual(await epic({ type: "session_retry", session: child }), { type: "session_retried" });
        await service.wait(shows(child));
        await until(() => notices(ctx, child).length === 2, "the chat is told again");
        assert.doesNotMatch(notices(ctx, child)[1], /retry_session/);
        assert.equal((await entryOf(phone, child)).unread, true);
        assert.equal(await count(), before, "in the same session");
        const again = await epic({ type: "session_retry", session: child });
        assert.equal(again.refusal?.kind, "retried_already", JSON.stringify(again));
        // One that passes the second time: nobody else hears of it.
        const lucky = await startChild(epic, "Lucky");
        await failedStart(phone, lucky);
        await until(() => notices(ctx, lucky).length === 1, "told");
        originBack(ctx);
        assert.deepEqual(await epic({ type: "session_retry", session: lucky }), { type: "session_retried" });
        await until(async () => (await entryOf(phone, lucky)).state === "live", "it starts");
        const live = await epic({ type: "session_retry", session: lucky });
        assert.equal(live.refusal?.kind, "not_failed", JSON.stringify(live));
        assert.deepEqual(service.pushes.filter(shows(lucky)), []);
        phone.close();
    },
    async "a thread hears that a session it started couldn't start, and retries it; its Epic's chat only hears"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { recorder, epic } = await epicChat(ctx, phone);
        const thread = recorder.pi;
        originGone(ctx);
        const loose = await startChild(thread, "Loose");
        await failedStart(phone, loose);
        await until(() => notices(ctx, loose, "session").length === 1, "the thread is told");
        assert.match(notices(ctx, loose, "session")[0], /retry_session/);
        assert.deepEqual(notices(ctx, loose), [], "no chat manages it");
        await sleep(QUIET);
        assert.deepEqual(service.pushes.filter(shows(loose)), []);
        originBack(ctx);
        assert.deepEqual(await thread({ type: "session_retry", session: loose }), { type: "session_retried" });
        await until(async () => (await entryOf(phone, loose)).state === "live", "it starts");
        // Running, it's no longer the thread's.
        const ran = await thread({ type: "session_retry", session: loose });
        assert.equal(ran.type, "retry_refused", JSON.stringify(ran));
        // A Task of the Epic the thread starts.
        originGone(ctx);
        const item = { id: "github:o/r#41", reference: "#41", title: "Task 41" };
        const recorded = await thread({
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.ws, ".piton/.local/epics/40-e/tasks/41-t"),
            owner: { kind: "tracked", item },
            shape: { kind: "task", branch: { name: "41-t", start: "main", target: "main" } },
            parent: "github:o/r#40",
            workflow: { kind: "task" },
        });
        assert.equal(recorded.type, "relations", JSON.stringify(recorded));
        const started = await thread({ type: "session_start", work: { kind: "item", item: "#41" } });
        assert.equal(started.type, "session_started", JSON.stringify(started));
        const task = started.started.session.key;
        await failedStart(phone, task);
        await until(() => notices(ctx, task).length === 1 && notices(ctx, task, "session").length === 1, "both are told");
        assert.match(notices(ctx, task, "session")[0], /retry_session/);
        assert.doesNotMatch(notices(ctx, task)[0], /retry_session/);
        const manager = await epic({ type: "session_retry", session: task });
        assert.equal(manager.refusal?.kind, "not_yours", JSON.stringify(manager));
        assert.deepEqual(await thread({ type: "session_retry", session: task }), { type: "session_retried" });
        await service.wait(shows(task));
        phone.close();
    },
    async "a failed start its parent's agent leaves is told, though the daemon was down when it was due"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { epic } = await epicChat(ctx, phone);
        originGone(ctx);
        const child = await startChild(epic, "Left");
        await failedStart(phone, child);
        await until(() => notices(ctx, child).length === 1, "the chat is told");
        phone.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        assert.deepEqual(service.pushes.filter(shows(child)), []);
        sql(ctx, `UPDATE failed_starts SET start = json_set(start, '$.tell_at', 1) WHERE session = ${child}`);
        ctx.daemon = await startDaemon(ctx);
        assert.match((await service.wait(shows(child))).body.aps.alert.body, /^Couldn't start: /);
    },
    // What's kept about a failed start, with the daemon restarted in each state it can be in.
    async "a failed start its agent still has survives a restart: told when it's due and not before, or retried"(ctx, service) {
        let phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { epic, chat } = await epicChat(ctx, phone);
        originGone(ctx);
        const left = await startChild(epic, "Left");
        const lucky = await startChild(epic, "Lucky");
        for (const key of [left, lucky]) {
            await failedStart(phone, key);
            await until(() => notices(ctx, key).length === 1, "the chat is told");
            assert.equal(keptStart(ctx, key), "with_agent");
        }
        phone.close();
        let due;
        await restart(ctx, () => {
            due = Date.now() + 9000;
            tellAt(ctx, left, due);
        });
        originBack(ctx);
        phone = viewClient(ctx, "phone", "iphone");
        const again = await resumedChat(phone, chat);
        assert.deepEqual(await again({ type: "session_retry", session: lucky }), { type: "session_retried" });
        await until(async () => (await entryOf(phone, lucky)).state === "live", "it starts");
        await until(() => keptStart(ctx, lucky) === "", "nothing is kept about it any more");
        const push = await service.wait(shows(left));
        assert.ok(push.at >= due, `told ${due - push.at} ms too early`);
        assert.equal(keptStart(ctx, left), "with_user");
        assert.equal(notices(ctx, left).length, 1, "its agent isn't told twice");
        phone.close();
        // The one that runs just resumes.
        await restart(ctx);
        phone = viewClient(ctx, "phone", "iphone");
        await until(async () => (await entryOf(phone, lucky)).state === "live", "it resumes");
        await sleep(QUIET);
        assert.equal(keptStart(ctx, lucky), "");
        assert.equal(notices(ctx, lucky).filter((text) => /^Couldn't start: /.test(text)).length, 1, "only the first failure");
        assert.deepEqual(service.pushes.filter(shows(lucky)), []);
        phone.close();
    },
    async "a failed start the user was told of isn't told again after a restart, and its agent's one retry stays one"(ctx, service) {
        let phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { epic, chat } = await epicChat(ctx, phone);
        originGone(ctx);
        const child = await startChild(epic, "Child");
        await failedStart(phone, child);
        await until(() => notices(ctx, child).length === 1, "the chat is told");
        phone.close();
        const told = () => service.pushes.filter(shows(child)).length;
        await restart(ctx, () => tellAt(ctx, child, 1));
        await service.wait(shows(child));
        // Told to the user.
        assert.equal(keptStart(ctx, child), "with_user");
        await restart(ctx);
        phone = viewClient(ctx, "phone", "iphone");
        let again = await resumedChat(phone, chat);
        await sleep(QUIET);
        assert.equal(told(), 1, "not told again");
        assert.equal(notices(ctx, child).length, 1);
        assert.deepEqual(await again({ type: "session_retry", session: child }), { type: "session_retried" });
        await until(() => told() === 2, "the retry failed too");
        await until(() => notices(ctx, child).length === 2, "the chat is told of it");
        assert.doesNotMatch(notices(ctx, child)[1], /retry_session/);
        phone.close();
        // Retried.
        assert.equal(keptStart(ctx, child), "retried");
        await restart(ctx);
        phone = viewClient(ctx, "phone", "iphone");
        again = await resumedChat(phone, chat);
        const second = await again({ type: "session_retry", session: child });
        assert.equal(second.refusal?.kind, "retried_already", JSON.stringify(second));
        await sleep(QUIET);
        assert.equal(told(), 2, "not told again");
        await phone.req("session.retry", { session: child });
        await until(() => told() === 3, "the user's own retry failed");
        assert.equal(keptStart(ctx, child), "retried");
        phone.close();
    },
    "a start a restart interrupts is its agent's, and the retry a restart interrupts is the user's": {
        // Only in the child's worker: the others resume at every restart.
        options: { slowPi: SLOW_PI.replace("await", 'if (process.cwd().endsWith("/cut-twice")) await') },
        async run(ctx, service) {
            let phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const { epic, chat } = await epicChat(ctx, phone);
            const child = await startChild(epic, "Cut twice");
            const launching = () => until(async () => (await entryOf(phone, child))?.step === "launch", "launching");
            await launching();
            phone.close();
            await restart(ctx);
            phone = viewClient(ctx, "phone", "iphone");
            await until(() => notices(ctx, child).length === 1, "the chat is told");
            assert.match(notices(ctx, child)[0], /restarted during the launch step/);
            assert.match(notices(ctx, child)[0], /retry_session/);
            assert.equal(keptStart(ctx, child), "with_agent");
            let again = await resumedChat(phone, chat);
            assert.deepEqual(service.pushes.filter(shows(child)), [], "the agent has it");
            assert.deepEqual(await again({ type: "session_retry", session: child }), { type: "session_retried" });
            await launching();
            assert.equal(keptStart(ctx, child), "retried");
            phone.close();
            await restart(ctx);
            phone = viewClient(ctx, "phone", "iphone");
            await service.wait(shows(child));
            await until(() => notices(ctx, child).length === 2, "the chat is told again");
            assert.doesNotMatch(notices(ctx, child)[1], /retry_session/);
            again = await resumedChat(phone, chat);
            const second = await again({ type: "session_retry", session: child });
            assert.equal(second.refusal?.kind, "retried_already", JSON.stringify(second));
            assert.equal(service.pushes.filter(shows(child)).length, 1);
            phone.close();
        },
    },
    async "a session that ran and can't resume at a restart is its Epic's chat's to retry, not its starter's"(ctx, service) {
        let phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { recorder, chat } = await epicChat(ctx, phone);
        const item = { id: "github:o/r#41", reference: "#41", title: "Task 41" };
        const recorded = await recorder.pi({
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.ws, ".piton/.local/epics/40-e/tasks/41-t"),
            owner: { kind: "tracked", item },
            shape: { kind: "task", branch: { name: "41-t", start: "main", target: "main" } },
            parent: "github:o/r#40",
            workflow: { kind: "task" },
        });
        assert.equal(recorded.type, "relations", JSON.stringify(recorded));
        const started = await recorder.pi({ type: "session_start", work: { kind: "item", item: "#41" } });
        assert.equal(started.type, "session_started", JSON.stringify(started));
        const task = started.started.session.key;
        await until(async () => {
            const entry = await entryOf(phone, task);
            return entry?.state === "live" && entry.status === "idle";
        }, "it ran");
        const failures = () => notices(ctx, task).filter((text) => /^Couldn't start: /.test(text));
        assert.deepEqual(failures(), []);
        phone.close();
        // A conversation that can't be read isn't resumed.
        const file = sql(ctx, `SELECT c.path FROM sessions s JOIN conversations c ON c.id = s.conversation WHERE s.id = ${task}`);
        await restart(ctx, () => chmodSync(file, 0o000));
        await until(() => failures().length === 1, "the chat is told");
        assert.match(failures()[0], /retry_session/);
        assert.equal(keptStart(ctx, task), "with_agent");
        await restart(ctx);
        phone = viewClient(ctx, "phone", "iphone");
        const thread = await resumedThread(phone, recorder.key);
        const starter = await thread({ type: "session_retry", session: task });
        assert.equal(starter.refusal?.kind, "not_yours", JSON.stringify(starter));
        assert.deepEqual(notices(ctx, task, "session"), [], "its starter isn't woken");
        const manager = await resumedChat(phone, chat);
        assert.equal((await entryOf(phone, task)).state, "failed");
        assert.deepEqual(service.pushes.filter(shows(task)), [], "the agent has it");
        assert.deepEqual(await manager({ type: "session_retry", session: task }), { type: "session_retried" });
        await service.wait(shows(task));
        await until(() => failures().length === 2, "the chat is told again");
        assert.doesNotMatch(failures()[1], /retry_session/);
        const second = await manager({ type: "session_retry", session: task });
        assert.equal(second.refusal?.kind, "retried_already", JSON.stringify(second));
        phone.close();
    },
    async "a failed start that can't be kept is told to its agent and, at once, to the user"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { epic } = await epicChat(ctx, phone);
        originGone(ctx);
        sql(ctx, "CREATE TRIGGER refused BEFORE INSERT ON failed_starts BEGIN SELECT RAISE (ABORT, 'refused'); END");
        const child = await startChild(epic, "Not kept");
        await service.wait(shows(child));
        assert.equal(notices(ctx, child).length, 1);
        assert.match(notices(ctx, child)[0], /retry_session/);
        assert.equal(keptStart(ctx, child), "");
        assert.equal((await entryOf(phone, child)).unread, true);
        phone.close();
    },
    async "a session deleted as its start fails is told to no one"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { epic } = await epicChat(ctx, phone);
        originGone(ctx);
        // The moment is too short to hit: its row goes as it's saved as failed.
        sql(
            ctx,
            "CREATE TRIGGER deleted AFTER UPDATE ON sessions WHEN NEW.state = 'failed' BEGIN " +
                "DELETE FROM drafts WHERE session = NEW.id; DELETE FROM sessions WHERE id = NEW.id; END",
        );
        const child = await startChild(epic, "Deleted");
        await failedStart(phone, child);
        await sleep(QUIET);
        assert.equal(sql(ctx, `SELECT COUNT(*) FROM sessions WHERE id = ${child}`), "0");
        assert.equal(keptStart(ctx, child), "");
        assert.deepEqual(notices(ctx, child), []);
        assert.equal(sql(ctx, `SELECT COUNT(*) FROM unread_sessions WHERE session = ${child}`), "0");
        assert.deepEqual(service.pushes.filter((p) => p.body.piton.session === child), [], "nothing shown or taken back");
        phone.close();
    },
    "a start the user stops isn't told; one the daemon's restart interrupts is, at the next start": {
        options: { slowPi: SLOW_PI },
        async run(ctx, service) {
            const phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const create = async (title) =>
                (await phone.req("session.create", { target: newSession(ctx.ws), text: "hi", title })).session.key;
            const stopped = await create("Stopped");
            await until(async () => (await phone.reqRaw("session.stop", { session: stopped })).ok, "stopped");
            const entry = await failedStart(phone, stopped);
            assert.equal(entry.error.kind, "stopped", JSON.stringify(entry));
            await sleep(QUIET);
            assert.deepEqual(service.pushes, []);
            assert.ok(!(await entryOf(phone, stopped)).unread);
            const cut = await create("Cut");
            await until(async () => (await entryOf(phone, cut)).step === "launch", "launching");
            await sleep(500);
            phone.close();
            ctx.daemon.kill("SIGTERM");
            await ctx.daemon.exited;
            assert.deepEqual(service.pushes, [], "a shutdown tells nothing");
            ctx.daemon = await startDaemon(ctx);
            assert.match((await service.wait(shows(cut))).body.aps.alert.body, /restarted during the launch step/);
            assert.deepEqual(service.pushes.filter(shows(stopped)), []);
        },
    },
    "a start its worker's deletion cuts off isn't told as a failed one, and no agent retries it": {
        options: { slowPi: SLOW_PI },
        async run(ctx, service) {
            const phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const { epic } = await epicChat(ctx, phone);
            const child = await startChild(epic, "Cut off");
            const { workspace } = await until(async () => {
                const entry = await entryOf(phone, child);
                return entry?.step === "launch" ? entry : undefined;
            }, "launching");
            // Its folder can't be moved, so the deletion fails and the session stays to look at.
            const container = dirname(workspace);
            chmodSync(container, 0o555);
            try {
                const { seen } = await phone.req("worker.delete_check", { path: workspace });
                assert.deepEqual(await phone.req("worker.delete", { path: workspace, seen }), { state: "deleting" });
                await until(async () => (await entryOf(phone, child)).state === "delete_failed", "the deletion failed");
            } finally {
                chmodSync(container, 0o755);
            }
            const retried = await epic({ type: "session_retry", session: child });
            assert.equal(retried.refusal?.kind, "the_users", JSON.stringify(retried));
            await service.wait(shows(child));
            await sleep(QUIET);
            const said = service.pushes.filter(shows(child)).map((p) => p.body.aps.alert.body);
            assert.equal(said.length, 1, said.join("\n"));
            assert.match(said[0], /^Worker wasn't deleted: /);
            assert.deepEqual(notices(ctx, child), [], "the Epic's chat hears of no failed start");
            phone.close();
        },
    },
    async "what an agent starts finishes quietly, an Epic in its chat too, until the user writes to it"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { key, error } = await liveSession(phone, ctx.ws, { title: "Starter", prompt: "env" });
        assert.ok(key, error);
        await service.wait(shows(key));
        const pi = await asPi(phone, key);
        const from = service.pushes.length;
        const idle = async (session) => {
            const entry = await until(async () => {
                const found = await session();
                return found?.state === "live" && found.status === "idle" ? found : undefined;
            }, "idle");
            await sleep(QUIET);
            return entry;
        };

        const task = await pi({ type: "session_start", work: { kind: "prompt", text: "hello", title: "Task" } });
        assert.equal(task.type, "session_started", JSON.stringify(task));
        const taskKey = task.started.session.key;
        const task1 = await idle(async () => (await phone.req("sessions.list")).sessions.find((s) => s.key === taskKey));
        assert.ok(!task1.unread, "a session's quiet finish isn't marked");

        const item = { id: "github:o/r#40", reference: "#40", title: "Epic 40" };
        const recorded = await pi({
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.ws, ".piton/.local/epics/40-e"),
            owner: { kind: "tracked", item },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        assert.equal(recorded.type, "relations", JSON.stringify(recorded));
        const subject = { kind: "parent", project: await projectID(phone, ctx.ws), item };
        const epic = async () => (await phone.req("chat.open", { subject })).session;
        // Its chat's first session, then the same chat again.
        for (const start of ["new", "in use"]) {
            const started = await pi({ type: "session_start", work: { kind: "item", item: "#40" } });
            assert.equal(started.type, "session_started", `${start}: ${JSON.stringify(started)}`);
            assert.equal(started.started.kind, "chat", start);
            await idle(epic);
            assert.deepEqual(service.pushes.slice(from).map((p) => p.body.aps.alert), [], start);
        }

        const { chat } = await phone.req("chat.open", { subject });
        await phone.req("chat.send", { chat, message_id: "mine", text: "how is it going" });
        const told = await service.wait(shows((await epic()).key), from);
        assert.equal(told.body.piton.chat, chat);
        assert.equal(told.body.aps.alert.title, "Epic 40");
        phone.close();
    },
    async "an Epic's chat is unread after a run an agent started, and pushes only its news"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { recorder, epic } = await epicChat(ctx, phone);
        const subject = { kind: "parent", project: await projectID(phone, ctx.ws), item: { id: "github:o/r#40", reference: "#40", title: "Epic 40" } };
        const { key } = (await phone.req("chat.open", { subject })).session;
        await service.wait(shows(key));
        // A chat's session isn't among the list's sessions: its chat's entry has it.
        const unread = async () => {
            const { session } = await phone.req("chat.open", { subject });
            assert.equal(session.key, key);
            return session.unread === true;
        };
        assert.equal(await unread(), true, "its first run was the user's");
        const mac = viewClient(ctx, "mac", "mac");
        const read = async () => {
            await mac.req("presence", { user: { at: key } });
            await mac.req("presence", { user: { left: { idle_ms: 60_000 } } });
            assert.equal(await unread(), false, "opened");
        };
        const byAgent = async () => {
            const started = await recorder.pi({ type: "session_start", work: { kind: "item", item: "#40" } });
            assert.equal(started.type, "session_started", JSON.stringify(started));
        };

        await read();
        let from = service.pushes.length;
        await byAgent();
        await until(unread, "unread");
        await sleep(QUIET);
        assert.deepEqual(service.pushes.slice(from).filter(shows(key)), [], "only marked");

        await read();
        from = service.pushes.length;
        const news = { headline: "The Epic is finished", context: "All of it." };
        assert.deepEqual(await epic({ type: "user_news", news }), { type: "noted" });
        // The work going on takes back a request, never news.
        await epic({ type: "user_request", op: { kind: "withdraw" } });
        await byAgent();
        const push = await service.wait(shows(key), from);
        assert.equal(push.body.aps.alert.body, "The Epic is finished\n\nAll of it.");
        assert.equal(await unread(), true);
        await sleep(QUIET);
        assert.equal(service.pushes.slice(from).filter(shows(key)).length, 1, "once");
        phone.close();
        mac.close();
    },
    async "a restart keeps what the user hasn't dealt with"(ctx, service) {
        const { phone, key } = await told(ctx, service, "Waiting");
        await until(async () => (await register(phone, "phone", "aa01")).open.length === 1, "kept");
        phone.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        ctx.daemon = await startDaemon(ctx);
        const again = viewClient(ctx, "phone", "iphone");
        assert.deepEqual((await register(again, "phone", "aa01")).open, [key]);
        // Dealt with on the Mac after the restart: the phone's still goes.
        const mac = viewClient(ctx, "mac", "mac");
        await mac.req("presence", { user: { at: key } });
        await service.wait(handled(key));
        again.close();
        mac.close();
    },
    // While push isn't in use, an open Mac app shows what happened itself: nothing goes to the relay, and a phone hears
    // nothing. With push in use, only push tells.
    "without push the open Mac apps show notifications themselves, never with it": {
        options: { push: {} },
        async run(ctx, service) {
            const phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const mac = viewClient(ctx, "mac", "mac");
            await mac.req("sessions.subscribe");
            const { key, error } = await liveSession(phone, ctx.ws, { title: "Local" });
            assert.ok(key, error);
            const shown = await until(() => mac.shown[0], "shown on the Mac");
            assert.equal(shown.title, "Local");
            assert.equal(shown.subtitle, "ws");
            assert.ok(shown.body.length > 0);
            const { host, at, ...payload } = shown.payload;
            assert.deepEqual(payload, { kind: "show", session: key, action: { kind: "reply" } });
            assert.ok(host && at);
            assert.deepEqual([phone.shown, service.pushes], [[], []]);
            // The Mac's icon counts it all the same; a phone's would never change while Piton is closed.
            const badge = async (c) => (await c.req("daemon.state")).state.badge;
            assert.deepEqual([await badge(mac), await badge(phone)], [1, 0]);
            // Looking at the session: nothing is told there.
            await mac.req("presence", { user: { at: key } });
            await send(phone, key, "hello");
            await sleep(QUIET);
            assert.equal(mac.shown.length, 1);
            await mac.req("presence", { user: { left: { idle_ms: 0 } } });

            const set = (name, value) => mac.req("settings.set", { scope: "host", key: `notifications.push.${name}`, value });
            await set("relay", service.relay);
            await set("enabled", true);
            const before = mac.shown.length;
            await send(phone, key, "hello");
            await service.wait(shows(key));
            await sleep(500);
            assert.equal(mac.shown.length, before, "push tells it, not both");
            phone.close();
            mac.close();
        },
    },
    "without a relay nothing is pushed, and the log says so once": {
        options: { push: { enabled: true } },
        async run(ctx) {
            const phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const { key, error } = await liveSession(phone, ctx.ws, { title: "No relay" });
            assert.ok(key, error);
            await sleep(QUIET);
            await send(phone, key, "hello");
            await sleep(QUIET);
            const said = ctx.daemon.err().split("\n").filter((line) => line.includes("notifications:"));
            assert.equal(said.length, 1, said.join("\n"));
            assert.match(said[0], /no relay is set/);
            phone.close();
        },
    },
    "nothing is pushed until the user turns push on, and again once it's off": {
        options: { push: {} },
        async run(ctx, service) {
            const phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const { key, error } = await liveSession(phone, ctx.ws, { title: "Off" });
            assert.ok(key, error);
            const set = (name, value) =>
                phone.req("settings.set", { scope: "host", key: `notifications.push.${name}`, value });
            await set("relay", service.relay);
            await sleep(QUIET);
            await send(phone, key, "hello");
            await sleep(QUIET);
            assert.deepEqual(service.pushes, [], "an address alone sends nothing");
            await set("enabled", true);
            await send(phone, key, "hello");
            await service.wait(shows(key));
            await set("enabled", false);
            const sent = service.pushes.length;
            await send(phone, key, "hello");
            await sleep(QUIET);
            assert.equal(service.pushes.length, sent);
            const file = readFileSync(join(configHome(ctx.dir), "config.host.toml"), "utf8");
            assert.match(file, /relay = /, "the address is kept");
            phone.close();
        },
    },
    async "what the relay refuses isn't told as sent"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        const testflight = { ...address("cc03"), environment: "production" };
        await phone.req("devices.register", { device: "phone", address: testflight });
        const { key, error } = await liveSession(phone, ctx.ws, { title: "No key" });
        assert.ok(key, error);
        await sleep(QUIET);
        assert.equal(service.pushes.length, 0);
        const said = ctx.daemon.err().split("\n").filter((line) => line.includes("notifications:") || line.includes("notified"));
        assert.equal(said.length, 1, said.join("\n"));
        assert.match(said[0], /not sent: this relay serves development com\.example\.app, not production/);
        const { open } = await phone.req("devices.register", { device: "phone", address: testflight });
        assert.deepEqual(open, [key], "unread all the same");
        phone.close();
    },
    async "a run that says why it needs the user is told so, unless it goes on"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        const { key, error } = await liveSession(phone, ctx.ws, { title: "Needs", prompt: "env" });
        assert.ok(key, error);
        await service.wait(shows(key));
        const pi = await asPi(phone, key);
        const says = (op) => pi({ type: "user_request", op });
        const request = { reason: "blocked", headline: "No push key", context: "Create one at Apple." };

        let from = service.pushes.length;
        await send(phone, key, "slow 60");
        await sleep(400);
        assert.deepEqual(await says({ kind: "open", request }), { type: "noted" });
        const told = await service.wait(shows(key), from);
        assert.equal(told.body.aps.alert.body, "Blocked: No push key\n\nCreate one at Apple.");

        from = service.pushes.length;
        await send(phone, key, "slow 60");
        await sleep(400);
        await says({ kind: "open", request });
        await says({ kind: "withdraw" });
        const plain = await service.wait(shows(key), from);
        assert.doesNotMatch(plain.body.aps.alert.body, /No push key/);
        phone.close();
    },
    async "a finished run is told with its reply, and answering it elsewhere takes it back"(ctx, service) {
        const { phone, key, push } = await told(ctx, service, "Fix the login");
        const { alert, category } = push.body.aps;
        assert.equal(alert.title, "Fix the login");
        assert.equal(alert.subtitle, "ws");
        assert.ok(alert.body.length > 0);
        assert.equal(category, "reply");
        assert.equal(push.token, "aa01");
        assert.equal(push.headers["apns-topic"], "com.example.app");
        assert.equal(push.headers["apns-push-type"], "alert");
        assert.equal(push.headers["apns-collapse-id"], `session-${key}`);
        assert.match(push.headers.authorization, /^Bearer .+\..+\..+$/i);
        // Kept once Apple's answer is in, a moment after the service has the push.
        await until(async () => (await register(phone, "phone", "aa01")).open.length === 1, "kept");

        const mac = viewClient(ctx, "mac", "mac");
        await mac.req("presence", { user: { at: key } });
        const back = await service.wait(handled(key));
        assert.deepEqual(back.body.aps, { "content-available": 1 });
        assert.equal(back.headers["apns-push-type"], "background");
        assert.equal(back.headers["apns-priority"], "5");
        assert.equal(back.body.piton.at, push.body.piton.at);
        assert.deepEqual((await register(phone, "phone", "aa01")).open, []);
        // Dealt with once: nothing more goes.
        const count = service.pushes.length;
        await mac.req("presence", { user: { at: key } });
        await sleep(500);
        assert.equal(service.pushes.length, count);
        phone.close();
        mac.close();
    },
    async "nothing is told while the user is at that session, whatever other they're at"(ctx, service) {
        const { phone, key } = await told(ctx, service, "A");
        const mac = viewClient(ctx, "mac", "mac");
        await mac.req("presence", { user: { at: key } });
        let from = service.pushes.length;
        await send(mac, key, "hello");
        await sleep(QUIET);
        assert.equal(service.pushes.slice(from).filter(shows(key)).length, 0, "they're looking at it");

        await mac.req("presence", { user: { at: key + 1000 } });
        from = service.pushes.length;
        await send(mac, key, "hello");
        await service.wait(shows(key), from);

        // An app that leaves isn't there any more.
        await mac.req("presence", { user: { at: key } });
        mac.close();
        await sleep(300);
        from = service.pushes.length;
        await send(phone, key, "hello");
        await service.wait(shows(key), from);
        phone.close();
    },
    "held news: no input since, whatever took the front": heldNews(1, ({ here }) => leaveIdle(here)),
    "held news: it came as they left": heldNews(1, ({ here }) => here({ left: { idle_ms: 0 } })),
    "held news: they saw it, then left or quit": heldNews(0, ({ here }) => here({ left: { idle_ms: 0 } }), noticed),
    "held news: they saw it and went to another session": heldNews(0, ({ here, key }) => here({ at: key + 1000 }), noticed),
    "held news: still at it": heldNews(0, () => {}),
    "held news: they acted on it": heldNews(0, async ({ phone, key, here }) => {
        await phone.req("session.abort", { session: key });
        // Staying would suppress delivery even if the abort didn't clear it. Without abort this delivers once.
        await leaveIdle(here);
    }),
    "held news: a lost connection says nothing about them": heldNews(1, ({ mac }) => mac.close()),
    "a question the user leaves unanswered is told, whenever they leave": {
        options: { hold: "3s" },
        async run(ctx, service) {
            const { phone, key } = await told(ctx, service, "Asks");
            const mac = viewClient(ctx, "mac", "mac");
            const here = (user) => mac.req("presence", { user });
            const status = async () => (await phone.req("sessions.list")).sessions.find((s) => s.key === key).status;
            const came = (from) => service.pushes.slice(from).filter(shows(key)).length;
            const ask = async () => {
                await here({ at: key });
                const from = service.pushes.length;
                await send(phone, key, "ask");
                await until(async () => (await status()) === "needs_input", "asked");
                return from;
            };
            let from = await ask();
            await here({ left: { idle_ms: 0 } });
            await service.wait(shows(key), from);

            await phone.req("session.watch", { session: key });
            const open = () => phone.questions.get(key);
            const answer = () => phone.req("session.answer", { session: key, question: open().id, answer: picking(open(), "alpha") });
            await until(open, "the open question");
            await answer();
            await until(async () => (await status()) === "idle", "answered");
            from = await ask();
            await sleep(5000);
            assert.equal(came(from), 0, "they're still there");
            await here({ left: { idle_ms: 0 } });
            await service.wait(shows(key), from);
            await sleep(4000);
            assert.equal(came(from), 1, "once");

            // Two at once, one answered: the other shows then, and is still told.
            await answer();
            await until(async () => (await status()) === "idle", "answered");
            await here({ at: key });
            from = service.pushes.length;
            await send(phone, key, "ask twice");
            await until(() => open()?.waiting === 1, "both asked");
            await answer();
            await until(() => open()?.title === "Second", "the second shows");
            await here({ left: { idle_ms: 0 } });
            const push = await service.wait(shows(key), from);
            assert.match(push.body.aps.alert.body, /Second/);
            await sleep(1500);
            assert.equal(came(from), 1, "not the answered one");
            phone.close();
            mac.close();
        },
    },
    async "the icon counts the sessions the user hasn't dealt with, and forgets a deleted one"(ctx, service) {
        const { phone, key, push } = await told(ctx, service, "First");
        assert.equal(push.body.aps.badge, 1);
        const badge = async () => (await phone.req("daemon.state")).state.badge;
        await until(async () => (await badge()) === 1, "counted");
        const { key: second, error } = await liveSession(phone, ctx.ws, { title: "Second" });
        assert.ok(second, error);
        assert.equal((await service.wait(shows(second))).body.aps.badge, 2);
        await until(async () => (await badge()) === 2, "both counted");
        assert.equal((await register(phone, "phone", "aa01")).badge, 2, "on every connection");
        const from = service.pushes.length;
        // From elsewhere: a device that acts itself isn't told.
        const mac = viewClient(ctx, "mac", "mac");
        await send(mac, second, "hello");
        assert.equal((await service.wait(handled(second), from)).body.piton.badge, 1);
        assert.equal((await service.wait(shows(second), from)).body.aps.badge, 2, "again, once");
        await phone.req("session.stop", { session: key });
        await until(async () => (await phone.reqRaw("session.delete", { session: key })).ok, "deleted");
        const back = await service.wait(handled(key));
        assert.equal(back.body.piton.badge, 1);
        await until(async () => (await badge()) === 1, "the deleted one isn't counted");
        phone.close();
        mac.close();
    },
    async "an unread session deleted with its worker has its notification taken back"(ctx, service) {
        const phone = viewClient(ctx, "phone", "iphone");
        await register(phone, "phone", "aa01");
        for (const more of [{ delete_sessions: true }, {}]) {
            const session = await liveSession(phone, ctx.ws, { title: "Done", checkout: "new_worker" });
            assert.ok(session.key, session.error);
            const shown = await service.wait(shows(session.key));
            const from = service.pushes.length;
            const path = session.workspace;
            const { seen } = await phone.req("worker.delete_check", { path });
            assert.deepEqual(await phone.req("worker.delete", { path, seen, ...more }), { state: "deleting" });
            const back = await service.wait(handled(session.key), from);
            assert.equal(back.body.piton.at, shown.body.piton.at);
            await until(async () => !(await entryOf(phone, session.key)), "gone from the list");
            assert.equal(sql(ctx, "SELECT COUNT(*) FROM unread_sessions"), "0");
            assert.equal(sql(ctx, `SELECT COUNT(*) FROM sessions WHERE id = ${session.key}`), more.delete_sessions ? "0" : "1");
        }
        phone.close();
    },
    "a worker that vanished while the daemon was down has its sessions' notifications taken back": {
        // Keeps one session at its launch, before pi names a file.
        options: { slowPi: SLOW_PI },
        async run(ctx, service) {
            const restart = async (phone, meanwhile) => {
                phone.close();
                ctx.daemon.kill("SIGTERM");
                await ctx.daemon.exited;
                meanwhile();
                ctx.daemon = await startDaemon(ctx);
            };
            const phone = viewClient(ctx, "phone", "iphone");
            await register(phone, "phone", "aa01");
            const talked = await liveSession(phone, ctx.ws, { title: "Talked", checkout: "new_worker" });
            assert.ok(talked.key, talked.error);
            const talkedShown = await service.wait(shows(talked.key));
            const target = newSession(ctx.ws, "new_worker");
            const cut = (await phone.req("session.create", { target, text: "hi", title: "Cut" })).session.key;
            const { workspace } = await until(async () => {
                const entry = await entryOf(phone, cut);
                return entry?.step === "launch" ? entry : undefined;
            }, "launching");
            await restart(phone, () => {});
            const cutShown = await service.wait(shows(cut));
            assert.equal(sql(ctx, "SELECT group_concat(session) FROM unread_sessions"), `${talked.key},${cut}`);
            const from = service.pushes.length;
            await restart(viewClient(ctx, "phone", "iphone"), () => {
                for (const worker of [talked.workspace, workspace]) renameSync(worker, `${worker}.gone`);
            });
            for (const [key, shown] of [[talked.key, talkedShown], [cut, cutShown]]) {
                const back = await service.wait(handled(key), from);
                assert.equal(back.body.piton.at, shown.body.piton.at);
            }
            await sleep(QUIET);
            const pushes = service.pushes.slice(from);
            assert.equal(pushes.length, 2, JSON.stringify(pushes.map((p) => p.body)));
            // The one with a conversation is archived, the other is gone.
            const kept = `SELECT id, state_detail FROM sessions WHERE id IN (${talked.key}, ${cut})`;
            assert.equal(sql(ctx, kept), `${talked.key}|{"archived":true}`);
            assert.equal(sql(ctx, "SELECT COUNT(*) FROM unread_sessions"), "0");
            const again = viewClient(ctx, "phone", "iphone");
            assert.deepEqual(await register(again, "phone", "aa01"), { open: [], badge: 0 });
            again.close();
        },
    },
    async "what happens in a session that was just deleted marks nothing, and no device hears of it"(ctx, service) {
        const { phone, key } = await told(ctx, service, "Deleted");
        const mac = viewClient(ctx, "mac", "mac");
        await mac.req("presence", { user: { at: key } });
        await service.wait(handled(key));
        await mac.req("presence", { user: { left: { idle_ms: 0 } } });
        const from = service.pushes.length;
        // An exit is told only after 10 s.
        process.kill(Number(/launched pid (\d+)/.exec(ctx.daemon.err())[1]), "SIGKILL");
        await until(async () => (await entryOf(phone, key)).state === "stopped", "stopped");
        await phone.req("session.delete", { session: key });
        await sleep(10_000 + QUIET);
        assert.deepEqual(service.pushes.slice(from).map((p) => p.body), []);
        assert.equal(sql(ctx, "SELECT COUNT(*) FROM unread_sessions"), "0");
        phone.close();
        mac.close();
    },
    "a session is unread until it's opened on any device, with push off too": {
        options: { push: {} },
        async run(ctx, service) {
            const phone = viewClient(ctx, "phone", "iphone");
            const mac = viewClient(ctx, "mac", "mac");
            const { key, error } = await liveSession(phone, ctx.ws, { title: "Unread" });
            assert.ok(key, error);
            const unread = async () => (await phone.req("sessions.list")).sessions.find((s) => s.key === key).unread === true;
            await until(unread, "unread once it finished");
            assert.equal((await phone.req("daemon.state")).state.badge, 0, "the icon counts none while they're off");
            await mac.req("presence", { user: { at: key } });
            assert.equal(await unread(), false, "opened on the Mac");
            await send(phone, key, "hello");
            await sleep(QUIET);
            assert.equal(await unread(), false, "the user is looking at it");
            await mac.req("presence", { user: { left: { idle_ms: 0 } } });
            await send(phone, key, "hello");
            await until(unread, "unread again");
            await send(phone, key, "hello");
            assert.equal(await unread(), false, "answering it reads it");
            assert.deepEqual(service.pushes, []);
            phone.close();
            mac.close();
        },
    },
    async "a session marked unread stays so until it's opened again, and no device is notified"(ctx, service) {
        const { phone, key } = await told(ctx, service, "Later");
        const mac = viewClient(ctx, "mac", "mac");
        const unread = async () => (await phone.req("sessions.list")).sessions.find((s) => s.key === key).unread === true;
        const badge = async () => (await phone.req("daemon.state")).state.badge;
        await mac.req("presence", { user: { at: key } });
        await service.wait(handled(key));
        assert.equal(await unread(), false);
        const from = service.pushes.length;
        await mac.req("session.mark_unread", { session: key });
        // The app closed it as it was marked: its word that the user left comes after.
        await mac.req("presence", { user: { left: { idle_ms: 0 } } });
        assert.equal(await unread(), true);
        assert.equal(await badge(), 1);
        await sleep(QUIET);
        assert.equal(service.pushes.length, from, "nothing is sent");
        // Marked again, it keeps its time: a notification on its way is known by it.
        const marked = () => sql(ctx, `SELECT at FROM unread_sessions WHERE session = ${key}`);
        const at = marked();
        await mac.req("session.mark_unread", { session: key });
        assert.equal(marked(), at);
        const unknown = await mac.reqRaw("session.mark_unread", { session: key + 1000 });
        assert.match(unknown.error, /no session/);
        phone.close();
        mac.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        ctx.daemon = await startDaemon(ctx);
        const again = viewClient(ctx, "mac", "mac");
        assert.equal((await entryOf(again, key)).unread, true, "after a restart too");
        assert.equal((await again.req("daemon.state")).state.badge, 1);
        await sleep(QUIET);
        assert.equal(service.pushes.length, from, "nothing is sent");
        await again.req("presence", { user: { at: key } });
        assert.ok(!(await entryOf(again, key)).unread, "opened again");
        assert.equal(marked(), "");
        again.close();
    },
    async "a question is told, and opens in the app"(ctx, service) {
        const { phone, key } = await told(ctx, service, "Asks");
        const from = service.pushes.length;
        await send(phone, key, "ask");
        const push = await service.wait(shows(key), from);
        assert.equal(push.body.aps.category, "open");
        assert.deepEqual(push.body.piton.action, { kind: "open" });
        assert.ok(push.body.aps.alert.body.length > 0);
        phone.close();
    },
    async "an approval is approved from its notification, and a late yes does nothing"(ctx, service) {
        const { phone, key, approve, save, unread } = await approving(ctx, service);
        const mac = viewClient(ctx, "mac", "mac");
        await register(mac, "mac", "bb02");
        let from = service.pushes.length;
        const first = approve("Push it?", "git push");
        const push = await service.wait(shows(key), from);
        const { action } = push.body.piton;
        assert.equal(push.body.aps.category, "approve");
        assert.deepEqual(Object.keys(action), ["kind", "question"]);
        assert.equal(push.body.aps.alert.body, "Push it?\nhooks\ngit push");

        // Another waits behind it: it shows once the first is answered, and its own notification stays.
        const second = approve("Tag it?", "git tag v1");
        await sleep(300);
        from = service.pushes.length;
        const yes = (question) => phone.reqRaw("session.approve", { session: key, question });
        assert.ok((await yes(action.question)).ok);
        assert.equal((await first).outcome, "approved");
        const next = await service.wait((p) => shows(key)(p) && p.token === "bb02", from);
        assert.match(next.body.aps.alert.body, /^Tag it\?/);
        const late = await yes(action.question);
        assert.equal(late.ok, false);
        assert.match(late.error, /already answered or expired/);
        await sleep(1000);
        const back = service.pushes.slice(from).filter(handled(key));
        assert.ok(back.every((p) => p.body.piton.at < next.body.piton.at), "the second's isn't taken back");
        assert.equal(await unread(), true);
        assert.deepEqual((await register(phone, "phone", "aa01")).open, [key]);
        assert.ok((await yes(next.body.piton.action.question)).ok);
        assert.equal((await second).outcome, "approved");
        assert.equal(await unread(), false);

        // A save names every file its yes writes.
        from = service.pushes.length;
        const files = ["a.txt", "docs/b.txt"].map((path) => ({ path: join(realpathSync(ctx.ws), path), content: `${path}\n` }));
        const saved = save("Save these?", files);
        const saving = await service.wait(shows(key), from);
        assert.equal(saving.body.aps.alert.body, ["Save these?", ...files.map((f) => f.path)].join("\n"));
        assert.ok((await yes(saving.body.piton.action.question)).ok);
        assert.equal((await saved).outcome, "saved");
        for (const file of files) assert.equal(readFileSync(file.path, "utf8"), file.content);

        // A session that stops takes its question along.
        from = service.pushes.length;
        approve("Never mind?", "git gc").catch(() => {});
        const open = await service.wait(shows(key), from);
        await phone.req("session.stop", { session: key });
        assert.equal((await service.wait(handled(key), from)).body.piton.at, open.body.piton.at);

        // Resumed, it asks the same kind of question again: a yes from an old notification isn't one to it.
        const session = async () => (await phone.req("sessions.list")).sessions.find((s) => s.key === key);
        await until(async () => (await session()).state !== "live", "stopped");
        await phone.req("session.resume", { session: key });
        await until(async () => (await session()).status === "idle", "resumed");
        from = service.pushes.length;
        await send(phone, key, "env");
        await service.wait(shows(key), from);
        from = service.pushes.length;
        const again = (await asPi(phone, key))({
            type: "approve",
            title: "Wipe it?",
            asker: { kind: "agent" },
            subject: { kind: "command", command: "rm -r build" },
        });
        const { question } = (await service.wait(shows(key), from)).body.piton.action;
        for (const old of [action, next.body.piton.action, open.body.piton.action]) assert.equal((await yes(old.question)).ok, false);
        assert.equal((await session()).status, "needs_input", "still open");
        assert.ok((await yes(question)).ok);
        assert.equal((await again).outcome, "approved");
        phone.close();
        mac.close();
    },
    "an approval nobody answers takes its notification back, and the session stays unread": {
        options: { approvals: "2s" },
        async run(ctx, service) {
            const { phone, key, approve, unread } = await approving(ctx, service);
            const from = service.pushes.length;
            const outcome = approve("Push it?", "git push");
            const push = await service.wait(shows(key), from);
            assert.deepEqual((await register(phone, "phone", "aa01")).open, [key]);
            assert.equal((await outcome).outcome, "not_answered");
            const back = await service.wait(handled(key), from);
            assert.equal(back.body.piton.at, push.body.piton.at);
            assert.equal(back.body.piton.badge, 1);
            assert.equal(await unread(), true);
            // A device that missed that push hears it as it connects.
            assert.deepEqual((await register(phone, "phone", "aa01")).open, []);
            const late = await phone.reqRaw("session.approve", { session: key, question: push.body.piton.action.question });
            assert.equal(late.ok, false);
            assert.equal(await unread(), true, "a late yes does nothing");
            await send(phone, key, "hello");
            await service.wait(shows(key), service.pushes.length);
            assert.deepEqual((await register(phone, "phone", "aa01")).open, [key], "the next one stands");
            phone.close();
        },
    },
    "a Mac takes back an approval nobody answered from what it showed itself": {
        options: { push: {}, approvals: "2s" },
        async run(ctx) {
            const mac = viewClient(ctx, "mac", "mac");
            await mac.req("sessions.subscribe");
            const { key, error } = await liveSession(mac, ctx.ws, { title: "Approves", prompt: "env" });
            assert.ok(key, error);
            await until(() => mac.shown[0], "the run's end shown");
            const pi = await asPi(mac, key);
            const outcome = pi({
                type: "approve", title: "Push it?", asker: { kind: "agent" }, subject: { kind: "command", command: "git push" },
            });
            const shown = await until(() => mac.shown.find((n) => n.payload.action.kind === "approve"), "the approval shown");
            assert.deepEqual(mac.handled, []);
            assert.equal((await outcome).outcome, "not_answered");
            const taken = await until(() => mac.handled[0], "taken back");
            const { host, at } = shown.payload;
            assert.deepEqual(taken, { kind: "handled", host, session: key, at });
            const { sessions } = await mac.req("sessions.list");
            assert.equal(sessions.find((s) => s.key === key).unread, true);
            mac.close();
        },
    },
    async "pi exiting by itself is told"(ctx, service) {
        const { phone, key } = await told(ctx, service, "Exits");
        const from = service.pushes.length;
        const pid = Number(/launched pid (\d+)/.exec(ctx.daemon.err())[1]);
        process.kill(pid, "SIGKILL");
        const push = await service.wait(shows(key), from);
        assert.equal(push.body.aps.alert.body, "pi exited");
        phone.close();
    },
    async "stopping a session or a run isn't told"(ctx, service) {
        const { phone, key } = await told(ctx, service, "Stops");
        const from = service.pushes.length;
        await send(phone, key, "slow 400");
        await sleep(500);
        await phone.req("session.abort", { session: key });
        await sleep(QUIET);
        await phone.req("session.stop", { session: key });
        await sleep(QUIET);
        assert.deepEqual(service.pushes.slice(from).filter(shows(key)), []);
        phone.close();
    },
    async "a device Apple no longer knows is forgotten"(ctx, service) {
        service.answers.bb02 = { status: 410, reason: "Unregistered" };
        const tablet = viewClient(ctx, "tablet", "ipad");
        await register(tablet, "tablet", "bb02");
        const { phone, key } = await told(ctx, service, "Gone");
        await service.wait((p) => p.token === "bb02");
        await sleep(200);
        const from = service.pushes.length;
        await send(phone, key, "hello");
        await service.wait(shows(key), from);
        await sleep(300);
        assert.deepEqual(service.pushes.slice(from).filter((p) => p.token === "bb02"), []);
        const bad = await tablet.reqRaw("devices.register", { device: "x", address: address("../etc") });
        assert.equal(bad.ok, false);
        phone.close();
        tablet.close();
    },
};

await runCases(tests, async (test, dir) => {
    const { options, run } = typeof test === "function" ? { run: test } : test;
    const service = await pushService();
    try {
        await withDaemon(setup(dir, service, options), async (ctx) => {
            let late;
            const limit = new Promise((_, reject) => {
                late = setTimeout(() => reject(new Error(`took over ${TEST_LIMIT / 1000} s`)), TEST_LIMIT);
            });
            try {
                await Promise.race([run(ctx, service), limit]);
            } finally {
                clearTimeout(late);
            }
        });
    } finally {
        service.close();
    }
});
