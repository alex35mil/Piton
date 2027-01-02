// End-to-end tests of the `view` protocol (native clients) against real pi with the faux extension.
// Usage (in cli/): cargo build && node tests/e2e/view.mjs, or `mise run cli:test`.
import { execFileSync, spawn } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync, realpathSync } from "node:fs";
import { join, resolve } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

import { runCases, startDaemon, withDaemon } from "./cases.mjs";
import { asParts, boxDraft, liveSession, newSession, piton, pitonArgs, plainOf, projectID, startSession, testEnv, writeConfig } from "./config.mjs";
import { answering, picking, said } from "./questions.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
const rootPackage = join(root, "../pi");
const queueExt = join(rootPackage, "extensions/queue/index.ts");
const skillCommandsExt = join(rootPackage, "extensions/skill-commands/index.ts");
const askExt = join(rootPackage, "extensions/ask/index.ts");
const previewsExt = join(rootPackage, "extensions/previews/index.ts");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// The conversation's messages, without each run's closing line (`run`: "Cooked in 1m 3s").
const messages = (items) => items.filter((i) => i.type !== "run");
// The fonts: overrides of the font tokens for every theme, keyed as TOML dotted keys.
const TEXT_FONT = 'appearance.tokens."font.body.family"';
const CODE_FONT = 'appearance.tokens."font.mono.family"';

/// A live session through the creation route (see `liveSession`); fails the test when it doesn't go live.
async function live(c, project, options) {
    const session = await liveSession(c, project, options);
    assert.equal(session.state, "live", JSON.stringify(session));
    return session;
}

/// Waits for session `key` to be live in the list.
async function waitLive(c, key) {
    for (let i = 0; i < 400; i++) {
        const entry = (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        if (entry?.state === "live") return entry;
        if (entry?.state === "failed") throw new Error(`session ${key} failed: ${entry.message}`);
        await sleep(50);
    }
    throw new Error(`session ${key} never went live`);
}

/// Highlighted code's runs, unpacked: each one's text and the place of its meaning (0 is plain; 1 keyword, 9 string).
function runsOf({ text, runs }) {
    const bytes = Buffer.from(runs ?? "", "base64");
    const out = [];
    let at = 0;
    for (let i = 0; i < bytes.length; i += 3) {
        while (text[at] === "\n") at += 1;
        const length = bytes.readUInt16LE(i);
        out.push([text.slice(at, at + length), bytes[i + 2]]);
        at += length;
    }
    return out;
}

/// A `files` diff's lines as a patch shows them, each after its marker.
function patchOf({ kind, blocks, old, new: made }) {
    assert.equal(kind, "files");
    const [removed, shown] = [old, made].map((side) => side.code.text.split("\n"));
    const take = (from, count, marker) => from.splice(0, count).map((line) => marker + line);
    return blocks.flatMap((block) => {
        switch (block.kind) {
            case "gap": return ["⋯"];
            case "same": return take(shown, block.lines, " ");
            case "changed": return [...take(removed, block.removed, "-"), ...take(shown, block.added, "+")];
            default: throw new Error(`a diff has no block ${block.kind}`);
        }
    });
}

/// The markers of a diff's lines.
const markers = (diff) => patchOf(diff).map((line) => line[0]);

/// The faux model makes the project's titles, so a draft's session gets past its title step.
async function writeTitleModel(ctx) {
    mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
    writeFileSync(join(ctx.ws, ".piton/config.local.toml"), '[sessions.defaults.models]\ntitles = "faux/faux-1"\n');
}

/// A live session whose first prompt ("hi") is answered and settled, watched by `c`: what a test that sends its own
/// messages starts from. Its view holds that first exchange (a user and an assistant item).
async function settled(c, project, options) {
    const { key } = await live(c, project, options);
    await c.req("session.watch", { session: key });
    await c.wait(() => c.model(key).state?.status === "idle" && c.model(key).items.some((i) => i.type === "assistant" && !i.streaming), 20000);
    return key;
}

/// The user's first text part in each message, with the references the client would draw.
const userParts = (c, key) => c.model(key).items.filter((item) => item.type === "user").map((item) => item.content[0]);

async function referencedSession(c, project, title, composed, sent, references) {
    const key = await settled(c, project, { title, prompt: composed });
    await c.wait(() => c.model(key).items.some((item) => item.type === "run"), 20000);
    assert.equal(c.model(key).items.filter((item) => item.type === "run").length, 1);
    assert.deepEqual(userParts(c, key), [{ type: "text", text: sent, references }]);
    const entry = (await c.req("sessions.list")).sessions.find((s) => s.key === key);
    const lines = readFileSync(entry.pi_file, "utf8").trim().split("\n").map((line) => JSON.parse(line));
    const user = lines.find((line) => line.message?.role === "user");
    assert.equal(user.message.content[0].text, sent, "pi has the whole message as text");
    return key;
}

/// Keep a real streaming turn open while the user queues and edits the next message.
async function queueReference(c, key, composed, sent, references) {
    await c.req("session.send", { session: key, message_id: "slow", text: "slow 60" });
    await c.wait(() => c.model(key).items.some((i) => i.type === "assistant" && i.streaming), 20000);
    await c.req("session.send", { session: key, message_id: "queued", text: composed, mode: "follow_up" });
    const queue = () => c.model(key).state?.queue.messages ?? [];
    await c.wait(() => queue().length === 1);
    const [queued] = queue();
    assert.deepEqual([queued.text, queued.references], [sent, references]);
    return queued;
}

async function stopAndWait(c, key) {
    await c.req("sessions.subscribe");
    await c.req("session.stop", { session: key });
    await c.wait((m) => m.type === "sessions" && m.sessions.some((s) => s.key === key && s.state === "stopped"), 20000);
}

/// A fresh client must reconstruct the whole reference from the persisted session, not a live snapshot.
async function checkStoppedReference(ctx, c, key, sent, references) {
    await stopAndWait(c, key);
    const again = viewClient(ctx, "mac");
    await again.req("session.watch", { session: key });
    await again.wait(() => userParts(again, key).length > 0);
    assert.deepEqual(userParts(again, key)[0], { type: "text", text: sent, references });
    again.close();
}

/// `options.roots: false` leaves `roots` out of the config, as for a user who hasn't set any. The daemon's
/// state folder is its socket's, and the sandbox closes it: it's apart from the projects and pi's agent folder, as a
/// sandboxed launch (a title run, a new worker's Git) needs. pi's settings load the faux extension, so a title run (which
/// loads only the model's provider extension) finds the faux model.
function setup(dir, options = {}) {
    // Native apps start sessions only in checkouts under a root.
    const root = join(dir, "Projects");
    const ws = join(root, "ws");
    const agent = join(dir, "agent");
    const state = join(dir, "state");
    execFileSync("git", ["init", "-q", "-b", "main", ws]);
    mkdirSync(join(root, "group", "inner", ".git"), { recursive: true });
    mkdirSync(agent);
    mkdirSync(state);
    writeFileSync(join(agent, "settings.json"), JSON.stringify({ extensions: [ext] }));
    const socket = join(state, "piton.sock");
    const config = writeConfig(dir, {
        host: {
            projects: options.roots === false ? {} : { folders: [root] },
            development: { socket },
            logging: { file: join(dir, "piton.log") },
            ...(options.approvals ? { approvals: { timeout: options.approvals } } : {}),
            // `options.queue` loads the pi package's queue extension: the daemon holds the session's queue.
            pi: { args: ["-e", ext, "-e", askExt, "-e", previewsExt, ...(options.queue ? ["-e", queueExt] : []),
                ...(options.skills ? ["-e", skillCommandsExt] : []),
                ...(options.permissions ? ["-e", join(rootPackage, "extensions/permissions/index.ts")] : []),
                ...(options.overlap ? ["--no-extensions", "-e", join(rootPackage, "extensions/status/index.ts")] : []),
                "--model", "faux/faux-1"] },
            // fnox off: no test resolves the user's secrets (the tracker test's credential lookup stops at the environment).
            integrations: { mise: { enabled: false }, fnox: { enabled: false }, tailscale: { enabled: false } },
        },
    });
    return { dir, root, ws, state, socket, config, env: testEnv({ PI_CODING_AGENT_DIR: agent, PITON_FAUX_TPS: "40", ...(options.overlap ? { PITON_FAUX_OVERLAP: options.overlap } : {}) }) };
}

/// The dialogs `piton attach` in the workspace gets, and its answers to them: what pi.nvim does with a question.
function attachedDialogs(ctx) {
    const child = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.ws, env: ctx.env, stdio: ["pipe", "pipe", "ignore"] });
    const dialogs = [];
    let buf = "";
    child.stdout.on("data", (chunk) => {
        buf += chunk;
        let nl;
        while ((nl = buf.indexOf("\n")) >= 0) {
            const record = buf.slice(0, nl).trim();
            buf = buf.slice(nl + 1);
            if (!record) continue;
            const parsed = JSON.parse(record);
            if (parsed.type === "extension_ui_request" && ["select", "confirm", "input", "editor"].includes(parsed.method)) dialogs.push(parsed);
        }
    });
    return {
        dialogs,
        /// The first dialog that `is`, once it's there.
        async dialog(is, ms = 15000) {
            for (const until = Date.now() + ms; Date.now() < until; await sleep(20)) {
                const found = dialogs.find(is);
                if (found) return found;
            }
            throw new Error(`no such dialog; got ${JSON.stringify(dialogs).slice(0, 600)}`);
        },
        respond: (id, answer) => child.stdin.write(JSON.stringify({ type: "extension_ui_response", id, ...answer }) + "\n"),
        close: () => child.stdin.end(),
    };
}

/// The text of every draft `c` was sent without asking, one by one.
const draftTexts = (c) => c.lines.filter((m) => m.type === "draft" && m.draft).map((m) => plainOf(m.draft.text));

/// A view client on `device` (`mac`, `iphone`, `ipad`): requests with ids, replies, and pushed lines.
function viewClient(ctx, name, device = "mac") {
    const sock = net.connect(ctx.socket);
    const c = { name, lines: [], waiters: [], n: 0 };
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
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: name, device }) + "\n");
    c.wait = (pred, ms = 15000) => {
        const hit = c.lines.find(pred);
        if (hit) return Promise.resolve(hit);
        // Made here, so its stack names the wait that timed out.
        const late = new Error();
        return new Promise((res, rej) => {
            c.waiters.push({ pred, resolve: res });
            setTimeout(() => {
                late.message = `${name}: timeout; last ${JSON.stringify(c.lines.slice(-3)).slice(0, 600)}`;
                rej(late);
            }, ms);
        });
    };
    c.waitNew = (pred, ms) => {
        const from = c.lines.length;
        return c.wait((m) => c.lines.indexOf(m) >= from && pred(m), ms);
    };
    c.req = async (type, args = {}) => {
        const id = `${name}-${++c.n}`;
        sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
        const reply = await c.wait((m) => m.type === "reply" && m.id === id);
        if (!reply.ok) throw new Error(`${type}: ${reply.error}`);
        return reply.data;
    };
    c.reqRaw = async (type, args = {}) => {
        const id = `${name}-${++c.n}`;
        sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
        return c.wait((m) => m.type === "reply" && m.id === id);
    };
    c.close = () => sock.end();
    /// Applies snapshot, catch-up, and change lines for `session` to a local model, like a client would. `from` is a model
    /// carried over from an earlier connection, as a client resuming has.
    c.model = (session, from = { items: [], state: null }) => {
        let items = structuredClone(from.items);
        let state = from.state;
        for (const m of c.lines) {
            if (m.session !== session) continue;
            if (m.type === "snapshot") {
                items = structuredClone(m.items);
                state = m.state;
            } else if (m.type === "catch_up") {
                for (const item of m.items) {
                    const at = items.findIndex((i) => i.id === item.id);
                    if (at >= 0) items[at] = structuredClone(item);
                    else items.push(structuredClone(item));
                }
                state = m.state;
            } else if (m.type === "change") {
                const ch = m.change;
                if (ch.op === "append") items.push(structuredClone(ch.item));
                else if (ch.op === "replace") items = items.map((i) => (i.id === ch.item.id ? structuredClone(ch.item) : i));
                else if (ch.op === "delta") {
                    const item = items.find((i) => i.id === ch.item);
                    const key = ch.field === "text" ? "text" : "thinking";
                    item.content[ch.index][key] = (item.content[ch.index][key] ?? "") + ch.text;
                } else if (ch.op === "state") state = ch.state;
                else if (ch.op === "reset") items = [];
            }
        }
        return { items, state };
    };
    return c;
}

/// One request on the daemon's agent socket (or the faux extension's relay to it, which sends from pi's process).
/// `onSent` gets the open connection, to close it early.
function agentRequest(socket, token, request, onSent) {
    return new Promise((resolve, reject) => {
        const sock = net.connect(socket);
        let buf = "";
        sock.on("data", (chunk) => (buf += chunk));
        sock.on("end", () => {
            try {
                resolve(JSON.parse(buf));
            } catch (e) {
                reject(e);
            }
        });
        sock.on("error", reject);
        sock.write(JSON.stringify({ token, request }) + "\n");
        onSent?.(sock);
    });
}

/// An idle session watched by `c`, with what a test of approvals needs: `approve` sends the request from pi's process.
async function approving(ctx, c) {
    const { key } = await live(c, ctx.ws, { prompt: "env" });
    await c.req("session.watch", { session: key });
    const idle = () => c.wait(() => c.model(key).state?.status === "idle", 20000);
    const env = () => c.model(key).items.find((i) => i.type === "tool" && i.status === "done");
    await c.wait(() => env() && c.model(key).state?.status === "idle", 20000);
    const output = await c.req("session.tool_output", { session: key, call_id: env().call_id });
    const { token, relay } = JSON.parse(output.content[0].text);
    const question = () => c.model(key).state?.question ?? null;
    const shows = async () => {
        await c.wait(() => question());
        return question();
    };
    return {
        key,
        question,
        shows,
        idle,
        approve: (request) => agentRequest(relay, token, { type: "approve", ...request }),
        save: (title, files) => agentRequest(relay, token, { type: "save", title, asker: { kind: "extension" }, files }),
        answer: (asked, kind, more) => c.req("session.answer", { session: key, question: asked.id, answer: answering(asked, kind, more) }),
    };
}

/// What `c` shows of the board or page `about` (`{project}` or `{item}`), as an app puts it together from its lines: its parts by
/// key, and how many lines there were. A change that doesn't follow the one before fails.
function shownWork(c, type, about) {
    const [[name, id]] = Object.entries(about);
    let [parts, revision, lines] = [{}, 0, 0];
    for (const line of c.lines) {
        if (line[name] !== id || ![type, `${type}_change`].includes(line.type)) continue;
        lines += 1;
        if (line.type === type) parts = {};
        else {
            assert.equal(line.revision, revision + 1, "a change is missing");
            for (const key of line.gone) delete parts[key];
        }
        for (const part of line.parts ?? line.set) parts[part.key] = part;
        revision = line.revision;
    }
    return { parts, lines };
}

/// Every piece of what `type` answers, put together.
async function inPieces(c, type, args) {
    let [data, size, pieces] = [Buffer.alloc(0), Infinity, 0];
    while (data.length < size) {
        const piece = await c.req(type, { ...args, from: data.length });
        data = Buffer.concat([data, Buffer.from(piece.data, "base64")]);
        size = piece.size;
        pieces += 1;
    }
    return { data, pieces };
}

const tests = {
    async "boards and pages: everything once, then what changed, in every app"(ctx) {
        const [c, d] = [viewClient(ctx, "mac"), viewClient(ctx, "phone", "iphone")];
        const project = await projectID(c, ctx.ws);
        const change = (by, key, change) => by.req("work.change", { key, change });
        const board = (of) => shownWork(of, "board", { project });
        for (const app of [c, d]) {
            await app.req("board.watch", { project });
            assert.deepEqual(Object.keys(board(app).parts), ["board"], "all of it came before the reply");
        }
        const { choices, locked } = board(c).parts.board;
        assert.deepEqual(choices.priorities, ["Urgent", "High", "Medium", "Low"]);
        assert.equal(locked, undefined);

        const add = { type: "add", project, kind: { type: "task" }, title: "Fix login", state: "todo", priority: 2 };
        const { item } = await change(c, "app-change-1", add);
        // By the time of the reply, the app that asked has it. The other one gets the same.
        const key = `card/${item}`;
        assert.deepEqual([board(c).parts[key].name, board(c).parts[key].priority], ["P-1", { place: 2, name: "High" }]);
        await d.wait(() => board(d).parts[key]);
        assert.deepEqual(board(d).parts, board(c).parts);

        // Sent again, as after a reply that got lost, also once the daemon was started again.
        assert.deepEqual(await change(d, "app-change-1", add), { item });
        const second = await change(c, "app-change-2", { ...add, title: "Second" });
        const lines = board(c).lines;
        await change(c, "app-change-3", { type: "state", item, to: "in_progress" });
        const last = c.lines.filter((line) => line.type === "board_change").at(-1);
        assert.deepEqual(last.set.map((part) => part.key), [key], "only what changed");
        assert.equal(board(c).lines, lines + 1);

        // A page, with a comment and a refused edit.
        await d.req("item.watch", { item });
        const page = () => shownWork(d, "item", { item }).parts;
        assert.equal(page().item.title, "Fix login");
        await change(c, "app-change-4", { type: "text", item, from: "", to: "one" });
        await change(c, "app-change-5", { type: "comment", item, text: "Hi" });
        await d.wait(() => Object.values(page()).some((part) => part.part === "comment" && part.text === "Hi"));
        assert.equal(page().item.text, "one");
        const clash = await change(d, "app-change-6", { type: "text", item, from: "", to: "two" });
        assert.deepEqual(clash.refused, { code: "changed", now: "one", yours: "two" });
        assert.match(clash.message, /changed/);

        // Closed, it gets nothing more; what's still open does.
        await d.req("board.unwatch", { project });
        const before = board(d).lines;
        await change(d, "app-change-7", { type: "place", item: second.item, side: "above", other: item });
        assert.equal(board(d).lines, before);
        const places = board(c).parts;
        assert.ok(places[`card/${second.item}`].place < places[key].place);

        for (const query of ["p1", "P-1", "login fix"]) {
            assert.deepEqual((await c.req("items.search", { query })).items.map((found) => found.id), [item], query);
        }
        assert.match((await c.reqRaw("board.watch", { project: 999 })).error, /no project|no such project/);
        assert.match((await c.reqRaw("item.watch", { item: 999 })).error, /no such item/);
        assert.match((await c.reqRaw("work.change", { key: "x", change: add })).error, /key/);

        // The project moves, with no work changed: what's open says where it is now, as a new app gets it.
        const there = join(ctx.root, "moved");
        execFileSync(piton, pitonArgs(ctx.dir, ["project", "move", ctx.ws, there]), { env: ctx.env, stdio: "pipe" });
        await c.wait(() => board(c).parts.board.project.path === there && board(c).parts.board.locked === undefined);
        await d.wait(() => page().item.project.path === there && page().item.locked === undefined);
        await d.req("board.watch", { project });
        assert.deepEqual(board(d).parts, board(c).parts);

        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        ctx.daemon = await startDaemon(ctx);
        const again = viewClient(ctx, "again");
        assert.deepEqual(await change(again, "app-change-1", add), { item });
        await again.req("board.watch", { project });
        assert.deepEqual(board(again).parts, board(c).parts, "a new app gets what the other one has");
        again.close();
    },

    async "an item's page follows its work folder, and its documents and files are read from it"(ctx) {
        const c = viewClient(ctx, "mac");
        const project = await projectID(c, ctx.ws);
        const add = { type: "add", project, kind: { type: "task" }, title: "Fix login", state: "todo" };
        const { item } = await c.req("work.change", { key: "app-change-1", change: add });
        c.close();
        // Nothing starts work on an item yet, so its attempt is put in by hand.
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        writeFileSync(join(ctx.ws, ".git/info/exclude"), "/.piton/.local\n");
        const folder = join(ctx.ws, ".piton/.local/work/P-1");
        mkdirSync(folder, { recursive: true });
        writeFileSync(join(folder, "plan.md"), "one");
        const design = Buffer.alloc(9 * 1024 * 1024, "design");
        writeFileSync(join(folder, "design.bin"), design);
        execFileSync("sqlite3", [join(ctx.state, "piton.db"), `INSERT INTO attempts (item, project, number, stage, started_at) VALUES (${item}, ${project}, 1, 'planning', 1);
            UPDATE items SET state = 'in_progress' WHERE id = ${item};
            INSERT INTO items (id, project, number, kind, title, state, rank, created_at, updated_at) VALUES (900, ${project}, 2, 'task', 'Closed off', 'in_progress', '5000000009', 1, 1);
            INSERT INTO attempts (item, project, number, stage, started_at) VALUES (900, ${project}, 1, 'planning', 1);
            INSERT INTO trackers (id, project, provider, place, yes, connected_at) VALUES (1, ${project}, 'github', 'github:github.com/acme/app', '{}', 1);
            INSERT INTO tracker_items (id, reference, title) VALUES ('github:acme/app#12', '#12', 'Fix login');
            INSERT INTO remote_items (tracker, project, item, remote_id, finished, read_at) VALUES (1, ${project}, ${item}, 'github:acme/app#12', 0, 1)`]);
        symlinkSync(ctx.root, join(folder, "../P-2"));
        ctx.daemon = await startDaemon(ctx);

        const a = viewClient(ctx, "mac");
        await a.req("item.watch", { item });
        const parts = (kind) => Object.values(shownWork(a, "item", { item }).parts).filter((part) => part.part === kind);
        const plan = () => parts("document")[0];
        await a.wait(() => plan()?.shown === 1 && parts("file").length === 1);
        writeFileSync(join(folder, "plan.md"), "two");
        await a.wait(() => plan().shown === 2);
        const text = async (revision) => (await inPieces(a, "document.text", { document: plan().id, revision })).data.toString();
        assert.deepEqual([await text(1), await text(2)], ["one", "two"]);
        const read = await inPieces(a, "item.file", { content: parts("file")[0].content });
        assert.ok(read.data.equals(design));
        assert.equal(read.pieces, 3);

        // The tracker is disconnected, which changes nothing of the item: what's open goes by its number again, as a new app gets it.
        await a.req("board.watch", { project });
        const open = (app) => [shownWork(app, "board", { project }).parts, shownWork(app, "item", { item }).parts];
        assert.deepEqual([open(a)[0][`card/${item}`].name, parts("item")[0].name], ["#12", "#12"]);
        execFileSync(piton, pitonArgs(ctx.dir, ["tracker", "disconnect"]), { env: ctx.env, cwd: ctx.ws, stdio: "pipe" });
        await a.wait(() => open(a)[0][`card/${item}`].name === "P-1" && parts("item")[0].name === "P-1");
        const fresh = viewClient(ctx, "fresh");
        await fresh.req("board.watch", { project });
        await fresh.req("item.watch", { item });
        assert.deepEqual(open(a), open(fresh));
        fresh.close();

        // An edit that clashes, twice as after a lost reply: one version, one question.
        const attempt = plan().attempt;
        const edit = { type: "edit_document", attempt, path: "plan.md", base: 1, text: "mine" };
        for (let i = 0; i < 2; i++) assert.deepEqual(await a.req("work.change", { key: "app-change-2", change: edit }), { item });
        const [conflict, ...more] = plan().conflicts;
        assert.deepEqual([more, await text(conflict.theirs)], [[], "mine"]);
        const revisions = async () => (await a.req("document.revisions", { document: plan().id })).revisions;
        assert.deepEqual((await revisions()).map((revision) => revision.by.type), ["folder", "folder", "user"]);
        const seen = { id: conflict.id, shown: plan().shown, theirs: conflict.theirs };
        const settle = (key, seen) => a.req("work.change", { key, change: { type: "settle_document", attempt, seen, text: "mine" } });
        assert.equal((await settle("app-change-3", { ...seen, shown: 1 })).refused.code, "other");
        assert.equal(plan().conflicts.length, 1, "it was chosen from an older version");
        assert.deepEqual(await settle("app-change-3", seen), { item });
        assert.equal(plan().conflicts, undefined);
        const written = () => readFileSync(join(folder, "plan.md"), "utf8") === "mine";
        for (let i = 0; i < 200 && !written(); i++) await sleep(50);
        assert.ok(written(), "the file didn't get the choice");

        // Closing the item ends its attempt, so what's in the folder is saved first. When that fails, nothing is closed.
        const close = (key, to) => a.req("work.change", { key, change: { type: "state", item, to } });
        const kept = join(ctx.state, "work-files");
        rmSync(kept, { recursive: true });
        writeFileSync(kept, "no folder");
        writeFileSync(join(folder, "last.bin"), "last");
        const refused = await close("app-change-4", "done");
        assert.equal(refused.refused?.code, "other", JSON.stringify(refused));
        assert.match(refused.message, /files can't be saved/);
        assert.deepEqual([parts("item")[0].state, parts("attempt")[0].stage], ["in_progress", "planning"]);
        rmSync(kept);
        writeFileSync(join(folder, "plan.md"), "the last words");
        // What could never be kept holds nothing up, and the page says so.
        writeFileSync(join(folder, "odd.md"), Buffer.from([0xff, 0xfe]));
        assert.deepEqual(await close("app-change-4", "done"), { item });
        assert.deepEqual([parts("item")[0].state, parts("attempt")[0].stage], ["done", "kept"]);
        assert.equal(await text(plan().shown), "the last words");
        assert.ok(parts("file").some((file) => file.path === "last.bin"));
        assert.deepEqual(parts("attempt")[0].problems.map((problem) => problem.path), ["odd.md"]);

        // A folder Piton doesn't read at all, here a link elsewhere, holds nothing up either: it could never be closed.
        await a.req("item.watch", { item: 900 });
        assert.deepEqual(await a.req("work.change", { key: "app-change-5", change: { type: "state", item: 900, to: "canceled" } }), { item: 900 });
        const closed = Object.values(shownWork(a, "item", { item: 900 }).parts).find((part) => part.part === "attempt");
        assert.deepEqual([closed.stage, closed.problems.length, closed.problems[0].path], ["dropped", 1, undefined]);
        a.close();
    },

    async "a finished item's scratch files are offered, and removed when they're what the user saw"(ctx) {
        const c = viewClient(ctx, "mac");
        const key = (await live(c, ctx.ws, { prompt: "hi" })).key;
        const project = await projectID(c, ctx.ws);
        const add = { type: "add", project, kind: { type: "task" }, title: "Fix login", state: "todo" };
        const { item } = await c.req("work.change", { key: "app-change-1", change: add });
        writeFileSync(join(ctx.ws, ".git/info/exclude"), "/.piton/.local\n");
        const folder = join(ctx.ws, ".piton/.local/work/P-1");
        mkdirSync(join(folder, "scratch/deep"), { recursive: true });
        writeFileSync(join(folder, "plan.md"), "the plan");
        writeFileSync(join(folder, "scratch/one"), "12345");
        writeFileSync(join(folder, "scratch/deep/two"), "678");
        // Nothing starts work on an item yet, so its attempt is put in by hand, with a session that took up the item's issue.
        const sql = (text) => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.state, "piton.db"), text]).toString().trim();
        sql(`INSERT INTO attempts (item, project, number, stage, started_at) VALUES (${item}, ${project}, 1, 'planning', 1);
            UPDATE items SET state = 'in_progress' WHERE id = ${item};
            INSERT INTO trackers (id, project, provider, place, yes, connected_at) VALUES (1, ${project}, 'github', 'github:github.com/acme/app', '{}', 1);
            INSERT INTO tracker_items (id, reference, title) VALUES ('github:acme/app#12', '#12', 'Fix login');
            INSERT INTO remote_items (tracker, project, item, remote_id, finished, read_at) VALUES (1, ${project}, ${item}, 'github:acme/app#12', 0, 1);
            INSERT INTO session_tracker_items (session, position, tracker_item, taken_at) VALUES (${key}, 1, 'github:acme/app#12', 1)`);
        const attempt = Number(sql("SELECT id FROM attempts"));
        const offer = () => c.reqRaw("attempt.scratch", { attempt });
        const remove = (seen) => c.reqRaw("attempt.remove_scratch", { attempt, seen });
        assert.match((await offer()).error, /P-1 isn't finished/);
        assert.deepEqual(await c.req("work.change", { key: "app-change-2", change: { type: "state", item, to: "done" } }), { item });
        assert.match((await offer()).error, /still runs for P-1: stop it first/);
        await stopAndWait(c, key);
        const { scratch } = await c.req("attempt.scratch", { attempt });
        assert.deepEqual([scratch.files, scratch.bytes], [2, 8]);

        // Reopened, then closed with one file more.
        await c.req("work.change", { key: "app-change-3", change: { type: "state", item, to: "todo" } });
        assert.match((await remove(scratch)).error, /P-1 isn't finished/);
        writeFileSync(join(folder, "scratch/three"), "9");
        await c.req("work.change", { key: "app-change-4", change: { type: "state", item, to: "done" } });
        assert.match((await remove(scratch)).error, /changed since you looked/);
        assert.equal(readFileSync(join(folder, "scratch/three"), "utf8"), "9");

        const now = (await c.req("attempt.scratch", { attempt })).scratch;
        for (let i = 0; i < 2; i++) assert.deepEqual(await c.req("attempt.remove_scratch", { attempt, seen: now }), {}, "also when it's sent again");
        assert.deepEqual(readdirSync(folder), ["plan.md"]);
        assert.equal(readFileSync(join(folder, "plan.md"), "utf8"), "the plan");
        assert.deepEqual(await c.req("attempt.scratch", { attempt }), {});
        assert.match((await c.reqRaw("attempt.scratch", { attempt: 999 })).error, /no such attempt/);
        c.close();
    },

    async "protected writes: asked of the user in every client, written by the daemon"(ctx) {
        const c = viewClient(ctx, "mac");
        // The pi gets its token and the socket from the daemon.
        const key = (await live(c, ctx.ws, { prompt: "env" })).key;
        await c.req("session.watch", { session: key });
        await c.wait(() => c.model(key).items.some((i) => i.type === "tool" && i.status === "done") && c.model(key).state?.status === "idle", 20000);
        const tool = c.model(key).items.find((i) => i.type === "tool");
        const { token, socket, relay, childRelay, factVariables } = JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
        assert.equal(socket, join(ctx.state, "agent.sock"));
        assert.match(token, /^[0-9a-f]{64}$/);
        assert.deepEqual(factVariables, [], "facts are asked, not inherited");

        // Facts: pi asks, and so does a process pi started, with pi's token; that process may ask nothing else.
        const facts = await agentRequest(relay, token, { type: "facts" });
        assert.equal(facts.type, "facts");
        assert.equal(facts.runtime, "host");
        assert.equal(facts.global, ctx.config);
        assert.equal(facts.workspace.path, realpathSync(ctx.ws));
        assert.deepEqual(facts.workspace.relation, { kind: "source" });
        // A session at the source is a thread: its facts name its project's chat, whose memory it shares.
        assert.equal(facts.owner.kind, "thread");
        assert.equal(facts.owner.source, realpathSync(ctx.ws));
        assert.equal(typeof facts.owner.chat, "number");
        assert.deepEqual(await agentRequest(childRelay, token, { type: "facts" }), facts);
        assert.deepEqual(facts.reviewers, [{ kind: "follow" }]);
        const reviewers = [{ kind: "fixed", model: { provider: "faux", id: "faux-2" }, thinking: "low" }];
        await c.req("session.set_reviewers", { session: key, reviewers });
        assert.deepEqual((await agentRequest(relay, token, { type: "facts" })).reviewers, reviewers);
        assert.deepEqual((await c.req("sessions.list")).sessions.find(s => s.key === key).reviewers, reviewers);
        // More than a review runs, or none: refused with the reason, and the session keeps its own.
        for (const [list, why] of [[[...reviewers, { kind: "follow" }], /this lists 2: name only one/], [[], /names no reviewer/]]) {
            await assert.rejects(c.req("session.set_reviewers", { session: key, reviewers: list }), why);
            await assert.rejects(c.req("session.choose", { session: key, reviewers: list }), why);
            const target = { ...newSession({ id: 1, host: "h" }), choice: { reviewers: list } };
            await assert.rejects(c.req("session.create", { draft: "several", expected: target }), why);
            await assert.rejects(c.req("session.create", { target, text: "hi" }), why);
        }
        assert.deepEqual((await agentRequest(relay, token, { type: "facts" })).reviewers, reviewers);
        // Gates: the project's defaults at creation, changed by the user only, read live by the agent.
        assert.deepEqual(facts.gates, { plan: false, submit: true, ship: true });
        const gates = { plan: true, submit: false, ship: false };
        await c.req("session.set_gates", { session: key, gates });
        assert.deepEqual((await agentRequest(relay, token, { type: "facts" })).gates, gates);
        assert.deepEqual((await c.req("sessions.list")).sessions.find(s => s.key === key).gates, gates);
        await assert.rejects(c.req("session.set_gates", { session: key, gates: { plan: true } }), "every gate is named");
        const raised = await agentRequest(relay, token, { type: "set_gates", gates: { plan: false, submit: false, ship: false } });
        assert.equal(raised.type, "refused", "the agent can't change its gates");
        assert.deepEqual((await agentRequest(relay, token, { type: "facts" })).gates, gates);
        const childWrite = await agentRequest(childRelay, token, { type: "write", path: join(ctx.ws, ".piton/config.toml"), content: "{}" });
        assert.deepEqual([childWrite.type, childWrite.why, childWrite.caller], ["refused", "not_allowed", "pi_child"]);
        assert.equal((await agentRequest(socket, token, { type: "facts" })).reason, "wrong_process", "not pi's, nor started by it");
        const write = (path, content, as = token) => agentRequest(relay, as, { type: "write", path, content });

        const target = join(ctx.ws, ".piton", "config.toml");
        // pi's token from another process (this test's): refused, whatever it asks.
        const stolen = await agentRequest(socket, token, { type: "write", path: target, content: "{}" });
        assert.deepEqual([stolen.type, stolen.why, stolen.reason], ["refused", "token", "wrong_process"]);
        // A request only the launch helper may send: refused for pi.
        const launched = await agentRequest(relay, token, { type: "launched" });
        assert.deepEqual([launched.type, launched.why, launched.caller], ["refused", "not_allowed", "pi"]);
        // Not this session's, or not protected, or not a request at all: refused without asking.
        const guessed = await write(target, "{}", "guess");
        assert.deepEqual([guessed.type, guessed.reason], ["refused", "unknown_token"]);
        assert.equal((await agentRequest(relay, token, { type: "write", path: target })).why, "invalid");
        const plain = await write(join(ctx.ws, "src.rs"), "x");
        assert.equal(plain.outcome, "refused");

        // The question that shows, and answering it.
        const question = () => c.model(key).state?.question;
        /// The next question that shows, other than `before`.
        const shows = async (before) => {
            await c.wait(() => question() && question().id !== before?.id);
            return question();
        };
        const none = () => c.wait(() => !question());
        const answer = (asked, kind, more) =>
            c.req("session.answer", { session: key, question: asked.id, answer: answering(asked, kind, more) });

        // A protected write waits for the user, typed for the apps and in the shape pi.nvim's diff view opens.
        const editor = attachedDialogs(ctx);
        const pending = write(target, '{"allow":["read"]}\n');
        const asked = await shows();
        assert.equal(c.model(key).state.status, "needs_input");
        assert.match(asked.id, /^piton:write:/);
        assert.equal(asked.class, "approval");
        assert.ok(asked.deadline > Date.now(), "an approval times out");
        const path = realpathSync(ctx.ws) + "/.piton/config.toml";
        const files = [{ path, language: "toml" }];
        assert.deepEqual(asked.subject, { kind: "changes", files });
        assert.ok(!JSON.stringify(asked).includes("toolInput"), "the apps never see pi's format");
        const dialog = await editor.dialog((d) => d.id === asked.id);
        const title = JSON.parse(dialog.title);
        assert.equal(title.toolName, "write");
        assert.equal(title.toolInput.path, path);
        // The current content, so a client that can't read the file shows a diff (null: the file is new).
        assert.equal(title.current, null);
        // The daemon serves its diff highlighted: a new file, every line added.
        const [review] = (await c.req("session.file_review", { session: key, question: asked.id })).files;
        assert.equal(review.language, "toml");
        assert.equal(review.diff.kind, "files");
        assert.deepEqual(review.diff.blocks, [{ kind: "changed", old: 1, removed: 0, new: 1, added: 1 }]);
        assert.ok(runsOf(review.diff.new.code).some(([text, meaning]) => text === '"read"' && meaning === 9), JSON.stringify(review));
        // One at a time: a second write waits its turn instead of being refused, and shows once the first is answered.
        const second = write(target, "{}");
        await c.wait(() => question()?.waiting === 1);
        assert.equal(question().id, asked.id, "the second waits");
        // An answer it doesn't offer is refused, and the question stays.
        const unfit = await c.reqRaw("session.answer", { session: key, question: asked.id, answer: { answer: "session" } });
        assert.match(unfit.error, /doesn't offer `session`/);
        assert.equal(question().id, asked.id);
        // The user approves in the editor with their own version and a note; the daemon writes it, and never tells pi.
        // The second write's question follows.
        editor.respond(dialog.id, { value: JSON.stringify({ result: "AcceptModified", content: '{"allow":[]}\n', notes: [{ note: "n" }] }) });
        const outcome = await pending;
        assert.deepEqual(outcome, { type: "write", outcome: "approved", modified: true, content: '{"allow":[]}\n', notes: [{ note: "n" }] });
        assert.equal(readFileSync(target, "utf8"), '{"allow":[]}\n');
        const next1 = await shows(asked);
        assert.match(next1.id, /^piton:write:/);
        // Its diff is against the file as it is when it's shown: the first write's content.
        const [against] = (await c.req("session.file_review", { session: key, question: next1.id })).files;
        assert.deepEqual(markers(against.diff), ["-", "+"]);
        await answer(next1, "deny");
        assert.equal((await second).outcome, "rejected");
        await none();
        assert.equal(c.model(key).state.status, "idle");

        // An approval takes the place of a dialog of pi's own, which comes back as it was and is answered.
        await c.req("session.send", { session: key, message_id: "a", text: "ask" });
        const byPi = await shows();
        assert.doesNotMatch(byPi.id, /^piton:/);
        assert.equal(byPi.class, "input");
        const ahead = write(target, "ahead");
        const over = await shows(byPi);
        assert.match(over.id, /^piton:write:/);
        assert.equal(over.waiting, 1);
        // Denied with a reason, the agent gets it and the run goes on.
        await answer(over, "deny", { reason: "not now" });
        assert.deepEqual(await ahead, { type: "write", outcome: "rejected", reason: "not now", notes: [] });
        await c.wait(() => question()?.id === byPi.id);
        // Sent again under its id, on the editor's own connection.
        await editor.dialog((d) => d.id === byPi.id && editor.dialogs.filter((sent) => sent.id === d.id).length === 2);
        await c.req("session.answer", { session: key, question: byPi.id, answer: picking(question(), "alpha") });
        await c.wait(() => !question() && c.model(key).state.status === "idle", 20000);
        editor.close();

        // Rejected: nothing written.
        const rejected = write(target, "bad");
        await answer(await shows(), "deny");
        assert.equal((await rejected).outcome, "rejected");
        await none();
        assert.equal(readFileSync(target, "utf8"), '{"allow":[]}\n');

        // A skill isn't protected: the agent writes it itself, and a request for it is refused without asking.
        const skill = join(ctx.ws, ".agents", "skills", "s", "SKILL.md");
        const skillWrite = await write(skill, "x");
        assert.equal(skillWrite.outcome, "refused");
        assert.match(skillWrite.reason, /isn't a protected file/);

        // The agent stops waiting (its tool call was aborted): the dialog closes, and the next request is asked again
        // instead of being refused as "another is waiting".
        const abandoned = net.connect(relay);
        abandoned.write(JSON.stringify({ token, request: { type: "write", path: target, content: "left" } }) + "\n");
        await shows();
        abandoned.destroy();
        await none();
        const next = write(target, "again");
        await answer(await shows(), "deny");
        assert.equal((await next).outcome, "rejected");
        await none();
        assert.equal(readFileSync(target, "utf8"), '{"allow":[]}\n');

        // Deletes and renames: asked like a write, with a question that says what happens; only protected files.
        const change = (request) => agentRequest(relay, token, request);
        const answerChange = async (pending, kind, more) => {
            const asked = await shows();
            await answer(asked, kind, more);
            const outcome = await pending;
            await none();
            return [asked, outcome];
        };
        const old = join(ctx.ws, ".pi", "old.json");
        mkdirSync(join(ctx.ws, ".pi"), { recursive: true });
        writeFileSync(old, "{}");
        const [rename, renamed] = await answerChange(
            change({ type: "rename", from: old, to: join(ctx.ws, ".pi", "extensions", "new.json") }),
            "once",
        );
        assert.match(rename.id, /^piton:rename:/);
        assert.match(said(rename), /old\.json → .*new\.json\n.*runs code in every session/);
        assert.deepEqual(renamed, { type: "rename", outcome: "done" });
        const moved = join(ctx.ws, ".pi", "extensions", "new.json");
        assert.ok(existsSync(moved) && !existsSync(old));
        const [, kept] = await answerChange(change({ type: "delete", path: moved }), "deny", { reason: "in use" });
        assert.deepEqual(kept, { type: "delete", outcome: "denied", reason: "in use" });
        assert.ok(existsSync(moved), "denied: nothing deleted");
        const [remove, deleted] = await answerChange(change({ type: "delete", path: moved }), "once");
        assert.match(remove.id, /^piton:delete:/);
        assert.match(said(remove), /of 2 bytes/);
        assert.deepEqual(deleted, { type: "delete", outcome: "done" });
        assert.ok(!existsSync(moved) && !existsSync(join(ctx.ws, ".pi", "extensions")), "the emptied folder went too");
        const plainDelete = await change({ type: "delete", path: join(ctx.ws, "src.rs") });
        assert.equal(plainDelete.outcome, "refused");
        assert.match(plainDelete.reason, /with bash/);
        assert.equal((await agentRequest(childRelay, token, { type: "delete", path: target })).why, "not_allowed");
        assert.equal(question(), null, "refusals ask nothing");

        // `config_set` from a process pi started (`piton mcp`): keys, never text. The daemon plans the file's new text
        // and asks with the write dialog; approved, it writes it; rejected, nothing changes. A bash call can't send it.
        const config = join(ctx.ws, ".piton", "config.toml");
        writeFileSync(config, "# kept\n[workflows.branches]\nformat = \"identifier-title\"\n");
        const configSet = (changes) =>
            agentRequest(childRelay, token, { type: "config_set", level: "repository", changes });
        const approvedSet = configSet({ "chats.project.timestamps": false });
        const set = await shows();
        assert.equal(set.subject.files[0].path, realpathSync(config));
        const setDiff = patchOf((await c.req("session.file_review", { session: key, question: set.id })).files[0].diff);
        assert.ok(setDiff.some((l) => l.startsWith("+") && l.includes("stamps = false")), JSON.stringify(setDiff));
        assert.ok(!setDiff.some((l) => l.startsWith("-")), "what the file had stays");
        await answer(set, "once");
        assert.deepEqual(await approvedSet, { outcome: "approved", path: realpathSync(config), edited_by_user: false });
        assert.match(readFileSync(config, "utf8"), /stamps = false/);
        const rejectedSet = configSet({ "chats.project.timestamps": true });
        await answer(await shows(set), "deny", { reason: "I read them" });
        assert.deepEqual([(await rejectedSet).outcome, (await rejectedSet).reason], ["rejected", "I read them"]);
        await none();
        assert.match(readFileSync(config, "utf8"), /stamps = false/, "rejected: nothing written");
        assert.equal((await configSet({ "chats.project.timestamps": false })).outcome, "unchanged");
        const invalidSet = await configSet({ "workflows.branches.format": "nope" });
        assert.equal(invalidSet.outcome, "refused");
        assert.equal(question(), null, "an invalid or empty change asks nothing");

        // The session ends: its token stops working.
        await c.req("session.stop", { session: key });
        await sleep(300);
        const ended = await agentRequest(socket, token, { type: "write", path: target, content: "{}" });
        assert.deepEqual([ended.type, ended.reason], ["refused", "unknown_token"]);
        c.close();
    },

    async "approvals: kept for the session, saved as rules, and denied by one rule"(ctx) {
        const c = viewClient(ctx, "mac");
        const { key, approve, question, shows, answer, idle } = await approving(ctx, c);
        const push = {
            title: "Run this command?",
            asker: { kind: "agent", reason: "to publish" },
            subject: { kind: "command", command: "git push origin main" },
            notes: [{ text: "No rule allows this command, so it asks." }],
            session: { key: "push", label: "Allow for this session" },
            always: { commands: ["git push origin main"] },
        };
        // For the session: the one that waits already, and later ones, are approved without asking.
        const [first, second] = [approve(push), approve(push)];
        await c.wait(() => question()?.waiting === 1);
        const asked = question();
        assert.equal(asked.class, "approval");
        assert.match(said(asked), /^Run this command\?\nto publish\n.*git push origin main\nNo rule allows/);
        assert.deepEqual(asked.answers.map((a) => a.answer), ["once", "session", "always", "deny"]);
        await answer(asked, "session");
        for (const outcome of [first, second, approve(push)]) {
            assert.deepEqual(await outcome, { type: "approval", outcome: "approved" });
        }
        await c.wait(() => !question());

        // Always, in a host session too: the rule as the user edited it, in the project's own file.
        const build = approve({ ...push, session: undefined, always: { commands: ["cargo build -q"] } });
        const always = await shows();
        const bad = await c.reqRaw("session.answer", { session: key, question: always.id,
            answer: answering(always, "always", { fields: { rule0: "mcp__github__x" } }) });
        assert.match(bad.error, /mcp\(server, tool\)/, "a rule the extension can't read is refused");
        await answer(always, "always", { fields: { rule0: "bash(cargo *)" } });
        assert.equal((await build).outcome, "approved");
        assert.match(readFileSync(join(ctx.ws, ".piton/config.local.toml"), "utf8"), /\[tools\.permissions\]\nallow = \["bash\(cargo \*\)"\]/);
        await c.wait(() => !question());

        // With no run going on, a denial only refuses the action.
        const text = { title: "Create this?", asker: { kind: "extension" }, subject: { kind: "text", text: "a label" } };
        const alone = approve(text);
        await answer(await shows(), "deny");
        assert.deepEqual(await alone, { type: "approval", outcome: "denied", notes: [] });
        await c.wait(() => !question());

        // During one: with a reason it goes on, without one it stops, and nothing else it asked shows meanwhile.
        await idle();
        await c.req("session.send", { session: key, message_id: "r", text: "slow 400" });
        await c.wait(() => c.model(key).state.status === "working");
        const refused = approve(text);
        await answer(await shows(), "deny", { reason: "use the old one" });
        assert.deepEqual(await refused, { type: "approval", outcome: "denied", reason: "use the old one", notes: [] });
        await sleep(300);
        assert.equal(c.model(key).state.status, "working", "the run goes on");
        // Each comes over a connection of its own: the second is sent once the first shows, so it's the one behind.
        await c.wait(() => !question());
        const stopped = approve(text);
        await shows();
        const behind = approve({ ...text, title: "And this?" });
        await c.wait(() => question()?.waiting === 1);
        const from = c.lines.length;
        await answer(question(), "deny");
        assert.equal((await stopped).outcome, "denied");
        assert.equal((await behind).outcome, "not_answered", "what else the run asked ended with it");
        await c.wait((m) => c.lines.indexOf(m) >= from && m.change?.item?.type === "run" && m.change.item.outcome === "aborted");
        await idle();
        const news = c.lines.slice(from).filter((m) => m.type === "change").map((m) => m.change);
        assert.ok(!news.some((change) => change.state?.question?.title === "And this?"), "and never showed");
        await c.wait(() => !question());

        // The editor: Deny asks why. A change opens as its diff, which the editor writes itself as the user accepts it.
        await idle();
        const editor = attachedDialogs(ctx);
        const inEditor = approve(text);
        const select = await editor.dialog((d) => d.title?.startsWith("Create this?"));
        assert.ok(select.timeout > 0 && select.timeout <= 600_000, `the time left: ${select.timeout}`);
        editor.respond(select.id, { value: "Deny" });
        const why = await editor.dialog((d) => d.method === "input");
        assert.ok(why.timeout > 0);
        editor.respond(why.id, { value: "too early" });
        assert.equal((await inEditor).reason, "too early");
        await c.wait(() => !question());
        const file = join(ctx.ws, "a.txt");
        writeFileSync(file, "old\n");
        const edit = { title: "Edit a.txt?", asker: { kind: "agent" },
            subject: { kind: "change", toolName: "edit", toolInput: { path: file, edits: [{ oldText: "old", newText: "new" }] } } };
        for (const [value, outcome] of [
            ["Accept", { outcome: "approved" }],
            [JSON.stringify({ result: "Accepted" }), { outcome: "applied", notes: [] }],
            [JSON.stringify({ result: "AcceptModified", content: "mine" }), { outcome: "applied", content: "mine", notes: [] }],
            [JSON.stringify({ result: "Rejected", notes: [{ note: "n" }] }), { outcome: "denied", notes: [{ note: "n" }] }],
        ]) {
            const change = approve(edit);
            const review = await shows();
            const [{ diff }] = (await c.req("session.file_review", { session: key, question: review.id })).files;
            assert.deepEqual(markers(diff), ["-", "+"]);
            const dialog = await editor.dialog((d) => d.id === review.id);
            assert.equal(JSON.parse(dialog.title).toolName, "edit");
            assert.ok(dialog.timeout > 0, "a diff left open closes in time, so it can't write the file later");
            editor.respond(dialog.id, { value });
            assert.deepEqual(await change, { type: "approval", ...outcome });
            await c.wait(() => !question());
        }
        editor.close();
        c.close();
    },

    async "several files are saved by one answer, or none is"(ctx) {
        const c = viewClient(ctx, "mac");
        const { key, save, question, shows, answer, idle } = await approving(ctx, c);
        const ws = realpathSync(ctx.ws);
        const at = (path) => join(ws, path);
        const read = (path) => (existsSync(at(path)) ? readFileSync(at(path), "utf8") : null);
        mkdirSync(at(".piton"), { recursive: true });
        writeFileSync(at(".piton/config.local.toml"), "");
        writeFileSync(at(".gitignore"), "target\n");
        const local = { path: at(".piton/config.local.toml"), content: "[workflows.branches]\nusername = \"alex\"\n" };
        const ignore = { path: at(".gitignore"), content: "target\n/.piton/.local\n" };
        const workflow = { path: at(".github/workflows/intake.yml"), content: "on: pull_request\n" };
        const files = [local, ignore, workflow];
        const untouched = () => assert.deepEqual([read(".gitignore"), read(".github/workflows/intake.yml")], ["target\n", null]);

        // Denied: nothing is written. One file it may not write refuses them all, unasked.
        const denied = save("Save this?", files);
        await answer(await shows(), "deny", { reason: "not yet" });
        assert.deepEqual(await denied, { type: "save", outcome: "denied", reason: "not yet" });
        const outside = await save("Save this?", [ignore, { path: join(ctx.dir, "outside"), content: "x" }]);
        assert.equal(outside.outcome, "refused");
        untouched();

        // The question: every file, what it controls, and every diff. One that changes meanwhile stops all of them.
        await c.wait(() => !question());
        const stale = save("Save this?", files);
        const asked = await shows();
        assert.deepEqual([asked.class, asked.title], ["approval", "Save this?"]);
        assert.ok(asked.deadline > Date.now());
        assert.deepEqual(asked.subject.files.map((f) => f.path), files.map((f) => f.path));
        assert.match(asked.subject.files[0].notes[0].text, /loosen the sandbox/);
        const diffs = (await c.req("session.file_review", { session: key, question: asked.id })).files;
        assert.deepEqual(diffs.map((f) => f.path), files.map((f) => f.path));
        assert.deepEqual(diffs.map((f) => markers(f.diff)), [["+", "+"], [" ", "+"], ["+"]]);
        writeFileSync(at(".gitignore"), "theirs\n");
        await answer(asked, "once");
        assert.deepEqual(await stale, { type: "save", outcome: "changed", files: [ignore.path] });
        assert.equal(read(".piton/config.local.toml"), "");
        writeFileSync(at(".gitignore"), "target\n");

        // In the editor: one dialog with every diff, which writes nothing itself.
        await c.wait(() => !question());
        const editor = attachedDialogs(ctx);
        const saved = save("Save this?", files);
        const dialog = await editor.dialog((d) => d.title?.startsWith("Save this?"));
        assert.equal(dialog.method, "select");
        assert.ok(dialog.timeout > 0);
        for (const part of ["loosen the sandbox", "+username = \"alex\"", " target\n+/.piton/.local", "+on: pull_request"]) {
            assert.ok(dialog.title.includes(part), `${part} in ${dialog.title}`);
        }
        untouched();
        editor.respond(dialog.id, { value: "Save" });
        assert.deepEqual(await saved, { type: "save", outcome: "saved", files: files.map((f) => f.path) });
        for (const file of files) assert.equal(readFileSync(file.path, "utf8"), file.content);
        assert.deepEqual(await save("Save this?", files), { type: "save", outcome: "saved", files: [] }, "nothing to ask");
        editor.close();

        // Without a reason, the run stops.
        await idle();
        await c.req("session.send", { session: key, message_id: "r", text: "slow 400" });
        await c.wait(() => c.model(key).state.status === "working");
        const stopped = save("Save this?", [{ ...ignore, content: "other\n" }]);
        await answer(await shows(), "deny");
        assert.deepEqual(await stopped, { type: "save", outcome: "denied" });
        await c.wait(() => c.model(key).items.findLast((i) => i.type === "run")?.outcome === "aborted");
        assert.equal(read(".gitignore"), ignore.content);
        c.close();
    },

    "a permission prompt is an approval: pi's call waits for it, and its result says why it was denied": {
        setup: { permissions: true },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            mkdirSync(join(ctx.ws, ".piton"));
            const config = join(ctx.ws, ".piton/config.local.toml");
            writeFileSync(config, '[tools.permissions]\ndefault_mode = "ask"\nask = ["bash(touch *)"]\n');
            const { key } = await live(c, ctx.ws, { prompt: "hi" });
            await c.req("session.watch", { session: key });
            const question = () => c.model(key).state?.question ?? null;
            const idle = () => c.wait(() => c.model(key).state?.status === "idle", 20000);
            const runs = () => c.model(key).items.filter((i) => i.type === "run");
            /// Asks the faux model for `command`: the question it brings, and answering it to the run's end.
            let ended = 1;
            const asks = async (command) => {
                // Idle is told before the run's closing line.
                await c.wait(() => runs().length === ended);
                await idle();
                ended += 1;
                await c.req("session.send", { session: key, message_id: command, text: `bash ${command}` });
                await c.wait(() => question());
                const asked = question();
                const answer = async (kind, more) => {
                    await c.req("session.answer", { session: key, question: asked.id, answer: answering(asked, kind, more) });
                    await c.wait(() => runs().length === ended, 20000);
                    const tool = c.model(key).items.findLast((i) => i.type === "tool");
                    const output = await c.req("session.tool_output", { session: key, call_id: tool.call_id });
                    return { tool, run: runs().at(-1).outcome, text: output.content.map((part) => part.text).join("") };
                };
                return { asked, answer };
            };

            // Your own rule: named with its file, and no Always, which wouldn't end it.
            const ruled = await asks("touch a.txt");
            assert.equal(ruled.asked.class, "approval");
            assert.deepEqual(ruled.asked.subject, { kind: "command", command: "touch a.txt" });
            assert.ok(said(ruled.asked).includes(`\`bash(touch *)\`, in ${realpathSync(config)}`), said(ruled.asked));
            assert.deepEqual(ruled.asked.answers.map((a) => a.answer), ["once", "session", "deny"]);
            const denied = await ruled.answer("deny", { reason: "use the other file" });
            assert.match(denied.text, /use the other file/);
            assert.equal(denied.run, "done", "the run went on with the reason");
            assert.ok(!existsSync(join(ctx.ws, "a.txt")));
            const silent = await (await asks("touch b.txt")).answer("deny");
            assert.equal(silent.run, "aborted", "without one it stopped");
            assert.ok(!existsSync(join(ctx.ws, "b.txt")));

            // No rule: Always saves one, which the next call runs by.
            const free = await (await asks("echo one")).answer("always");
            assert.match(free.text, /one/);
            assert.match(readFileSync(config, "utf8"), /bash\(echo one \*\)/);
            await idle();
            await c.req("session.send", { session: key, message_id: "again", text: "bash echo one two" });
            const last = () => c.model(key).items.findLast((i) => i.type === "tool");
            await c.wait(() => last()?.kind.command === "echo one two" && last().status === "done", 20000).catch(() => {
                throw new Error(`asked again, or never ran: ${JSON.stringify([question(), last()])}`);
            });
            c.close();
        },
    },

    "approvals: no answer in time isn't a denial": {
        setup: { approvals: "1s" },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            const { key, approve, save, question } = await approving(ctx, c);
            await c.req("session.send", { session: key, message_id: "r", text: "slow 200" });
            await c.wait(() => c.model(key).state.status === "working");
            const outcome = await approve({ title: "Go?", asker: { kind: "agent" }, subject: { kind: "text", text: "x" } });
            assert.equal(outcome.outcome, "not_answered");
            assert.match(outcome.reason, /didn't answer in time/);
            const unsaved = await save("Save?", [{ path: join(ctx.ws, "new.txt"), content: "x" }]);
            assert.equal(unsaved.outcome, "not_answered");
            assert.ok(!existsSync(join(ctx.ws, "new.txt")));
            await c.wait(() => !question() && c.model(key).state.status === "idle", 30000);
            const run = c.model(key).items.findLast((i) => i.type === "run");
            assert.equal(run.outcome, "done", "the run went on to its end");
            c.close();
        },
    },

    "tracker: the creation route's issues say why there are none, and a missing credential is named, never sent": {
        async run(ctx) {
        const c = viewClient(ctx, "mac");
        assert.deepEqual(await c.req("tracker.issues", { project: await projectID(c, ctx.ws), list: "priority" }), { state: "no_tracker", reason: "absent" });
        mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
        const config = join(ctx.ws, ".piton/config.toml");
        writeFileSync(config, "[workflows]\nenabled = false\n");
        assert.deepEqual(await c.req("tracker.search", { project: await projectID(c, ctx.ws), query: "#1" }), { state: "workflows_off", path: config });
        const status = '{ backlog = "Backlog", todo = "Todo", in_progress = "In Progress", in_review = "In Review", done = "Done", canceled = "Canceled" }';
        writeFileSync(
            config,
            `[tracker]\nprovider = "linear"\nmcp_server = "linear"\nteam = "ENG"\nstatuses = { issues = ${status}, projects = ${status} }\n`,
        );
        // The user's own file: a committed `mcp.json` would need the repository's trust first.
        writeFileSync(
            join(ctx.ws, ".piton/mcp.local.json"),
            JSON.stringify({ mcpServers: { linear: { url: "https://mcp.linear.app/mcp", headers: { Authorization: "Bearer ${PITON_E2E_TRACKER_TOKEN}" } } } }),
        );
        const missing = await c.reqRaw("tracker.issues", { project: await projectID(c, ctx.ws), list: "recent" });
        assert.equal(missing.ok, false);
        assert.match(missing.error, /PITON_E2E_TRACKER_TOKEN isn't set/);
        const unknown = await c.reqRaw("tracker.issues", { project: 9999, list: "priority" });
        assert.deepEqual([unknown.ok, unknown.error], [false, "no project 9999"]);
        // An item whose kind can't be read starts nothing. Its prompt given directly leaves no draft and is never
        // listed; the user's own draft for it stays, to send again.
        await c.req("sessions.subscribe");
        const item = { id: "linear:issue:12", reference: "ENG-12", title: "Fix login" };
        const target = newSession(ctx.ws, "source", "host", item);
        const direct = await c.reqRaw("session.create", { target, text: "given directly" });
        assert.equal(direct.ok, false);
        assert.match(direct.error, /can't read ENG-12 from the tracker/);
        const none = await c.req("sessions.list");
        assert.deepEqual([none.sessions, (await c.req("drafts.list")).drafts], [[], []], "a refused direct creation leaves nothing");
        const saved = await c.req("draft.save", { draft: "mine", target, text: "typed by the user", at: 1 });
        const submitted = await c.reqRaw("session.create", { draft: "mine", expected: saved.draft.target });
        assert.equal(submitted.ok, false);
        const kept = await c.req("sessions.list");
        assert.deepEqual([kept.sessions.length, (await c.req("drafts.list")).drafts.map((d) => plainOf(d.text))], [0, ["typed by the user"]]);
        await c.wait((m) => m.type === "draft");
        assert.deepEqual(draftTexts(c), ["typed by the user"], "the direct prompt was never a draft");
        c.close();
        },
    },

    async "a session created directly is first listed as itself, with its item and prompt, never as a draft"(ctx) {
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const item = { id: "github:o/r#12", reference: "#12", title: "Fix login" };
        const { session } = await c.req("session.create", { target: newSession(ctx.ws, "source", "host", item), text: "/task #12 Fix login" });
        const of = (m) => m.sessions.find((s) => s.key === session.key);
        await c.wait((m) => m.type === "sessions" && of(m)?.state === "live" && !of(m).draft, 20000);
        const lists = c.lines.filter((m) => m.type === "sessions");
        const first = of(lists.find(of));
        assert.equal(first.item?.id, item.id);
        assert.equal(first.draft, true, "its prompt is its own draft until it's sent");
        const told = c.lines.filter((m) => m.type === "draft");
        assert.deepEqual([told[0].draft.target, plainOf(told[0].draft.text)], [{ kind: "session", session: session.key }, "/task #12 Fix login"]);
        assert.ok(c.lines.indexOf(told[0]) < c.lines.indexOf(lists.find(of)), "the app has the prompt before the list has the session");
        assert.deepEqual(told.slice(1).map((m) => m.gone), [{ draft: told[0].draft.key, session: session.key }]);
        c.close();
    },

    async "trust: a project is asked about when it's chosen, before any prompt; the answer is for the grants shown"(ctx) {
        const repo = join(ctx.root, "group", "inner");
        mkdirSync(join(repo, ".piton"), { recursive: true });
        writeFileSync(join(repo, ".piton/config.toml"), '[sandbox]\npresets = ["rust"]\n[tools.permissions]\ndeny = ["bash(rm *)"]\n');
        const c = viewClient(ctx, "mac");
        const open = () => c.req("project.open", { project: repo });
        const answer = ({ needed }) => ({ workspace: repo, about: needed.about, source: repo, decision: "trusted", repository: needed.repository, grants: needed.grants });
        const asked = await open();
        assert.equal(asked.state, "trust_needed", "asked before anything else");
        assert.deepEqual(asked.needed.grants, ['sandbox.presets "rust"']);
        assert.deepEqual(asked.needed.added, asked.needed.grants);
        // Creating is refused the same way until it's decided.
        const early = await c.req("session.create", { target: newSession(repo), text: "hi" });
        assert.ok(early.trust_needed && !early.session, "no session before the decision");
        // The grants changed after they were shown: refused, so the user never trusts what they didn't see.
        writeFileSync(join(repo, ".piton/config.toml"), '[sandbox]\npresets = ["rust", "node"]\n');
        const stale = await c.reqRaw("trust.decide", answer(asked));
        assert.equal(stale.ok, false);
        assert.match(stale.error, /changed since you were asked/);
        const again = await open();
        const { trust } = await c.req("trust.decide", answer(again));
        assert.equal(trust.state, "trusted");
        const opened = await open();
        assert.equal(opened.state, "ready", "open once decided");
        // Workflows are on and the project has `.piton/`, but no tracker or forge.
        assert.deepEqual([opened.project.workflows, opened.project.tracker], ["ready", "none"]);
        // A repository with nothing to trust, and no `.piton/`, opens as not set up.
        const plain = await c.req("project.open", { project: ctx.ws });
        assert.deepEqual([plain.state, plain.project.workflows], ["ready", "not_set_up"]);
        assert.deepEqual([plain.project.defaults.checkout.kind, plain.project.defaults.runtime], ["new_worker", "sandbox"]);
        mkdirSync(join(ctx.ws, ".piton"));
        writeFileSync(join(ctx.ws, ".piton/config.local.toml"), '[sessions.defaults]\ncheckout="source"\nruntime="host"\nmodels="team"\n[models.profiles.team]\nmain="faux/faux-2:low"\nreviewer="@main:high"\n');
        const configured = (await c.req("project.open", { project: ctx.ws })).project.defaults;
        assert.deepEqual([configured.checkout.kind, configured.runtime, configured.choice.model, configured.choice.reviewers[0].thinking],
            ["source", "host", "faux/faux-2", "high"]);
        c.close();
    },

    async "start, watch, prompt, stream, settle"(ctx) {
        const c = viewClient(ctx, "phone");
        await c.req("sessions.subscribe");
        const key = (await live(c, ctx.ws, { title: "Streaming" })).key;
        await c.wait((m) => m.type === "sessions" && m.sessions.some((s) => s.key === key));
        await c.req("session.watch", { session: key });
        await c.wait((m) => m.type === "snapshot" && m.session === key);
        await c.wait(() => c.model(key).state?.status === "idle" && c.model(key).items.length >= 2, 20000);
        const before = c.lines.length;
        await c.req("session.send", { session: key, message_id: "m1", text: "slow 30" });
        await c.waitNew((m) => m.type === "change" && m.change.op === "delta");
        // Settled after this run's deltas: four messages, the last one done streaming.
        await c.wait(() => {
            const items = messages(c.model(key).items);
            return items.length === 4 && items[3].streaming === false && c.lines.slice(before).some((l) => l.change?.op === "delta");
        }, 20000);
        const { state } = c.model(key);
        const items = messages(c.model(key).items);
        const kinds = items.map((i) => i.type);
        assert.deepEqual(kinds, ["user", "assistant", "user", "assistant"]);
        assert.equal(items[3].streaming, false);
        assert.match(items[3].content[0].text, /^word0 word1 .* word29$/);
        // The session's title names pi's session from its launch.
        assert.equal(state.title, "Streaming");
        const list = await c.wait((m) => m.type === "sessions" && m.sessions.some((s) => s.key === key && s.title === "Streaming" && s.state === "live"));
        assert.ok(list);
        c.close();
    },

    async "the session's widgets: a watched live session gets context lines, after a daemon restart too"(ctx) {
        let c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const key = await settled(c, ctx.ws);
        await c.req("session.watch", { session: key });
        const first = await c.wait((m) => m.type === "context" && m.session === key, 20000);
        assert.ok(first.context.environment, "every context has its environment");
        assert.deepEqual(first.context.environment.clients, [{ kind: "app", device: "mac", name: "mac" }]);
        // The daemon restarts: the session resumes; a new watcher (the app reconnecting) gets its context again.
        c.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        ctx.daemon = await startDaemon(ctx);
        c = viewClient(ctx, "mac");
        // Watched as soon as it's live, while its view still rebuilds from pi's entries (what an app reconnecting after
        // the restart does): its context comes after its snapshot, with pi's stats, without waiting for a new run.
        for (let i = 0; i < 400; i++) {
            const s = (await c.req("sessions.list")).sessions.find((s) => s.key === key);
            if (s?.state === "live") break;
            await sleep(20);
        }
        await c.req("session.watch", { session: key });
        const snapshot = await c.wait((m) => m.type === "snapshot" && m.session === key, 20000);
        const withStats = await c.wait((m) => m.type === "context" && m.session === key && m.context.context, 20000);
        assert.ok(c.lines.indexOf(withStats) > c.lines.indexOf(snapshot), "after the snapshot");
        assert.ok(withStats.context.context.window > 0, JSON.stringify(withStats.context));
        c.close();
    },

    async "MCP servers: pi's report shows in the context, and an action reaches pi"(ctx) {
        const c = viewClient(ctx, "mac");
        const key = (await live(c, ctx.ws, { prompt: "env" })).key;
        await c.req("session.watch", { session: key });
        await c.wait(() => c.model(key).items.some((i) => i.type === "tool" && i.status === "done") && c.model(key).state?.status === "idle", 20000);
        const tool = c.model(key).items.find((i) => i.type === "tool");
        const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
        const act = (server, action) => c.reqRaw("session.mcp_server", { session: key, server, action });
        assert.match((await act("chat", "sign_in")).error, /no MCP server named chat/, "none was reported");

        const servers = [
            { name: "tools", file: "/f/mcp.json", state: { kind: "connected", tools: 3 } },
            { name: "chat", state: { kind: "needs_sign_in" } },
        ];
        assert.equal((await agentRequest(relay, token, { type: "mcp_servers", servers })).type, "ok");
        const shown = await c.wait((m) => m.type === "context" && m.session === key && m.context.environment.mcp.length === 2, 10000);
        assert.deepEqual(shown.context.environment.mcp, [
            { name: "chat", state: { kind: "needs_sign_in", by_provider: false } },
            { name: "tools", file: "/f/mcp.json", state: { kind: "connected", tools: 3 } },
        ]);
        await c.wait(() => c.model(key).items.some((i) => i.type === "notice" && i.text.includes("chat")), 10000);

        assert.equal((await act("chat", "sign_in")).ok, true);
        const question = () => c.model(key).state?.question;
        await c.wait(() => question(), 10000);
        // A page on the title's last line is the question's link.
        assert.equal(question().title, "Waiting: sign_in chat");
        assert.equal(question().link, "https://example.invalid/start");
        // The command added no message, and a prompt goes through while its question waits.
        const users = c.model(key).items.filter((i) => i.type === "user").length;
        await c.req("session.send", { session: key, message_id: "during", text: "hello" });
        await c.wait(() => c.model(key).items.filter((i) => i.type === "user").length === users + 1, 20000);
        await c.req("session.answer", { session: key, question: question().id, answer: answering(question(), "dismiss") });
        await c.wait(() => !question(), 10000);
        assert.equal((await act("other", "turn_off")).ok, false);
        assert.equal((await act("chat", "remove")).ok, false);
        c.close();
    },

    async "the widgets follow the checkout's Git: a commit shows its diff without a settled run; no diff, no Diff widget"(ctx) {
        // A real repository with an origin: the diff is measured against `origin/main`.
        const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { stdio: "pipe" }).toString().trim();
        const origin = join(ctx.dir, "origin.git");
        const repo = join(ctx.root, "repo");
        execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
        mkdirSync(repo);
        git(repo, "init", "-q", "-b", "main");
        git(repo, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
        git(repo, "remote", "add", "origin", origin);
        git(repo, "push", "-q", "-u", "origin", "main");
        git(repo, "remote", "set-head", "origin", "main");
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const key = await settled(c, repo);
        const contexts = () => c.lines.filter((m) => m.type === "context" && m.session === key);
        await c.wait(() => contexts().length > 0, 20000);
        // Nothing would ship on `main` against `origin/main`: no diff, so no Diff widget (and no `main → main` either).
        await sleep(2500);
        const clean = contexts().at(-1).context;
        assert.equal(clean.diff, undefined, JSON.stringify(clean));
        // A commit, with no prompt and no settled run: the watch reads the facts again and the Diff widget appears.
        writeFileSync(join(repo, "a.txt"), "one\ntwo\n");
        git(repo, "add", "a.txt");
        git(repo, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "a");
        const changed = await c.wait((m) => m.type === "context" && m.session === key && m.context.diff?.files === 1, 10000);
        assert.equal(changed.context.diff.added, 2);
        // The daemon's own reads don't set the watch off again: the context stops changing.
        const settledCount = contexts().length;
        await sleep(5000);
        assert.equal(contexts().length, settledCount, "no read loop");
        c.close();
    },

    async "tools and questions; answering from the view"(ctx) {
        const c = viewClient(ctx, "phone");
        const key = await settled(c, ctx.ws);
        await c.req("session.send", { session: key, message_id: "m1", text: "ask" });
        const st = await c.wait((m) => m.type === "change" && m.change.op === "state" && m.change.state.question);
        assert.equal(st.change.state.status, "needs_input");
        const { question } = st.change.state;
        assert.deepEqual([question.class, question.title, question.asker.kind], ["input", "Pick one", "extension"]);
        assert.deepEqual(question.fields[0].options.map((o) => o.label), ["alpha", "beta"]);
        // An ordinary select is about no file's change: its diff is refused.
        assert.equal(question.subject, undefined);
        const notReview = await c.reqRaw("session.file_review", { session: key, question: question.id });
        assert.equal(notReview.ok, false);
        assert.match(notReview.error, /about a file's change/);
        // Code is highlighted by its name, and comes back plain without one it knows.
        const code = await c.req("code.highlight", { language: "rs", code: "fn x() {}\n" });
        assert.equal(code.language, "rust");
        assert.equal(code.text, "fn x() {}\n");
        assert.deepEqual(runsOf(code)[0], ["fn", 1]);
        const plain = await c.req("code.highlight", { language: "haskell", code: "main = 1" });
        assert.deepEqual(plain, { text: "main = 1\n" });
        await c.req("session.answer", { session: key, question: question.id, answer: picking(question, "beta") });
        const late = await c.reqRaw("session.answer", { session: key, question: question.id, answer: picking(question, "alpha") });
        assert.equal(late.ok, false, "a second answer is refused");
        await c.wait(() => c.model(key).state.status === "idle" && !c.model(key).state.question, 20000);
        await sleep(300);
        const { items } = c.model(key);
        const tool = items.find((i) => i.type === "tool");
        assert.equal(tool.name, "faux_ask");
        assert.equal(tool.status, "done");
        assert.equal(tool.preview, "picked beta");
        const owner = items.find((i) => i.id === tool.message);
        assert.equal(owner.type, "assistant", "tool links to its assistant message");
        const out = await c.req("session.tool_output", { session: key, call_id: tool.call_id });
        assert.equal(out.content[0].text, "picked beta");
        c.close();
    },

    async "an abort closes the run's questions, whoever asked them, and the run ends"(ctx) {
        const c = viewClient(ctx, "mac");
        const key = await settled(c, ctx.ws);
        const question = () => c.model(key).state.question;
        const shows = (title) => c.wait(() => question()?.title === title);
        // One question, two at once (one shows, one waits), and one that's followed by another: the tool ignores the
        // abort.
        for (const [text, waiting] of [["ask", 0], ["ask twice", 1], ["ask again", 0]]) {
            await c.req("session.send", { session: key, message_id: `m-${text}`, text });
            await c.wait(() => question()?.waiting === waiting);
            const closed = c.waitNew((m) => m.type === "change" && m.change.op === "state" && m.change.state.status === "idle", 5000);
            await c.req("session.abort", { session: key });
            await closed;
            assert.equal(question(), null, text);
        }
        // A command's question asked during the run isn't the run's: it stays, through the run's end too.
        await c.req("session.send", { session: key, message_id: "m-env", text: "env" });
        const env = () => c.model(key).items.find((i) => i.type === "tool" && i.name === "faux_env" && i.status === "done");
        await c.wait(() => env() && c.model(key).state.status === "idle");
        const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: key, call_id: env().call_id })).content[0].text);
        const servers = [{ name: "chat", state: { kind: "needs_sign_in" } }];
        assert.equal((await agentRequest(relay, token, { type: "mcp_servers", servers })).type, "ok");
        await c.req("session.send", { session: key, message_id: "m-beside", text: "ask" });
        await shows("Pick one");
        await c.req("session.mcp_server", { session: key, server: "chat", action: "sign_in" });
        await c.wait(() => question()?.waiting === 1);
        await c.req("session.abort", { session: key });
        await shows("Waiting: sign_in chat");
        const signIn = question();
        await c.req("session.send", { session: key, message_id: "m-after", text: "after" });
        await c.wait(() => /echo: after/.test(JSON.stringify(c.model(key).items)));
        assert.equal(question()?.id, signIn.id);
        const typed = answering(signIn, "send", { fields: { [signIn.fields[0].id]: "http://127.0.0.1/" } });
        await c.req("session.answer", { session: key, question: signIn.id, answer: typed });
        await c.wait(() => !question());

        // Pushed aside by an approval: the run's dialog is cancelled all the same, and the run ends.
        await c.wait(() => c.model(key).state.status === "idle");
        await c.req("session.send", { session: key, message_id: "m-aside", text: "ask" });
        await shows("Pick one");
        const writing = agentRequest(relay, token, { type: "write", path: join(ctx.ws, ".piton/config.toml"), content: "{}" });
        await shows("Write `config.toml`?");
        const settledRun = c.waitNew((m) => m.type === "change" && m.change.op === "state" && m.change.state.status === "idle", 5000);
        await c.req("session.abort", { session: key });
        await settledRun;
        assert.equal((await writing).outcome, "refused", "the approval ended with the run");
        assert.equal(question(), null);

        // What the run asks while a command waits for its own question is still the run's.
        await c.wait(() => c.model(key).state.status === "idle");
        await c.req("session.send", { session: key, message_id: "m-both", text: "ask again" });
        await shows("First");
        const command = c.req("session.mcp_server", { session: key, server: "chat", action: "reconnect" });
        await c.wait(() => question()?.waiting === 1);
        await c.req("session.answer", { session: key, question: question().id, answer: picking(question(), "alpha") });
        // The command's was asked before the run's second, which waits behind it.
        await c.wait(() => question()?.title === "Waiting: reconnect chat" && question().waiting === 1);
        const waiting = question();
        const ended = c.waitNew((m) => m.type === "change" && m.change.op === "state" && m.change.state.question?.waiting === 0, 5000);
        await c.req("session.abort", { session: key });
        assert.equal((await ended).change.state.question.id, waiting.id, "only the run's was cancelled");
        const done = answering(waiting, "send", { fields: { [waiting.fields[0].id]: "done" } });
        await c.req("session.answer", { session: key, question: waiting.id, answer: done });
        await command;
        await c.wait(() => !question());
        c.close();
    },
    async "a form: asked by the agent's tool and by an extension, answered in the app or pi's dialogs, or not at all"(ctx) {
        const c = viewClient(ctx, "mac");
        const key = (await live(c, ctx.ws, { prompt: "env" })).key;
        await c.req("session.watch", { session: key });
        const tool = (name) => c.model(key).items.findLast((i) => i.type === "tool" && i.name === name && i.status === "done");
        const idle = () => c.wait(() => c.model(key).state?.status === "idle", 20000);
        const output = async (name) => (await c.req("session.tool_output", { session: key, call_id: tool(name).call_id })).content[0].text;
        await c.wait(() => tool("faux_env"), 20000);
        await idle();
        const { token, relay, childRelay } = JSON.parse(await output("faux_env"));
        const question = () => c.model(key).state?.question;
        const shows = (title) => c.wait(() => question()?.title === title);
        const answer = (kind, more) => c.req("session.answer", { session: key, question: question().id, answer: answering(question(), kind, more) });
        const ask = (form, onSent, owner = "run") => agentRequest(relay, token, { type: "form", owner, form: { asker: "extension", ...form } }, onSent);

        // The agent's tool: the run waits, and the typed answer is its result.
        const asks = {
            question: "Which first?",
            explanation: "Both are unblocked.",
            fields: [{ kind: "choice", id: "task", options: [{ label: "Parser", description: "The rest needs it." }, { label: "CLI" }], recommended: "Parser" }],
        };
        const editor = attachedDialogs(ctx);
        await c.req("session.send", { session: key, message_id: "m-form", text: `form ${JSON.stringify(asks)}` });
        await shows("Which first?");
        assert.equal(c.model(key).state.status, "needs_input");
        const asked = question();
        assert.deepEqual([asked.class, asked.asker, asked.deadline], ["input", { kind: "agent", reason: "Both are unblocked." }, undefined]);
        assert.deepEqual(asked.answers.map((a) => a.answer), ["send", "dismiss"]);
        const dialog = await editor.dialog((d) => d.id === asked.id);
        assert.match(dialog.title, /Parser \(recommended\): The rest needs it\./);
        // An approval goes ahead of it, and it comes back as it was.
        const writing = agentRequest(relay, token, { type: "write", path: join(ctx.ws, ".piton/config.toml"), content: "{}" });
        await shows("Write `config.toml`?");
        await answer("deny", { reason: "not now" });
        assert.equal((await writing).outcome, "rejected");
        await shows("Which first?");
        assert.equal(question().id, asked.id);
        await answer("send", { fields: { task: { own: "Docs" } } });
        await c.wait(() => tool("ask"));
        assert.equal(await output("ask"), '{"task":{"own":"Docs"}}');
        await idle();

        // An extension's, answered through pi's dialogs, one field at a time.
        const filled = ask({ title: "Sign in", link: "https://a.example/x", fields: [
            { id: "where", kind: "choice", options: [{ id: "new", label: "New", reveals: { fields: [{ id: "name", kind: "text" }] } }] },
        ] });
        const where = await editor.dialog((d) => d.title.startsWith("Sign in"));
        assert.match(where.title, /https:\/\/a\.example\/x$/);
        assert.equal(question().link, "https://a.example/x");
        editor.respond(where.id, { value: "New" });
        const name = await editor.dialog((d) => d.title.startsWith("Sign in") && d.method === "input");
        editor.respond(name.id, { value: "Piton" });
        assert.deepEqual(await filled, { type: "answered", fields: { where: { option: "new" }, name: "Piton" } });

        // Skipped; and one that can't be answered is refused without showing.
        const skipped = ask({ title: "Go on?", dismiss: "Later" });
        await shows("Go on?");
        await answer("dismiss");
        assert.deepEqual(await skipped, { type: "skipped" });
        const refused = await ask({ title: "Pick", fields: [{ id: "f", kind: "choice", options: [] }] });
        assert.equal(refused.type, "form_refused");
        assert.match(refused.message, /`f` has nothing to choose from/);
        const child = await agentRequest(childRelay, token, { type: "form", owner: "run", form: { title: "x", asker: "agent" } });
        assert.deepEqual([child.type, child.why], ["refused", "not_allowed"]);

        // Whoever asked stops waiting (a sign-in the browser completed): it leaves.
        let connection;
        ask({ title: "Withdrawn" }, (sock) => (connection = sock), "command").catch(() => {});
        await shows("Withdrawn");
        connection.destroy();
        await c.wait(() => !question());
        editor.close();
        c.close();
    },

    async "cancelling a run closes its form, and the ones it still asks; a command's stays"(ctx) {
        const c = viewClient(ctx, "mac");
        const key = (await live(c, ctx.ws, { prompt: "env" })).key;
        await c.req("session.watch", { session: key });
        const env = () => c.model(key).items.find((i) => i.type === "tool" && i.name === "faux_env" && i.status === "done");
        const idle = () => c.wait(() => c.model(key).state?.status === "idle", 20000);
        await c.wait(() => env(), 20000);
        await idle();
        const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: key, call_id: env().call_id })).content[0].text);
        const question = () => c.model(key).state?.question;
        const ask = (title, owner) => agentRequest(relay, token, { type: "form", owner, form: { title, asker: "extension" } });

        // The agent's own tool.
        const asks = { question: "Which first?", fields: [{ kind: "text", id: "task" }] };
        await c.req("session.send", { session: key, message_id: "m-tool", text: `form ${JSON.stringify(asks)}` });
        await c.wait(() => question()?.title === "Which first?");
        await c.req("session.abort", { session: key });
        await idle();
        assert.equal(question(), null);

        // Code that doesn't hear the cancel: the tool keeps trying to write into a folder that isn't there.
        const folder = join(ctx.ws, "later");
        await c.req("session.send", { session: key, message_id: "m-write", text: `write ${join(folder, "x")}` });
        await c.wait(() => c.model(key).items.some((i) => i.type === "tool" && i.name === "faux_write"));
        const runs = ask("The run's", "run");
        await c.wait(() => question()?.title === "The run's");
        const commands = ask("The command's", "command");
        await c.wait(() => question()?.waiting === 1);
        // Answered once the run ended, which the tool holds up.
        const aborted = c.req("session.abort", { session: key });
        assert.deepEqual(await runs, { type: "closed" });
        await c.wait(() => question()?.title === "The command's");
        assert.deepEqual(await ask("Too late", "run"), { type: "closed" });
        assert.ok(!c.lines.some((l) => l.change?.state?.question?.title === "Too late"), "it never showed");
        mkdirSync(folder);
        await aborted;
        // The run ends, and another answers: the command's is still there.
        await c.req("session.send", { session: key, message_id: "m-after", text: "after" });
        await c.wait(() => /echo: after/.test(JSON.stringify(c.model(key).items)), 20000);
        assert.equal(question()?.title, "The command's");
        await c.req("session.answer", { session: key, question: question().id, answer: answering(question(), "send") });
        assert.deepEqual(await commands, { type: "answered", fields: {} });
        await c.wait(() => !question());
        c.close();
    },

    async "an edit call carries its kind, and session.tool_diff returns its diff"(ctx) {
        const c = viewClient(ctx, "phone");
        const key = await settled(c, ctx.ws);
        writeFileSync(join(ctx.ws, "a.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n");
        await c.req("session.send", { session: key, message_id: "m1", text: "edit a.rs|fn b() {}|fn bb() {}" });
        await c.wait((m) => m.type === "change" && m.change.op === "state" && m.change.state.status === "idle" && c.model(key).items.some((i) => i.type === "tool" && i.status === "done"), 20000);
        const tool = c.model(key).items.find((i) => i.type === "tool");
        assert.deepEqual(tool.kind, { type: "edit", path: "a.rs" });
        assert.equal(tool.args, undefined, "pi's arguments stay in the core");
        // Made already: taken back out of the file, with its own line numbers.
        const diff = await c.req("session.tool_diff", { session: key, call_id: tool.call_id });
        assert.equal(diff.language, "rust");
        assert.equal(diff.diff.kind, "files");
        const changed = diff.diff.blocks.filter((b) => b.kind === "changed");
        assert.deepEqual(changed, [{ kind: "changed", old: 2, removed: 1, new: 2, added: 1 }]);
        const unknown = await c.reqRaw("session.tool_diff", { session: key, call_id: "nope" });
        assert.equal(unknown.ok, false);
        assert.match(unknown.error, /isn't an edit or a write/);
        c.close();
    },

    "a file referenced in a message: the agent gets its path, the conversation and an edited queue entry the reference": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "phone");
            mkdirSync(join(ctx.ws, "src/auth"), { recursive: true });
            writeFileSync(join(ctx.ws, "src/auth/login.rs"), "");
            // Before a session runs there, its files are the source's.
            const { files } = await c.req("files.list", { target: newSession(ctx.ws) });
            assert.ok(files.includes("src/auth/login.rs"));
            const reference = { kind: "file", path: "src/auth/login.rs" };
            const composed = [{ text: "Fix " }, { reference }];
            const written = "[file: src/auth/login.rs]";
            const sent = `Fix ${written}`;
            const references = [{ written, reference }];

            const key = await referencedSession(c, ctx.ws, "refs", composed, sent, references);
            const users = () => userParts(c, key);

            // A draft keeps it, and so does a queued message opened in the box that had the draft.
            const box = { kind: "session", session: key };
            const saved = await c.req("draft.save", { draft: "box-refs", target: box, text: composed, at: Date.now() });
            assert.deepEqual(saved.draft.text, composed);
            const queued = await queueReference(c, key, composed, sent, references);
            await c.req("draft.save", { draft: "box-refs", target: box, text: composed, at: Date.now() });
            const opened = await c.req("queue.edit", { session: key, message: queued.id, draft: "box-refs" });
            assert.deepEqual(opened.draft.text, composed);
            const edited = await c.req("session.send", { session: key, message_id: "r-edit", text: [{ reference }, { text: " first" }] });
            assert.deepEqual(edited.draft.text, composed, "the box gets back what it had");
            await c.wait(() => users().length === 3, 20000);
            assert.deepEqual(users()[2], { type: "text", text: `${written} first`, references });

            // Read back from pi's file.
            await checkStoppedReference(ctx, c, key, sent, references);
            c.close();
        },
    },

    "a session referenced in a message: the agent gets its address, and a deleted one is found nowhere": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "phone");
            const other = await settled(c, ctx.ws);
            await c.req("session.rename", { session: other, title: "Fix login" });
            const key = await settled(c, ctx.ws);
            const addresses = async (place) => (await c.req("agents.list", place)).agents.map((a) => a.address);
            const agent = { kind: "session", session: other };
            const own = { kind: "session", session: key };
            const listed = (await c.req("agents.list", { session: key })).agents.find((a) => a.address.session === other);
            assert.deepEqual([listed.name, listed.kind], ["Fix login", "thread"]);
            assert.ok(!(await addresses({ session: key })).some((a) => a.session === key), "not the box's own");
            const offered = await addresses({ target: newSession(ctx.ws) });
            for (const address of [agent, own]) assert.ok(offered.some((a) => a.session === address.session));
            const chat = offered.find((a) => a.kind === "chat");
            assert.ok(!(await addresses({ chat: chat.chat })).some((a) => a.chat === chat.chat));

            const reference = { kind: "agent", agent, name: listed.name };
            const composed = [{ text: "Ask " }, { reference }];
            const written = `[agent: Fix login, session:${other}]`;
            const references = [{ written, reference }];
            const saved = await c.req("draft.save", { draft: "box-agents", target: own, text: composed, at: Date.now() });
            assert.deepEqual(saved.draft.text, composed);
            const queued = await queueReference(c, key, composed, `Ask ${written}`, references);
            const opened = await c.req("queue.edit", { session: key, message: queued.id, draft: "box-agents" });
            assert.deepEqual(opened.draft.text, composed);
            await c.req("session.send", { session: key, message_id: "a-edit", text: [...composed, { text: " now" }] });
            await c.wait(() => userParts(c, key).length === 3, 20000);
            assert.deepEqual(userParts(c, key)[2], { type: "text", text: `Ask ${written} now`, references });

            assert.deepEqual((await c.req("agent.find", { agent })).found.place, { kind: "session" });
            await stopAndWait(c, other);
            await c.req("session.delete", { session: other });
            assert.equal((await c.req("agent.find", { agent })).found, null);
            assert.ok(!(await addresses({ session: key })).some((a) => a.session === other));
            c.close();
        },
    },

    "a long paste: the agent gets it whole, and the conversation, an edited queue entry, and pi's file have it as one block": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "phone");
            // It has a fence, a pasted block, and a file reference of its own.
            const text = 'export function open(path: string): string {\n    return read(path)\n}\n// ```text pasted\n// [file: a.rs]\n// ```\n';
            const content = { kind: "code", language: "typescript" };
            const block = "````typescript pasted\n" + text + "\n````";
            const sent = "Why?\n" + block + "\nThanks";
            const references = [{ written: block, reference: { kind: "paste", text, content } }];
            const composed = [{ text: "Why?" }, { reference: { kind: "paste", text } }, { text: "Thanks" }];

            const key = await referencedSession(c, ctx.ws, "pastes", composed, sent, references);
            const users = () => userParts(c, key);

            const box = { kind: "session", session: key };
            const saved = await c.req("draft.save", { draft: "box-paste", target: box, text: composed, at: Date.now() });
            assert.deepEqual(saved.draft.text, [{ text: "Why?" }, { reference: { kind: "paste", text, content } }, { text: "Thanks" }]);
            const over = [{ reference: { kind: "paste", text: "a".repeat(256 * 1024) } }];
            const refused = await c.reqRaw("draft.save", { draft: "box-paste", target: box, text: over, at: Date.now() });
            assert.equal(refused.ok, false, "the limit counts it");

            const queued = await queueReference(c, key, composed, sent, references);
            const opened = await c.req("queue.edit", { session: key, message: queued.id, draft: "box-paste" });
            assert.deepEqual(opened.draft.text, [{ text: "Why?\n" }, { reference: { kind: "paste", text, content } }, { text: "\nThanks" }]);
            await c.req("session.send", { session: key, message_id: "p-edit", text: opened.draft.text });
            await c.wait(() => users().length === 3, 20000);
            assert.deepEqual(users()[2], { type: "text", text: sent, references });

            await checkStoppedReference(ctx, c, key, sent, references);
            c.close();
        },
    },

    async "a session's checkout is browsed: its files, one file, its changes, and a change's diff"(ctx) {
        const c = viewClient(ctx, "phone");
        const key = await settled(c, ctx.ws);
        writeFileSync(join(ctx.ws, "browsed.rs"), "fn a() {}\n");
        execFileSync("git", ["-C", ctx.ws, "add", "browsed.rs"]);
        writeFileSync(join(ctx.ws, "browsed.rs"), "fn b() {}\n");
        const { files, truncated } = await c.req("files.list", { session: key });
        assert.ok(files.includes("browsed.rs"));
        assert.equal(truncated, false);
        const { content: file } = await c.req("session.file", { session: key, path: "browsed.rs", preview: true });
        assert.equal(file.kind, "text");
        assert.equal(file.more, 0);
        assert.deepEqual(runsOf(file.shown)[0], ["fn", 1]);
        const changes = await c.req("session.changes", { session: key });
        const status = (list) => list.find((f) => f.path === "browsed.rs")?.status;
        assert.deepEqual([status(changes.staged), status(changes.unstaged)], ["added", "modified"]);
        const texts = async (scope) => {
            const { content } = await c.req("session.change_diff", { session: key, path: "browsed.rs", scope });
            return [content.shown.old.code.text, content.shown.new.code.text];
        };
        assert.deepEqual(await texts("staged"), ["", "fn a() {}\n"]);
        assert.deepEqual(await texts("unstaged"), ["fn a() {}\n", "fn b() {}\n"]);
        assert.deepEqual(await texts("uncommitted"), ["", "fn b() {}\n"]);
        const outside = await c.req("session.file", { session: key, path: "../../etc/hosts" });
        assert.equal(outside.content.kind, "unavailable");
        c.close();
    },

    async "images travel as references; session.image returns the data"(ctx) {
        const c = viewClient(ctx, "phone");
        const key = await settled(c, ctx.ws);
        await c.req("session.send", { session: key, message_id: "m1", text: "picture" });
        await c.wait((m) => m.type === "change" && m.change.op === "state" && m.change.state.status === "idle" && c.model(key).items.some((i) => i.type === "tool" && i.status === "done"), 20000);
        await sleep(300);
        const tool = c.model(key).items.find((i) => i.type === "tool");
        assert.equal(tool.name, "faux_picture");
        assert.equal(tool.truncated, true, "the preview can't show the image");
        const out = await c.req("session.tool_output", { session: key, call_id: tool.call_id });
        const ref = out.content.find((b) => b.type === "image");
        assert.equal(ref.data, undefined, "no image data in the tool output");
        assert.equal(ref.mime_type, "image/png");
        const image = await c.req("session.image", { session: key, image: ref.image });
        assert.equal(image.mime_type, "image/png");
        assert.equal(Buffer.from(image.data, "base64").length, 1536 * 1024);
        // A fresh watcher's snapshot stays small, whatever the conversation's images weigh.
        const late = viewClient(ctx, "late");
        await late.req("session.watch", { session: key });
        const snap = await late.wait((m) => m.type === "snapshot" && m.session === key);
        assert.ok(JSON.stringify(snap).length < 64 * 1024, "snapshot carries no image data");
        const missing = await c.reqRaw("session.image", { session: key, image: 999 });
        assert.equal(missing.ok, false);
        late.close();
        c.close();
    },

    // What typing costs: each change goes to every app as that one draft, and the list only when it marks another session.
    async "two apps on one draft: each change reaches the other alone, and the list only for its mark"(ctx) {
        const [mac, phone] = [viewClient(ctx, "mac"), viewClient(ctx, "phone", "iphone")];
        const live = await liveSession(mac, ctx.ws);
        assert.equal(live.state, "live", JSON.stringify(live));
        const box = { kind: "session", session: live.key };
        const marked = (m) => m.type === "sessions" && m.sessions.find((s) => s.key === live.key)?.draft === true;
        for (const app of [mac, phone]) {
            await app.req("sessions.subscribe");
            await app.wait((m) => m.type === "daemon");
            const [all, first] = [app.lines.findIndex((m) => m.type === "drafts"), app.lines.findIndex((m) => m.type === "sessions")];
            assert.ok(all >= 0 && all < first, "the drafts come first");
            assert.deepEqual(app.lines[all].drafts, []);
        }
        /// The next change the phone is told after `act`, and the lists it got by then.
        const told = async (act) => {
            const from = phone.lines.length;
            const answer = await act();
            const line = await phone.wait((m) => m.type === "draft" && phone.lines.indexOf(m) >= from && m.revision >= answer.revision);
            return { answer, line, lists: () => phone.lines.slice(from).filter((m) => m.type === "sessions") };
        };
        const save = (text, target = box, draft = "mac-box") => () => mac.req("draft.save", { draft, target, text, at: Date.now() });
        const begun = await told(save("a"));
        // The mark is the list's for both, also where it was typed.
        for (const app of [mac, phone]) await app.wait(marked);
        // The start of the session is over once it's unread too: no list is due for anything but the drafts.
        await phone.wait((m) => marked(m) && m.sessions.find((s) => s.key === live.key).unread);
        const typed = await told(save("ab"));
        assert.deepEqual(typed.line, { type: "draft", ...typed.answer }, "as it was answered");
        const png = Buffer.from("89504e470d0a1a0a", "hex").toString("base64");
        const pictured = await told(() => mac.req("draft.attach", { draft: "mac-box", image: "i1", target: box, mime_type: "image/png", data: png, at: Date.now() }));
        assert.deepEqual(pictured.line.draft.images.map((i) => i.id), ["i1"]);
        const removed = await told(() => mac.req("draft.detach", { draft: "mac-box", image: "i1" }));
        assert.deepEqual(removed.line.draft.images, []);
        // A new session's draft, whose choices change too: the list has nothing of it.
        const fresh = newSession(ctx.ws);
        const made = await told(save("later", fresh, "new"));
        assert.deepEqual([made.line.draft.project.path, plainOf(made.line.draft.text)], [ctx.ws, "later"]);
        const moved = await told(() => mac.req("draft.retarget", { draft: "new", target: newSession(ctx.ws, "new_worker") }));
        assert.deepEqual(moved.line.draft.target.checkout, { kind: "new_worker" });
        const dropped = await told(save("", fresh, "new"));
        assert.deepEqual(dropped.line.gone, { draft: "new" });
        // The phone's save under the same key: the Mac has it, and knows it's newer.
        const before = mac.lines.length;
        const theirs = await phone.req("draft.save", { draft: "mac-box", target: box, text: "abc", at: Date.now() });
        const line = await mac.wait((m) => m.type === "draft" && mac.lines.indexOf(m) >= before);
        assert.deepEqual([plainOf(line.draft.text), line.revision], ["abc", theirs.revision]);
        await sleep(1000);
        assert.deepEqual(typed.lists(), [], "no list for any of it");
        assert.deepEqual(mac.lines.slice(before).filter((m) => m.type === "sessions"), []);
        // An app that connects now gets what there is, not how it came to it.
        const late = viewClient(ctx, "ipad", "ipad");
        await late.req("sessions.subscribe");
        const all = await late.wait((m) => m.type === "drafts");
        assert.deepEqual([all.revision, all.drafts.map((d) => [d.key, plainOf(d.text)])], [theirs.revision, [["mac-box", "abc"]]]);
        // Sent from the phone: gone for both, and so is the mark.
        const [sentFrom, sentAt] = [mac.lines.length, phone.lines.length];
        await phone.req("session.send", { session: live.key, message_id: "sent", text: "abc", draft: "mac-box" });
        const gone = await mac.wait((m) => m.type === "draft" && mac.lines.indexOf(m) >= sentFrom);
        assert.deepEqual(gone.gone, { draft: "mac-box", session: live.key });
        for (const [app, from] of [[mac, sentFrom], [phone, sentAt]]) {
            await app.wait((m) => m.type === "sessions" && app.lines.indexOf(m) >= from && !marked(m));
        }
        assert.ok(begun.lists().some(marked));
        for (const app of [mac, phone, late]) app.close();
    },

    async "draft images: an attach or a removal sent again settles"(ctx) {
        const c = viewClient(ctx, "mac");
        const png = Buffer.from("89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd49a730000001449444154789c63f8cfc0c000c20cffffffff0f001fee05fbb0b897c90000000049454e44ae426082", "hex").toString("base64");
        const target = newSession(ctx.ws);
        // The same attach twice (its reply lost): one image, one file.
        const first = await c.req("draft.attach", { draft: "rep-1", image: "x1", target, mime_type: "image/png", data: png, at: 1 });
        const { draft } = await c.req("draft.attach", { draft: "rep-1", image: "x1", target, mime_type: "image/png", data: png, at: 1 });
        assert.deepEqual(draft.images.map((i) => i.id), ["x1"]);
        // Every answer has the draft as all of them do: with its project, which the apps list it under.
        const listed = async () => (await c.req("drafts.list")).drafts.find((d) => d.key === "rep-1");
        assert.equal(first.draft.project.path, ctx.ws);
        assert.deepEqual(first.draft, await listed());
        assert.deepEqual(draft, first.draft);
        const saved = await c.req("draft.save", { draft: "rep-1", target, text: "hi", at: 1 });
        assert.deepEqual(saved.draft, await listed());
        const moved = await c.req("draft.retarget", { draft: "rep-1", target: newSession(ctx.ws, "new_worker") });
        assert.deepEqual(moved.draft, await listed());
        await c.req("draft.save", { draft: "rep-1", target, text: "", at: 1 });
        await c.req("draft.attach", { draft: "rep-1", image: "x2", target, mime_type: "image/png", data: png, at: 2 });
        assert.equal(readdirSync(join(ctx.state, "attachments", "rep-1")).length, 2);
        // An id that could name another file is refused.
        const bad = await c.reqRaw("draft.attach", { draft: "rep-1", image: "../x", target, mime_type: "image/png", data: png, at: 3 });
        assert.equal(bad.ok, false);
        // The same removal twice: the second finds the image gone and keeps the draft.
        await c.req("draft.detach", { draft: "rep-1", image: "x1" });
        const again = await c.req("draft.detach", { draft: "rep-1", image: "x1" });
        assert.deepEqual(again.draft.images.map((i) => i.id), ["x2"]);
        // The last image's removal twice: the first removes the draft, the second finds it gone.
        const removed = await c.req("draft.detach", { draft: "rep-1", image: "x2" });
        assert.deepEqual(removed.gone, { draft: "rep-1" });
        assert.deepEqual(await c.req("draft.detach", { draft: "rep-1", image: "x2" }), removed);
        assert.deepEqual(await c.req("drafts.list"), { drafts: [], revision: removed.revision });
        c.close();
    },

    "a skill's command: the agent gets its text, its images, and which skill to use, sent or queued; it shows as typed": {
        setup: { queue: true, skills: true },
        async run(ctx) {
            const skill = join(ctx.env.PI_CODING_AGENT_DIR, "skills/probe");
            mkdirSync(skill, { recursive: true });
            writeFileSync(join(skill, "SKILL.md"), "---\nname: probe\ndescription: A probe.\n---\n\nTHE WHOLE SKILL\n");
            const c = viewClient(ctx, "mac");
            /// The texts of the user's messages as pi has them: what the agent got.
            const got = (key) => {
                const folder = join(ctx.env.PI_CODING_AGENT_DIR, "sessions");
                const file = readdirSync(folder, { recursive: true }).find((f) => f.endsWith(".jsonl") && readFileSync(join(folder, f), "utf8").includes("probe skill"));
                return readFileSync(join(folder, file), "utf8").trim().split("\n").map((l) => JSON.parse(l))
                    .filter((l) => l.message?.role === "user").slice(1)
                    .map((l) => l.message.content.find((b) => b.type === "text").text);
            };
            const png = Buffer.from("89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd49a730000001449444154789c63f8cfc0c000c20cffffffff0f001fee05fbb0b897c90000000049454e44ae426082", "hex").toString("base64");
            const key = await settled(c, ctx.ws);
            const box = { kind: "session", session: key };
            const send = async (id, text) => {
                await c.req("draft.attach", { draft: id, image: `i-${id}`, target: box, mime_type: "image/png", data: png, at: Date.now() });
                await c.req("session.send", { session: key, message_id: id, text, draft: id });
            };
            const users = () => c.model(key).items.filter((i) => i.type === "user").slice(1);
            const shown = (item) => [item.content.find((b) => b.type === "text").text, item.content.filter((b) => b.type === "image").length];
            const idle = () => c.wait(() => c.model(key).state?.status === "idle", 20000);
            await send("s1", "/probe fix this");
            await c.wait(() => users().length === 1, 20000);
            assert.deepEqual(shown(users()[0]), ["/probe fix this", 1]);
            await idle();
            await send("s2", "/skill:probe");
            await c.wait(() => users().length === 2, 20000);
            assert.deepEqual(shown(users()[1]), ["/probe", 1]);
            await idle();
            // Sent while the agent works: the queue shows it as typed, and it's changed when it's handed over.
            await c.req("session.send", { session: key, message_id: "s3", text: "slow 60" });
            await c.wait(() => c.model(key).state?.status === "working", 20000);
            await send("s4", "/skill:probe and this");
            await c.wait(() => c.model(key).state?.queue?.messages?.some((m) => m.text === "/skill:probe and this"), 20000);
            await c.wait(() => users().length === 4, 30000);
            assert.deepEqual(shown(users()[3]), ["/probe and this", 1]);
            await idle();
            assert.deepEqual(got(key), ["fix this\n\nUse the probe skill.", "Use the probe skill.", "slow 60", "and this\n\nUse the probe skill."]);
            // Read from its file once it's stopped, and searched, the same.
            await c.req("session.stop", { session: key });
            const d = viewClient(ctx, "phone");
            await d.req("session.watch", { session: key });
            await d.wait(() => d.model(key)?.items?.filter((i) => i.type === "user").length === 5, 20000);
            assert.deepEqual(d.model(key).items.filter((i) => i.type === "user").slice(1).map((i) => shown(i)[0]), ["/probe fix this", "/probe", "slow 60", "/probe and this"]);
            let found = [];
            for (let i = 0; i < 200 && !found.length; i++) {
                found = (await d.req("sessions.search", { query: "/probe fix" })).results.filter((r) => r.role === "user");
                if (!found.length) await sleep(50);
            }
            assert.match(found[0].text, /^\/probe fix this/);
            d.close();
            c.close();
        },
    },

    "commands: a new session's are the ones its pi lists once it runs, skills by short names": {
        setup: { queue: true, skills: true },
        async run(ctx) {
            const agent = ctx.env.PI_CODING_AGENT_DIR;
            const skill = (folder, name) => {
                mkdirSync(join(folder, name), { recursive: true });
                writeFileSync(join(folder, name, "SKILL.md"), `---\nname: ${name}\ndescription: The ${name} skill.\n---\n\nbody\n`);
            };
            skill(join(agent, "skills"), "probe");
            skill(join(agent, "skills"), "review");
            mkdirSync(join(agent, "prompts"), { recursive: true });
            writeFileSync(join(agent, "prompts/review.md"), "---\ndescription: The review prompt.\n---\n\nReview $ARGUMENTS\n");
            const c = viewClient(ctx, "mac");
            const target = newSession(ctx.ws);
            const before = (await c.req("commands.list", { target })).commands;
            const named = (name) => before.find((command) => command.name === name);
            assert.deepEqual(named("probe"), { name: "probe", description: "The probe skill.", kind: "skill" });
            assert.deepEqual(named("review"), { name: "review", description: "The review prompt.", kind: "prompt" });
            assert.deepEqual(named("skill:review"), { name: "skill:review", description: "The review skill.", kind: "skill" });
            assert.ok(!before.some((command) => command.name.startsWith("piton-")), JSON.stringify(before));
            // Kept, until a skill is added.
            const at = Date.now();
            assert.deepEqual((await c.req("commands.list", { target })).commands, before);
            assert.ok(Date.now() - at < 500, "from the cache");
            skill(join(agent, "skills"), "added");
            const now = (await c.req("commands.list", { target })).commands;
            assert.ok(now.some((command) => command.name === "added"));
            const key = await settled(c, ctx.ws);
            assert.deepEqual((await c.req("commands.list", { session: key })).commands, now);
            c.close();
        },
    },

    async "draft images: kept with the draft, sent with its message, gone with it"(ctx) {
        const c = viewClient(ctx, "mac");
        // A 2×2 RGB PNG.
        const png = Buffer.from("89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd49a730000001449444154789c63f8cfc0c000c20cffffffff0f001fee05fbb0b897c90000000049454e44ae426082", "hex").toString("base64");
        const target = newSession(ctx.ws);
        // An image alone makes a draft: listed with the draft, fetched by id.
        const { draft } = await c.req("draft.attach", { draft: "img-1", image: "a1", target, mime_type: "image/png", data: png, at: 1 });
        assert.equal(draft.images[0].id, "a1", "the client's id names the image");
        assert.equal(plainOf(draft.text), "");
        assert.deepEqual(draft.images.map((i) => i.mime_type), ["image/png"]);
        assert.equal((await c.req("drafts.list")).drafts[0].images.length, 1);
        const fetched = await c.req("draft.image", { draft: "img-1", image: draft.images[0].id });
        assert.equal(fetched.data, png);
        // Refusals are typed and attach nothing.
        const heic = await c.reqRaw("draft.attach", { draft: "img-1", image: "a2", target, mime_type: "image/heic", data: png, at: 2 });
        assert.equal(heic.ok, false);
        assert.match(heic.error, /isn't an image type/);
        // Text saves keep the images; removing the last image of a draft without text removes the draft.
        await c.req("draft.save", { draft: "img-1", target, text: "look", at: 3 });
        assert.equal((await c.req("drafts.list")).drafts[0].images.length, 1);
        await c.req("draft.save", { draft: "img-1", target, text: "", at: 4 });
        assert.equal((await c.req("drafts.list")).drafts.length, 1, "images keep a draft without text");
        assert.deepEqual((await c.req("draft.detach", { draft: "img-1", image: draft.images[0].id })).gone, { draft: "img-1" });
        assert.equal((await c.req("drafts.list")).drafts.length, 0);
        const files = join(ctx.state, "attachments", "img-1");
        assert.ok(!existsSync(files), "its files go with it");

        // A new session's first prompt takes its draft's images: pi gets them (the user item shows an image).
        await writeTitleModel(ctx);
        await c.req("draft.attach", { draft: "img-2", image: "b1", target, mime_type: "image/png", data: png, at: 5 });
        const imageSave = await c.req("draft.save", { draft: "img-2", target, text: "what's this", at: 6 });
        const { session } = await c.req("session.create", { draft: "img-2", expected:imageSave.draft.target });
        await waitLive(c, session.key);
        await c.req("session.watch", { session: session.key });
        await c.wait(() => c.model(session.key).items.some((i) => i.type === "assistant" && !i.streaming), 20000);
        const first = c.model(session.key).items.find((i) => i.type === "user");
        assert.ok(first.content.some((b) => b.type === "image"), JSON.stringify(first));
        assert.ok(!existsSync(join(ctx.state, "attachments", "img-2")), "sent: the images are gone");

        // A live session's message takes its box's images too, and ends its draft.
        const box = { kind: "session", session: session.key };
        await c.req("draft.attach", { draft: "img-3", image: "c1", target: box, mime_type: "image/png", data: png, at: 7 });
        await c.req("session.send", { session: session.key, message_id: "m-img", text: "", draft: "img-3" });
        await c.wait(() => c.model(session.key).items.filter((i) => i.type === "user").length >= 2, 20000);
        const second = c.model(session.key).items.filter((i) => i.type === "user")[1];
        assert.ok(second.content.some((b) => b.type === "image"), JSON.stringify(second));
        for (let i = 0; i < 100 && existsSync(join(ctx.state, "attachments", "img-3")); i++) await sleep(50);
        assert.ok(!existsSync(join(ctx.state, "attachments", "img-3")), "sent: the box's images are gone");

        // A session has one draft: another device's image under its own key replaces the text draft, files and all.
        await c.req("draft.attach", { draft: "img-4", image: "d1", target: box, mime_type: "image/png", data: png, at: 8 });
        await c.req("draft.attach", { draft: "img-5", image: "e1", target: box, mime_type: "image/png", data: png, at: 9 });
        assert.equal((await boxDraft(c, session.key)).key, "img-5");
        assert.ok(!existsSync(join(ctx.state, "attachments", "img-4")), "the replaced draft's images are gone");

        // A new session's draft made by an image takes later choices: retargeted, it's created with them.
        const before = (await c.req("draft.attach", { draft: "img-6", image: "f1", target, mime_type: "image/png", data: png, at: 10 })).draft.target;
        const changed = { ...target, choice: { model: { provider: "faux", id: "faux-2" } } };
        const now = (await c.req("draft.retarget", { draft: "img-6", target: changed })).draft.target;
        const stale = await c.reqRaw("session.create", { draft: "img-6", expected: before });
        assert.match(stale.error, /choices changed/, "a stale device cannot launch another device's target");
        const { session: retargeted } = await c.req("session.create", { draft: "img-6", expected: now });
        await waitLive(c, retargeted.key);
        await c.req("session.watch", { session: retargeted.key });
        const model = () => c.model(retargeted.key).state?.model?.id;
        for (let i = 0; i < 200 && model() !== "faux-2"; i++) await sleep(50);
        assert.equal(model(), "faux-2");
        assert.equal((await c.req("sessions.list")).sessions.find((s) => s.key === retargeted.key).title, "Images");
        c.close();
    },

    async "nvim and phone on one session: same conversation both ways"(ctx) {
        // The phone starts a session; pi.nvim joins it through piton attach.
        const c = viewClient(ctx, "phone");
        const key = await settled(c, ctx.ws, { prompt: "from phone first" });
        const nvim = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.ws, env: ctx.env, stdio: ["pipe", "pipe", "pipe"] });
        const nrecs = [];
        let nbuf = "";
        nvim.stdout.on("data", (d) => {
            nbuf += d;
            let i;
            while ((i = nbuf.indexOf("\n")) >= 0) {
                const l = nbuf.slice(0, i);
                nbuf = nbuf.slice(i + 1);
                if (l.trim()) nrecs.push(JSON.parse(l));
            }
        });
        const waitN = async (pred, ms = 15000) => {
            const t = Date.now();
            while (Date.now() - t < ms) {
                const hit = nrecs.find(pred);
                if (hit) return hit;
                await sleep(25);
            }
            throw new Error("nvim timeout: " + JSON.stringify(nrecs.slice(-3)).slice(0, 400));
        };
        nvim.stdin.write(JSON.stringify({ id: "s", type: "get_state" }) + "\n");
        const st = await waitN((r) => r.id === "s");
        const { sessions } = await c.req("sessions.list");
        const s = sessions.find((x) => x.key === key);
        assert.equal(st.data.sessionId, s.pi_id, "nvim joined the phone's session");
        assert.equal(s.clients, 2, "the phone watching and nvim attached");
        nvim.stdin.write(JSON.stringify({ id: "p", type: "prompt", message: "from nvim" }) + "\n");
        await waitN((r) => r.type === "agent_settled");
        await c.wait(() => c.model(key).items.filter((i) => i.type === "user").length === 2);
        assert.equal(messages(c.model(key).items)[2].content[0].text, "from nvim");
        await c.req("session.send", { session: s.key, message_id: "m1", text: "from phone" });
        await waitN((r) => r.type === "message_end" && r.message.role === "user" && JSON.stringify(r.message.content).includes("from phone"));
        await waitN((r) => r.type === "agent_settled" && nrecs.indexOf(r) > nrecs.findIndex((x) => JSON.stringify(x).includes("from phone")));
        await sleep(300);
        const items = messages(c.model(s.key).items);
        assert.deepEqual(items.map((i) => i.type), ["user", "assistant", "user", "assistant", "user", "assistant"]);
        nvim.stdin.end();
        c.close();
    },

    async "resume after a drop: one catch-up line, or a snapshot"(ctx) {
        const a = viewClient(ctx, "a");
        const key = await settled(a, ctx.ws, { prompt: "first" });
        const view = a.lines.find((m) => m.session === key && m.type === "snapshot").view;
        const lastSeq = Math.max(...a.lines.filter((m) => m.session === key && m.seq).map((m) => m.seq));
        const before = a.model(key);
        a.close();
        // Something happens while the client is away.
        const other = viewClient(ctx, "other");
        await other.req("session.watch", { session: key });
        await other.req("session.send", { session: key, message_id: "m1", text: "while away" });
        await other.wait(() => {
            // The new user item can arrive before the working state. Wait for this turn's reply and idle.
            const { items, state } = other.model(key);
            return state?.status === "idle" && items.some((item) =>
                item.type === "assistant" && !item.streaming && item.content[0].text === "echo: while away");
        }, 20000);
        const b = viewClient(ctx, "b");
        await b.req("session.watch", { session: key, from: { view, seq: lastSeq } });
        const catchUp = await b.wait((m) => m.type === "catch_up" && m.session === key);
        await sleep(300);
        assert.ok(!b.lines.some((m) => m.type === "snapshot"), "caught up, no snapshot");
        assert.ok(!b.lines.some((m) => m.type === "change"), "no replay of the changes it missed");
        assert.equal(catchUp.view, view);
        assert.ok(catchUp.seq > lastSeq);
        assert.ok(catchUp.items.length > 0 && catchUp.items.length < 10, JSON.stringify(catchUp.items.map((i) => i.type)));
        // The caught-up copy is what a fresh watcher gets.
        const fresh = viewClient(ctx, "fresh");
        await fresh.req("session.watch", { session: key });
        await fresh.wait((m) => m.type === "snapshot" && m.session === key);
        assert.deepEqual(b.model(key, before), fresh.model(key));
        // A copy of another view, or ahead of this one, gets a snapshot.
        const c = viewClient(ctx, "c");
        await c.req("session.watch", { session: key, from: { view: view + 1, seq: lastSeq } });
        await c.wait((m) => m.type === "snapshot");
        const d = viewClient(ctx, "d");
        await d.req("session.watch", { session: key, from: { view, seq: 999999 } });
        await d.wait((m) => m.type === "snapshot");
        for (const client of [other, b, fresh, c, d]) client.close();
    },

    "models: fail before sending when startup adds a longer provider name": {
        setup: { overlap: "startup" },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            const target = { ...newSession(ctx.ws), choice: { model: "fixture/team/reason" } };
            const listed = await c.req("models.list", { target });
            assert.ok(listed.providers.includes("fixture") && !listed.providers.includes("fixture/team"));
            const { session } = await c.req("session.create", { target, title: "Startup", text: "Must not be sent" });
            let entry;
            for (let i = 0; i < 200 && !["failed", "live"].includes(entry?.state); i++) {
                entry = (await c.req("sessions.list")).sessions.find(s => s.key === session.key);
                await sleep(50);
            }
            assert.deepEqual([entry.state, entry.step], ["failed", "prompt"], JSON.stringify(entry));
            assert.match(entry.message, /confirm the provider/);
            await c.req("session.watch", { session: session.key });
            await c.wait(m => m.type === "snapshot" && m.session === session.key);
            assert.equal(messages(c.model(session.key).items).some(m => m.type === "user"), false);
            c.close();
        },
    },

    "models: draft catalog and launch both exclude disabled longer provider prefixes": {
        setup: { overlap: "short" },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            const global = join(ctx.dir, "global.ts");
            const marker = join(ctx.dir, "loaded");
            writeFileSync(global, `import { writeFileSync } from "node:fs"
                export default function(pi) {
                    writeFileSync(${JSON.stringify(marker)}, "loaded")
                    pi.registerProvider("fixture/team", {baseUrl:"https://example.invalid",api:"openai-completions",
                        apiKey:"fixture",models:[{id:"reason",name:"Excluded"}]})
                }`);
            writeFileSync(join(ctx.env.PI_CODING_AGENT_DIR, "settings.json"), JSON.stringify({ extensions: [global] }));
            const target = { ...newSession(ctx.ws), choice: { model: "fixture/team/reason" } };
            const listed = await c.req("models.list", { target });
            assert.ok(listed.models.some(m => m.provider === "fixture" && m.id === "team/reason"));
            assert.ok(!listed.providers.includes("fixture/team"));
            const { session } = await c.req("session.create", { target, title: "Filtered", text: "hi" });
            await waitLive(c, session.key);
            const live = await c.req("models.list", { session: session.key });
            assert.deepEqual(live.default.model, { provider: "fixture", id: "team/reason" });
            assert.equal(existsSync(marker), false);
            c.close();
        },
    },

    "models: profile names and explicit picks with identical text can select different providers": {
        setup: { overlap: "both" },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            // The providers come only from the session's -e, not automatic extension discovery.
            writeFileSync(join(ctx.env.PI_CODING_AGENT_DIR, "settings.json"), "{}");
            mkdirSync(join(ctx.ws, ".piton"));
            writeFileSync(join(ctx.ws, ".piton/config.local.toml"),
                '[sessions.defaults.models]\nmain="fixture/team/reason:low"\nreviewer="fixture/team/reason:high"\n');
            const { choice } = (await c.req("project.open", { project: ctx.ws })).project.defaults;
            assert.equal(choice.model, "fixture/team/reason");
            assert.deepEqual(choice.reviewers, [{ kind: "fixed", model: choice.model, thinking: "high" }]);
            const picked = { provider: "fixture", id: "team/reason" };
            for (const [model, expected] of [[choice.model, { provider: "fixture/team", id: "reason" }], [picked, picked]]) {
                const target = { ...newSession(ctx.ws), choice: { ...choice, model } };
                const { session } = await c.req("session.create", { target, title: "Overlap", text: "env" });
                await waitLive(c, session.key);
                await c.req("session.watch", { session: session.key });
                const view = () => c.model(session.key);
                await c.wait(() => view().items.some(i => i.type === "tool" && i.status === "done"), 20000);
                const { provider, id } = view().state.model;
                assert.deepEqual({ provider, id }, expected);
                assert.equal(view().state.thinking_level, "low");
                const tool = view().items.find(i => i.type === "tool");
                const output = await c.req("session.tool_output", { session: session.key, call_id: tool.call_id });
                const { token, relay } = JSON.parse(output.content[0].text);
                assert.deepEqual((await agentRequest(relay, token, { type: "facts" })).reviewers, choice.reviewers);
            }

            // A refused prompt leaves pi alive: a retry sets its model by RPC, not launch arguments.
            writeFileSync(join(ctx.env.PI_CODING_AGENT_DIR, "models.json"), JSON.stringify({
                providers: { unconfigured: { baseUrl: "http://127.0.0.1:1", api: "openai-completions",
                    apiKey: "$PITON_TEST_MISSING_KEY", models: [{ id: "test" }] } },
            }));
            const target = { ...newSession(ctx.ws), choice: { model: { provider: "unconfigured", id: "test" } } };
            const { session } = await c.req("session.create", { target, title: "Retry", text: "hi" });
            let entry;
            for (let i = 0; i < 200 && entry?.state !== "failed"; i++) {
                entry = (await c.req("sessions.list")).sessions.find(s => s.key === session.key);
                await sleep(50);
            }
            assert.deepEqual([entry.state, entry.step], ["failed", "prompt"]);
            await c.req("session.choose", { session: session.key, ...choice });
            await c.req("session.retry", { session: session.key });
            await waitLive(c, session.key);
            await c.req("session.watch", { session: session.key });
            await c.wait(() => c.model(session.key).state?.model?.provider === "fixture/team" &&
                c.model(session.key).state?.thinking_level === "low", 20000);
            c.close();
        },
    },

    async "models: listed for a new session, chosen at its launch, switched while live, never in pi's settings"(ctx) {
        const c = viewClient(ctx, "mac");
        const settingsFile = join(ctx.env.PI_CODING_AGENT_DIR, "settings.json");
        const settings = readFileSync(settingsFile, "utf8");
        // Before a session runs: pi's SDK lists the extension's models where the project's sessions run.
        const listed = await c.req("models.list", { target: newSession(ctx.ws) });
        const ids = listed.models.map((m) => `${m.provider}/${m.id}`);
        assert.ok(ids.includes("faux/faux-1") && ids.includes("faux/faux-2"), JSON.stringify(listed));
        assert.deepEqual(listed.models.find((m) => m.id === "faux-1").thinking, ["off"]);
        assert.ok(listed.models.find((m) => m.id === "faux-2").thinking.includes("high"), "faux-2 reasons");
        // A draft's choice launches its session with it.
        const target = { ...newSession(ctx.ws), choice: { model: { provider: "faux", id: "faux-2" }, thinking: "low", reviewers: [{ kind: "follow" }], titles: "faux/faux-1" } };
        const kept = (await c.req("draft.save", { draft: "models-e2e", target, text: "hi", at: 1 })).draft.target;
        assert.deepEqual((await c.req("drafts.list")).drafts[0].target.choice, target.choice);
        await writeTitleModel(ctx);
        const { session } = await c.req("session.create", { draft: "models-e2e", expected: kept });
        await waitLive(c, session.key);
        await c.req("session.watch", { session: session.key });
        const state = () => c.model(session.key).state;
        // Polls the state built from every line so far: `c.wait` matches one new line, and the line that makes the state
        // hold may have arrived before the wait.
        const until = async (pred, what) => {
            for (let i = 0; i < 400; i++) {
                if (pred(state() ?? {})) return;
                await sleep(50);
            }
            const { model, thinking_level } = state() ?? {};
            throw new Error(`${what}: never; model ${JSON.stringify(model)}, thinking ${thinking_level}`);
        };
        await until((s) => s.model?.id === "faux-2", "launched with faux-2");
        assert.equal(state().thinking_level, "low");
        assert.ok(state().model.thinking.includes("high"));
        // A live session lists its pi's models, and switches its model and level from the next turn.
        const live = await c.req("models.list", { session: session.key });
        assert.deepEqual(live.default, { model: { provider: "faux", id: "faux-2" }, thinking: "low" });
        await c.req("session.set_thinking", { session: session.key, level: "high" });
        await until((s) => s.thinking_level === "high", "thinking high");
        await c.req("session.set_model", { session: session.key, model: { provider: "faux", id: "faux-1" } });
        // faux-1 doesn't reason: pi clamps the level, and the state follows without an event.
        await until((s) => s.model?.id === "faux-1" && s.thinking_level === "off", "faux-1 clamped to off");
        const unknown = await c.reqRaw("session.set_model", { session: session.key, model: { provider: "faux", id: "nope" } });
        assert.equal(unknown.ok, false);
        assert.match(unknown.error, /not found/i);
        // A complete choice (a profile) applies to a live session in one request: Main's model, then its level (high is
        // kept, not clamped to faux-1's), then the reviewer. Titles don't apply once it runs.
        const reviewers = [{ kind: "fixed", model: "faux/faux-1" }];
        await c.req("session.choose", {
            session: session.key, model: "faux/faux-2", thinking: "high", reviewers, titles: "faux/faux-1",
        });
        await until((s) => s.model?.id === "faux-2" && s.thinking_level === "high", "profile applied");
        assert.deepEqual((await c.req("sessions.list")).sessions.find((s) => s.key === session.key).reviewers, reviewers);
        // A model pi doesn't have stops the change before the level or the reviewer.
        const gone = await c.reqRaw("session.choose", {
            session: session.key, model: { provider: "faux", id: "nope" }, thinking: "low", reviewers: [{ kind: "follow" }],
        });
        assert.equal(gone.ok, false);
        assert.match(gone.error, /not found/i);
        assert.equal(state().thinking_level, "high");
        assert.deepEqual((await c.req("sessions.list")).sessions.find((s) => s.key === session.key).reviewers, reviewers);
        // A live session's list carries the project's profiles too.
        const local = join(ctx.ws, ".piton/config.local.toml");
        const before = readFileSync(local, "utf8");
        writeFileSync(local, before + '[models.profiles.team]\nmain="faux/faux-2:low"\n');
        const withProfiles = await c.req("models.list", { session: session.key });
        assert.deepEqual(withProfiles.profiles.team, { model: "faux/faux-2", thinking: "low", reviewers: [{ kind: "follow" }] });
        assert.deepEqual(withProfiles.default, { model: { provider: "faux", id: "faux-2" }, thinking: "high" });
        writeFileSync(local, before);
        assert.equal(readFileSync(settingsFile, "utf8"), settings, "pi's settings are never written");
        c.close();
    },

    async "models: a failed first run picks another model, and its retry launches with it"(ctx) {
        const c = viewClient(ctx, "mac");
        await writeTitleModel(ctx);
        // A provider pi doesn't have fails the launch. (An unknown id of a known provider doesn't: pi runs it as a custom
        // model id, and the provider refuses it at the first turn.)
        const target = { ...newSession(ctx.ws), choice: { model: { provider: "gone", id: "model" }, reviewers: [{ kind: "follow" }], titles: "faux/faux-1" } };
        const kept = (await c.req("draft.save", { draft: "models-retry", target, text: "hi", at: 1 })).draft.target;
        const { session } = await c.req("session.create", { draft: "models-retry", expected: kept });
        const entry = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === session.key);
        let failed;
        for (let i = 0; i < 400 && failed?.state !== "failed"; i++) {
            failed = await entry();
            await sleep(50);
        }
        assert.equal(failed.state, "failed", JSON.stringify(failed));
        assert.deepEqual(failed.choice, target.choice, "the list shows the run's choice");
        // Its pickers list the project's models while it isn't live.
        const listed = await c.req("models.list", { session: session.key });
        assert.ok(listed.models.some((m) => m.id === "faux-2"));
        await c.req("session.choose", { session: session.key, model: { provider: "faux", id: "faux-2" } });
        assert.deepEqual((await entry()).choice, { model: { provider: "faux", id: "faux-2" }, reviewers: [{ kind: "follow" }] });
        await c.req("session.retry", { session: session.key });
        await waitLive(c, session.key);
        await c.req("session.watch", { session: session.key });
        await c.wait(() => c.model(session.key).state?.model?.id === "faux-2", 20000);
        c.close();
    },

    async "models: retry changes the still-running pi after a first prompt preflight refusal"(ctx) {
        const c = viewClient(ctx, "mac");
        writeFileSync(join(ctx.env.PI_CODING_AGENT_DIR, "settings.json"), JSON.stringify({
            extensions: [ext], modelThinkingLevels: { "faux/faux-2": "high" }
        }));
        writeFileSync(join(ctx.env.PI_CODING_AGENT_DIR, "models.json"), JSON.stringify({
            providers: { unconfigured: { baseUrl: "http://127.0.0.1:1", api: "openai-completions",
                apiKey: "$PITON_TEST_MISSING_KEY", models: [{id: "test"}] },
                gateway: {baseUrl:"http://127.0.0.1:1",api:"openai-completions",apiKey:"fixture",
                    models: [{id:"unconfigured/test"}]} },
        }));
        const target = { ...newSession(ctx.ws), choice: { model: { provider: "unconfigured", id: "test" } } };
        const { session } = await c.req("session.create", { target, title: "Preflight", text: "hi" });
        let entry;
        for (let i = 0; i < 200 && entry?.state !== "failed"; i++) {
            entry = (await c.req("sessions.list")).sessions.find(s => s.key === session.key);
            await sleep(50);
        }
        assert.deepEqual([entry.state, entry.step], ["failed", "prompt"], JSON.stringify(entry));
        const listed = await c.req("models.list", {session:session.key});
        assert.equal(listed.models.find(m => m.id === "faux-2").default_thinking, "high");
        await c.req("session.choose", { session: session.key, model: {provider:"faux",id:"faux-2"} });
        await c.req("session.retry", {session:session.key});
        await waitLive(c, session.key);
        await c.req("session.watch", {session:session.key});
        await c.wait(() => c.model(session.key).state?.model?.id === "faux-2" &&
            c.model(session.key).state?.thinking_level === "high", 20000);
        c.close();
    },

    async "a repeated message id reaches pi once"(ctx) {
        const a = viewClient(ctx, "phone");
        const key = await settled(a, ctx.ws);
        // The phone sends, then its connection drops before the reply; it sends again on a new connection, and once
        // more after the run (a late retry). Both repeats get the first reply.
        const first = a.req("session.send", { session: key, message_id: "walk-1", text: "slow 20" });
        const b = viewClient(ctx, "phone-again");
        const repeat = await b.req("session.send", { session: key, message_id: "walk-1", text: "slow 20" });
        assert.deepEqual(repeat, await first);
        await a.wait((m) => m.type === "change" && m.change.op === "state" && m.change.state.status === "idle" && a.model(key).items.length >= 4, 20000);
        const late = await b.req("session.send", { session: key, message_id: "walk-1", text: "slow 20" });
        assert.deepEqual(late, await first);
        await sleep(500);
        // The first prompt's exchange, then one message and one reply.
        assert.deepEqual(messages(a.model(key).items).map((i) => i.type), ["user", "assistant", "user", "assistant"], "one message, one reply");
        // A new id is a new message.
        await b.req("session.send", { session: key, message_id: "walk-2", text: "again" });
        await a.wait((m) => m.type === "change" && m.change.op === "state" && m.change.state.status === "idle" && a.model(key).items.length >= 6, 20000);
        const missing = await b.reqRaw("session.send", { session: key, text: "no id" });
        assert.equal(missing.ok, false, "message_id is required");
        a.close();
        b.close();
    },

    async "compact: refused while the session works, or has a message pi hasn't started on; idle, it leaves a summary"(ctx) {
        // Keep almost nothing, so a short exchange is enough to compact.
        writeFileSync(join(ctx.dir, "agent", "settings.json"), JSON.stringify({ extensions: [ext], compaction: { keepRecentTokens: 1 } }));
        const c = viewClient(ctx, "mac");
        const key = await settled(c, ctx.ws);
        // Written back to back: the send has no run yet when the compaction is asked for.
        const sent = c.req("session.send", { session: key, message_id: "c-1", text: "slow 20" });
        const early = await c.reqRaw("session.compact", { session: key });
        assert.equal(early.ok, false);
        assert.match(early.error, /only between runs/);
        await sent;
        await c.wait(() => c.model(key).state?.status === "working");
        assert.equal((await c.reqRaw("session.compact", { session: key })).ok, false);
        const done = () => messages(c.model(key).items).filter((i) => i.type === "assistant" && !i.streaming).length;
        await c.wait(() => c.model(key).state?.status === "idle" && done() === 2, 20000);
        assert.deepEqual(await c.req("session.compact", { session: key }), {});
        await c.wait(() => c.model(key).items.some((i) => i.type === "summary" && i.kind === "compaction"), 20000);
        // The session goes on after it.
        await c.wait(() => c.model(key).state?.status === "idle" && !c.model(key).state.compaction);
        await c.req("session.send", { session: key, message_id: "c-2", text: "still there" });
        await c.wait(() => JSON.stringify(c.model(key).items).includes("echo: still there"), 20000);
        c.close();
    },

    "restart: at once when idle, on the same conversation; what it would lose is named first, and interrupt loses it": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            await c.req("sessions.subscribe");
            const key = await settled(c, ctx.ws);
            const entry = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
            const first = await entry();
            assert.deepEqual(await c.req("session.restart", { session: key }), { state: "restarted" });
            const second = await entry();
            assert.equal(second.state, "live");
            assert.notEqual(second.pid, first.pid, "a new pi");
            assert.equal(second.pi_file, first.pi_file, "on the same file");

            // A message just sent counts before its run starts; so does the run. Nothing changes.
            const d = viewClient(ctx, "after");
            await d.req("session.watch", { session: key });
            await d.wait(() => d.model(key).items.some((i) => i.type === "assistant"), 20000);
            const sent = d.req("session.send", { session: key, message_id: "r-1", text: "tool" });
            const early = await d.req("session.restart", { session: key });
            assert.deepEqual(early, { state: "unfinished", working: true, needs_input: false, queued: 0 });
            await sent;
            await d.wait(() => d.model(key).items.some((i) => i.type === "tool" && i.status === "running"), 20000);
            await d.req("session.send", { session: key, message_id: "r-2", text: "later", mode: "follow_up" });
            await d.wait(() => d.model(key).state?.queue?.messages?.length === 1);
            const busy = await d.req("session.restart", { session: key });
            assert.deepEqual(busy, { state: "unfinished", working: true, needs_input: false, queued: 1 });

            // An abort keeps the queued message, so an idle session has something to lose too.
            await d.req("session.abort", { session: key });
            await d.wait(() => d.model(key).state?.status === "idle", 20000);
            const kept = await d.req("session.restart", { session: key });
            assert.deepEqual(kept, { state: "unfinished", working: false, needs_input: false, queued: 1 });
            assert.equal((await entry()).pid, second.pid, "none of them touched it");

            assert.deepEqual(await d.req("session.restart", { session: key, interrupt: true }), { state: "restarted" });
            const third = await entry();
            assert.ok(third.state === "live" && third.pid !== second.pid);
            await d.req("session.stop", { session: key });
            const gone = await d.reqRaw("session.restart", { session: key });
            assert.equal(gone.ok, false);
            assert.match(gone.error, /isn't running/);
            c.close();
            d.close();
        },
    },

    async "a slow request doesn't hold up the connection; messages keep their order"(ctx) {
        const c = viewClient(ctx, "phone");
        await c.req("sessions.subscribe");
        const key = await settled(c, ctx.ws);
        // Three messages written back to back, without waiting for replies: pi gets them in that order (the first a
        // prompt, the others follow-ups queued behind it).
        const sent = ["slow 20", "second", "third"].map((text, i) =>
            c.req("session.send", { session: key, message_id: `order-${i}`, text }),
        );
        await Promise.all(sent);
        const text = (i) => (typeof i.content === "string" ? i.content : i.content.find((b) => b.type === "text")?.text);
        await c.wait((m) => m.type === "change" && m.change.op === "replace" && m.change.item.type === "assistant" && text(m.change.item) === "echo: third", 30000);
        const users = c.model(key).items.filter((i) => i.type === "user").map(text);
        assert.deepEqual(users, ["hi", "slow 20", "second", "third"], JSON.stringify(messages(c.model(key).items).map((i) => [i.type, text(i)])));

        // A stop that waits for pi to exit (a frozen pi: the grace periods, then SIGKILL) doesn't hold up requests
        // behind it.
        const other = await live(c, ctx.ws);
        process.kill(other.pid, "SIGSTOP");
        const stopping = c.req("session.stop", { session: other.key });
        const t = Date.now();
        await c.req("daemon.state");
        assert.ok(Date.now() - t < 1000, "daemon.state answered while the stop was pending");
        assert.deepEqual(await stopping, { forced: true });
        c.close();
    },

    async "history pages and errors"(ctx) {
        const c = viewClient(ctx, "phone");
        const { key } = await live(c, ctx.ws, { prompt: "zero" });
        await sleep(700);
        for (const t of ["one", "two", "three"]) {
            await c.req("session.send", { session: key, message_id: t, text: t });
            await sleep(700);
        }
        await c.req("session.watch", { session: key, limit: 2 });
        const snap = await c.wait((m) => m.type === "snapshot");
        assert.equal(snap.items.length, 2);
        assert.equal(snap.has_more, true);
        const page = await c.req("conversation.history", { session: key, before: snap.items[0].id, limit: 10 });
        // Everything before the snapshot's two: four prompts, their replies, and each run's line.
        assert.equal(page.has_more, false);
        assert.equal(messages([...page.items, ...snap.items]).length, 8, "four prompts and their replies");
        assert.equal(page.items.filter((i) => i.type === "run").length + snap.items.filter((i) => i.type === "run").length, 4, "one line per run");
        const bad = await c.reqRaw("session.watch", { session: 424242 });
        assert.equal(bad.ok, false);
        const junk = await c.reqRaw("no.such.thing");
        assert.equal(junk.ok, false);
        c.close();
    },

    async "search: every session's messages; a stopped session is read, and its result opened, without starting it"(ctx) {
        const c = viewClient(ctx, "phone");
        const key = await settled(c, ctx.ws, { prompt: "How do we get signing past the firewall?", title: "Signing" });
        for (const text of ["Firewall **sign**ing again", "something else"]) {
            await c.req("session.send", { session: key, message_id: text, text });
            await c.wait(() => c.model(key).state?.status === "idle" && c.model(key).items.some((i) => i.type === "user" && JSON.stringify(i.content).includes(text)), 20000);
        }
        // The user's messages alone: the faux model may repeat them.
        const search = async (client, query, count) => {
            let found;
            for (let i = 0; i < 200; i++) {
                found = await client.req("sessions.search", { query });
                const results = found.results.filter((r) => r.role === "user");
                if (results.length === count) return { ...found, results };
                await sleep(100);
            }
            assert.fail(`${query}: expected ${count} results: ${JSON.stringify(found)}`);
        };
        // Every word, in any order, each a word's start, the newest first; Markdown's marks aren't in the way.
        const { results, words } = await search(c, "signing fire", 2);
        assert.deepEqual(words, ["signing", "fire"]);
        assert.deepEqual(results.map((r) => r.text), ["Firewall signing again", "How do we get signing past the firewall?"]);
        for (const result of results) {
            assert.deepEqual([result.session, result.place, result.title, result.project.path], [key, { kind: "session" }, "Signing", ctx.ws]);
        }
        // Find takes the text as typed, in the running session's whole conversation.
        const live = await c.req("conversation.find", { session: key, text: "FIREWALL SIGNING" });
        const liveItems = c.model(key).items.filter((i) => live.matches.some((m) => m.item === i.id && m.count === 1));
        assert.ok(liveItems.some((i) => i.type === "user"), JSON.stringify(live));
        assert.deepEqual((await c.req("conversation.find", { session: key, text: "no such text" })).matches, []);

        await c.req("session.stop", { session: key });
        const state = async (client) => (await client.req("sessions.list")).sessions.find((s) => s.key === key)?.state;
        for (let i = 0; i < 200 && (await state(c)) !== "stopped"; i++) await sleep(50);
        c.close();

        // Stopped: watched from its file, a page at a time, with nothing to follow.
        const d = viewClient(ctx, "mac");
        const [, oldest] = (await search(d, "signing firewall", 2)).results;
        await d.req("session.watch", { session: key, limit: 1 });
        const snap = await d.wait((m) => m.type === "snapshot" && m.session === key);
        assert.equal(snap.state, null);
        assert.equal(snap.has_more, true);
        const { item } = await d.req("conversation.locate", { session: key, role: oldest.role, at: oldest.at });
        const page = await d.req("conversation.history", { session: key, before: snap.items[0].id, limit: 50 });
        assert.match(JSON.stringify(page.items.find((i) => i.id === item).content), /signing past the firewall/);
        // A result's words go through the conversation's messages that have them all.
        const around = await d.req("conversation.find", { session: key, words: ["fire", "signing"] });
        assert.ok(around.matches.some((m) => m.item === item && m.count === 2), JSON.stringify(around));
        assert.ok(around.matches.length > 1, "the other result's message too");
        const stopped = await d.req("conversation.find", { session: key, text: "past the fire" });
        assert.ok(stopped.matches.some((m) => m.item === item && m.count === 1), JSON.stringify(stopped));
        assert.equal((await d.req("conversation.locate", { session: key, role: "user", at: 1 })).item, null);
        // Watched again with its copy: nothing changed.
        await d.req("session.watch", { session: key, from: { view: snap.view, seq: snap.seq } });
        assert.deepEqual((await d.wait((m) => m.type === "catch_up" && m.session === key)).items, []);
        assert.equal(await state(d), "stopped", "looking at it starts nothing");

        // A pi file no record has, in the folder of a worker deleted since.
        const gone = join(ctx.root, "ws.workers", "fix-login");
        const folder = join(ctx.dir, "agent", "sessions", `--${gone.slice(1).replaceAll("/", "-")}--`);
        mkdirSync(folder, { recursive: true });
        const file = join(folder, "old.jsonl");
        const lines = [
            { type: "session", version: 3, id: "old", cwd: gone },
            { type: "message", id: "1", parentId: null, message: { role: "user", timestamp: 1700000000000, content: "The zeppelin decision" } },
        ];
        writeFileSync(file, lines.map((l) => JSON.stringify(l) + "\n").join(""));
        // Every file is compared again some seconds after the last time.
        const [left] = (await search(d, "zeppelin", 1)).results;
        assert.deepEqual([left.place, left.title, left.project.path], [{ kind: "file", file, resumable: false }, "The zeppelin decision", ctx.ws]);
        await d.req("session.watch", { session: left.session });
        const read = await d.wait((m) => m.type === "snapshot" && m.session === left.session);
        assert.equal(read.items[0].content, "The zeppelin decision");

        // Deleted: gone from the results at once.
        await d.req("session.delete", { session: key });
        assert.deepEqual((await d.req("sessions.search", { query: "signing" })).results, []);
        d.close();
    },

    async "an agent reads and searches another session's conversation, running, stopped, and archived, without starting it"(ctx) {
        // With an origin, so the other session has a worker, to be deleted.
        const git = (...args) => execFileSync("git", args, { stdio: "pipe" });
        const origin = join(ctx.dir, "origin.git");
        git("init", "-q", "--bare", "-b", "main", origin);
        git("-C", ctx.ws, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
        git("-C", ctx.ws, "remote", "add", "origin", origin);
        git("-C", ctx.ws, "push", "-q", "-u", "origin", "main");
        git("-C", ctx.ws, "remote", "set-head", "origin", "main");
        const c = viewClient(ctx, "mac");
        const reader = await settled(c, ctx.ws, { prompt: "env", title: "Reader" });
        const call = c.model(reader).items.find((i) => i.type === "tool");
        const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: reader, call_id: call.call_id })).content[0].text);
        const ask = (op) => agentRequest(relay, token, { type: "agent_conversation", op });
        const other = await settled(c, ctx.ws, { prompt: "The zeppelin decision", title: "Zeppelins", checkout: "new_worker" });
        await c.req("session.send", { session: other, message_id: "second", text: "And the airship one" });
        await c.wait(() => c.model(other).state?.status === "idle" && c.model(other).items.filter((i) => i.type === "run").length === 2, 20000);
        const agent = { kind: "session", session: other };
        const users = (page) => page.messages.filter((m) => m.role === "user").map((m) => m.text);
        const check = async (when) => {
            const page = await ask({ kind: "read", agent });
            assert.equal(page.type, "conversation_page", `${when}: ${JSON.stringify(page)}`);
            assert.equal(page.name, "Zeppelins");
            assert.deepEqual(users(page), ["The zeppelin decision", "And the airship one"], when);
            assert.ok(page.messages.some((m) => m.role === "agent"), when);
            assert.equal(page.more, false);
            // A message at a time, back to the start: the same conversation.
            const read = [];
            let next = { more: true };
            while (next.more) {
                next = await ask({ kind: "read", agent, limit: 1, before: read[0]?.at });
                read.unshift(...next.messages);
                assert.ok(read.length <= page.messages.length, when);
            }
            assert.deepEqual(read, page.messages, when);
            const found = await ask({ kind: "search", agent, query: "decision ZEP" });
            assert.equal(found.type, "conversation_matches", JSON.stringify(found));
            const match = found.matches.find((m) => m.role === "user");
            assert.deepEqual([match.at, match.excerpt], [page.messages[0].at, "The zeppelin decision"], when);
        };
        await check("running");
        await c.req("session.stop", { session: other });
        const state = async (key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key)?.state;
        for (let i = 0; i < 200 && (await state(other)) !== "stopped"; i++) await sleep(50);
        await check("stopped");
        assert.equal(await state(other), "stopped", "reading it starts nothing");

        // The project's chat, which nobody opened yet, has nothing; the others are refused as a message to them is.
        assert.deepEqual((await ask({ kind: "read", agent: { kind: "project" } })).messages, []);
        const refusal = async (op) => (await ask(op)).refusal?.kind;
        assert.equal(await refusal({ kind: "read", agent: { kind: "session", session: reader } }), "to_self");
        assert.equal(await refusal({ kind: "read", agent: { kind: "session", session: 1 } }), "no_such_agent");
        assert.equal(await refusal({ kind: "search", agent, query: "*" }), "no_words");
        const assistant = (await c.req("chat.open", { subject: { kind: "app" } })).chat;
        assert.equal(await refusal({ kind: "read", agent: { kind: "chat", chat: assistant } }), "other_project");

        // Its worker deleted, it's archived: it can be read, and not written to.
        const worker = (await c.req("sessions.list")).sessions.find((s) => s.key === other).workspace;
        const { seen } = await c.req("worker.delete_check", { path: worker });
        await c.req("worker.delete", { path: worker, seen });
        for (let i = 0; i < 400 && (await state(other)) !== undefined; i++) await sleep(50);
        assert.equal(await state(other), undefined, "archived");
        await check("archived");
        const sent = await agentRequest(relay, token, { type: "message_send", kind: "send", to: { kind: "agent", agent }, text: "x" });
        assert.equal(sent.refusal?.kind, "recipient_gone", JSON.stringify(sent));
        c.close();
    },

    async "search in a chat: its earlier files' messages are found and paged to, stopped and running"(ctx) {
        mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
        writeFileSync(join(ctx.ws, ".piton/config.local.toml"), '[sessions.defaults]\nruntime = "host"\n');
        // An Epic's chat: it runs on the host by the project's default, in a worker cut from the origin.
        const git = (...args) => execFileSync("git", args, { stdio: "pipe" });
        const origin = join(ctx.dir, "origin.git");
        git("init", "-q", "--bare", "-b", "main", origin);
        git("-C", ctx.ws, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
        git("-C", ctx.ws, "remote", "add", "origin", origin);
        git("-C", ctx.ws, "push", "-q", "-u", "origin", "main");
        git("-C", ctx.ws, "remote", "set-head", "origin", "main");
        let c = viewClient(ctx, "mac");
        const recorder = await settled(c, ctx.ws, { prompt: "env" });
        const call = c.model(recorder).items.find((i) => i.type === "tool");
        const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: recorder, call_id: call.call_id })).content[0].text);
        const item = { id: "github:o/r#40", reference: "#40", title: "Epic 40" };
        const recorded = await agentRequest(relay, token, {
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
        const session = async (state) => {
            for (let i = 0; i < 400; i++) {
                const { session } = await c.req("chat.open", { subject });
                if (session?.state === state && (state !== "live" || session.status === "idle")) return session.key;
                await sleep(50);
            }
            assert.fail(`the chat isn't ${state}`);
        };
        await c.req("chat.send", { chat, message_id: "a", text: "The zeppelin after" });
        const key = await session("live");
        await c.req("chat.stop", { chat });
        await session("stopped");
        c.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;

        // An earlier file of the chat's, put in while the daemon is away: only sandboxed chats rotate.
        const folder = join(ctx.dir, "agent", "sessions", `--${ctx.ws.slice(1).replaceAll("/", "-")}--`);
        mkdirSync(folder, { recursive: true });
        const file = join(folder, "earlier.jsonl");
        const lines = [
            { type: "session", version: 3, id: "earlier", cwd: ctx.ws },
            { type: "message", id: "1", parentId: null, message: { role: "user", timestamp: 1700000000000, content: "The zeppelin before" } },
        ];
        writeFileSync(file, lines.map((l) => JSON.stringify(l) + "\n").join(""));
        execFileSync("sqlite3", [
            join(ctx.state, "piton.db"),
            `UPDATE conversations SET position = position + 1, reason = 'pi' WHERE chat = ${chat};
             INSERT INTO conversations (chat, position, machine, path, started_at, message_at, ended_at, indexed)
             VALUES (${chat}, 0, (SELECT id FROM machines WHERE role = 'host'), '${file}', 1700000000000, 1700000000000, 1700000000000, 1);`,
        ]);
        ctx.daemon = await startDaemon(ctx);
        c = viewClient(ctx, "mac");

        // Both files are the one chat's: each result is an item its pages have.
        const check = async (when) => {
            let found = [];
            for (let i = 0; i < 200 && found.length !== 2; i++) {
                found = (await c.req("sessions.search", { query: "zeppelin" })).results.filter((r) => r.role === "user");
                await sleep(50);
            }
            assert.deepEqual(found.map((r) => r.text), ["The zeppelin after", "The zeppelin before"], when);
            assert.deepEqual(found.map((r) => r.session), [key, key], when);
            const from = c.lines.length;
            await c.req("session.watch", { session: key });
            let page = await c.wait((m) => m.type === "snapshot" && m.session === key && c.lines.indexOf(m) >= from);
            const items = [...page.items];
            while (page.has_more) {
                page = await c.req("conversation.history", { session: key, before: items[0].id, limit: 50 });
                items.unshift(...page.items);
            }
            const { matches } = await c.req("conversation.find", { session: key, text: "the zeppelin" });
            for (const result of found) {
                const { item } = await c.req("conversation.locate", { session: key, role: result.role, at: result.at });
                assert.ok(matches.some((m) => m.item === item), `${when}: ${JSON.stringify([result, item, matches])}`);
                assert.ok(JSON.stringify(items.find((i) => i.id === item)?.content)?.includes(result.text), when);
            }
            await c.req("session.unwatch", { session: key });
        };
        // Another agent reads both files as the one conversation, a message at a time too.
        const agent = { kind: "chat", chat };
        const reading = await settled(c, ctx.ws, { prompt: "env", title: "Reader" });
        const env = c.model(reading).items.find((i) => i.type === "tool");
        const pi = JSON.parse((await c.req("session.tool_output", { session: reading, call_id: env.call_id })).content[0].text);
        const ask = (op) => agentRequest(pi.relay, pi.token, { type: "agent_conversation", op });
        const whole = await ask({ kind: "read", agent });
        assert.equal(whole.name, "Epic 40", JSON.stringify(whole));
        assert.deepEqual(whole.messages.filter((m) => m.role === "user").map((m) => m.text), ["The zeppelin before", "The zeppelin after"]);
        const first = await ask({ kind: "read", agent, before: whole.messages[1].at, limit: 1 });
        assert.deepEqual([first.messages, first.more], [[whole.messages[0]], false]);
        const matched = await ask({ kind: "search", agent, query: "zeppelin" });
        assert.deepEqual(matched.matches.filter((m) => m.role === "user").map((m) => m.excerpt), ["The zeppelin after", "The zeppelin before"]);
        await check("stopped");
        assert.equal(await session("stopped"), key, "reading it starts nothing");
        await c.req("chat.send", { chat, message_id: "b", text: "again" });
        await session("live");
        await check("running");
        c.close();
    },

    async "keep-awake: held while sessions live (idle too), toggled from the view"(ctx) {
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const daemonLine = (pred) => c.wait((m) => m.type === "daemon" && pred(m.state));
        // The test's host file has keep-awake off.
        await daemonLine((s) => s.keep_awake === false && s.awake === false && s.sessions === 0);
        const keepAwake = (on) => c.req("settings.set", { scope: "host", key: "daemon.keep_awake", value: on });
        await keepAwake(true);
        await daemonLine((s) => s.keep_awake === true && s.awake === false);
        const session = await live(c, ctx.ws);
        // Held for an idle session too.
        await daemonLine((s) => s.awake === true && s.sessions === 1);
        const off = await keepAwake(false);
        assert.equal(off.state.keep_awake, false);
        await daemonLine((s) => s.keep_awake === false && s.awake === false && s.sessions === 1);
        await keepAwake(true);
        await daemonLine((s) => s.keep_awake === true && s.awake === true);
        await c.req("session.stop", { session: session.key });
        await daemonLine((s) => s.awake === false && s.sessions === 0);
        const state = await c.req("daemon.state");
        const { version, settings, settings_sections, theme, ...rest } = state.state;
        // No client file and no theme files: the built-in theme, Light and Graphite following the system.
        assert.equal(theme.resolved.theme, "piton");
        assert.equal(theme.resolved.light.id, "light");
        assert.equal(theme.resolved.dark.id, "graphite");
        assert.equal(theme.resolved.dark.colors["color.surface.base"], "#272B30");
        assert.deepEqual(theme.themes.map((t) => t.id), ["piton"]);
        assert.match(version, /^\d+\.\d+\.\d+ \([0-9a-f]{7,}(-dirty)?\)$/, "version with the git commit");
        assert.deepEqual(settings.find((s) => s.key === "daemon.keep_awake"), {
            key: "daemon.keep_awake",
            scope: "host",
            title: "Keep Mac Awake",
            description: "Hold the Mac awake while sessions are live, so the phone can reach them",
            place: { section: "general", subsection: "Daemon", advanced: false },
            value: true,
            location: { kind: "file", placement: "shared" },
            value_type: { kind: "bool" },
            applies: { kind: "live" },
        });
        // Settings draws the entry under its place: the sections name it.
        const general = settings_sections.find((s) => s.section === "general");
        assert.ok(general?.subsections.some((s) => s.title === "Daemon"), JSON.stringify(settings_sections));
        assert.deepEqual(rest, {
            settings_error: null,
            backup_problem: null,
            credential_refresh: { state: "none" },
            host_id: "e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0",
            keep_awake: true,
            push_notifications: false,
            badge: 0,
            awake: false,
            sessions: 0,
            logging: { policy: { mode: "info" }, default: "info" },
            // The test writes no client file.
            keyboard_shortcuts: [],
            // Piton's own: the user added none.
            session_flags: [
                { key: "needs_decision", name: "Needs Decision", color: "orange", priority: "high" },
                { key: "needs_review", name: "Needs Review", color: "purple", priority: "high" },
                { key: "monitoring", name: "Monitoring", color: "blue", priority: "normal" },
                { key: "on_hold", name: "On Hold", color: "gray", priority: "low" },
            ],
            status_labels: {
                starting: "Starting", planning: "Planning", implementing: "Implementing", blocked: "Blocked",
                ready: "Ready", shipped: "Shipped", canceled: "Canceled", working: "Working", idle: "Idle", needs_input: "Needs input", stopping: "Stopping", stopped: "Stopped",
            },
        });
        c.close();
        // The choice is configuration: it's in the host file for the next start.
        assert.match(readFileSync(join(ctx.config, "config.host.toml"), "utf8"), /keep_awake = true/);
    },

    async "settings: changed from the view, kept in the files, hand edits applied live"(ctx) {
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const setting = (state, scope, key) => state.settings.find((s) => s.scope === scope && s.key === key);
        const daemonLine = (pred) => c.waitNew((m) => m.type === "daemon" && pred(m.state));
        const hostFile = join(ctx.config, "config.host.toml");
        const localFile = join(ctx.config, "config.host.local.toml");
        const clientFile = join(ctx.config, "config.client.toml");
        const set = (scope, key, value, local) => c.req("settings.set", { scope, key, value, ...(local === undefined ? {} : { local }) });

        // A preference moves to this host's local file and the shared one keeps its comments and order.
        writeFileSync(hostFile, "# mine\n" + readFileSync(hostFile, "utf8"));
        const roots = [ctx.root];
        const moved = await set("host", "projects.favorites", [ctx.ws], true);
        assert.deepEqual(setting(moved.state, "host", "projects.favorites").location, { kind: "file", placement: "local" });
        assert.equal(readFileSync(localFile, "utf8"), `[projects]\nfavorites = ${JSON.stringify([ctx.ws])}\n`);
        assert.match(readFileSync(hostFile, "utf8"), /^# mine\n/);
        assert.deepEqual(setting(moved.state, "host", "projects.folders").value, roots);

        // A status's word is every device's at once; one that can't be shown changes nothing.
        const relabeled = await set("host", "sessions.status_labels.ready", "Your turn");
        assert.deepEqual([relabeled.state.status_labels.ready, relabeled.state.status_labels.idle], ["Your turn", "Idle"]);
        const tooLong = await c.reqRaw("settings.set", { scope: "host", key: "sessions.status_labels.ready", value: "x".repeat(21) });
        assert.equal(tooLong.ok, false, JSON.stringify(tooLong));
        assert.equal((await c.req("daemon.state")).state.status_labels.ready, "Your turn");

        // A key that needs a restart is written, and waits.
        const port = await set("host", "integrations.tailscale.port", 9123);
        assert.deepEqual(setting(port.state, "host", "integrations.tailscale.port").applies, { kind: "restart", pending: true });

        // Refused before anything is written.
        assert.equal((await c.reqRaw("settings.set", { scope: "host", key: "development.socket", value: "/elsewhere" })).ok, false);
        assert.equal((await c.reqRaw("settings.set", { scope: "host", key: "projects.folders", value: "not a list" })).ok, false);
        assert.equal((await c.reqRaw("settings.set", { scope: "host", key: "pi.stop.kill_after", value: 61000 })).ok, false);
        assert.equal((await c.reqRaw("settings.set", { scope: "host", key: "stop_empty_session_after", value: "61s" })).ok, false, "removed");
        assert.equal((await c.reqRaw("settings.set", { scope: "client", key: "projects.folders", value: [], section: "default" })).ok, false);
        // A client setting is set per device section: no Local, and a section is required.
        assert.equal((await c.reqRaw("settings.set", { scope: "client", key: "appearance.theme", value: "x", local: true })).ok, false);
        assert.equal((await c.reqRaw("settings.set", { scope: "client", key: "appearance.theme", value: "x" })).ok, false);

        // A hand edit applies without a restart; a broken one keeps that file's last good values and says why.
        writeFileSync(localFile, `[projects]\nfavorites = []\n`);
        await daemonLine((s) => setting(s, "host", "projects.favorites").value.length === 0);
        writeFileSync(localFile, "[projects]\nfavorites = [\n");
        await daemonLine((s) => s.settings_error !== null && setting(s, "host", "projects.folders").value.length === 1);
        writeFileSync(localFile, "");
        await daemonLine((s) => s.settings_error === null);

        // Changes to two files at once: both kept, each in its own file.
        await Promise.all([
            set("host", "approvals.timeout", "61s"),
            c.req("settings.set", { scope: "client", key: TEXT_FONT, value: "Iosevka", section: "default" }),
        ]);
        assert.match(readFileSync(hostFile, "utf8"), /\[approvals\]\ntimeout = "61s"/);
        assert.match(readFileSync(clientFile, "utf8"), /\[appearance\.tokens\]\n"font\.body\.family" = "Iosevka"/);

        // A theme file dropped into themes/ applies live: choosing it changes what the device draws with.
        mkdirSync(join(ctx.config, "themes"), { recursive: true });
        writeFileSync(
            join(ctx.config, "themes", "neon.toml"),
            `name = "Neon"\n[palettes.night]\nname = "Night"\nappearance = "dark"\ntokens = { "color.accent.fg" = "#FF2BD6" }\n`,
        );
        await daemonLine((s) => s.theme.themes.some((t) => t.id === "neon"));
        const neon = await c.req("settings.set", { scope: "client", key: "appearance.theme", value: "neon", section: "default" });
        assert.equal(neon.state.theme.resolved.dark.colors["color.accent.fg"], "#FF2BD6");
        assert.deepEqual(neon.state.theme.resolved.tokens["font.body.family"], ["Iosevka"]);
        // A broken theme file is reported; the selection keeps resolving against the last good themes.
        writeFileSync(join(ctx.config, "themes", "bad.toml"), `name = "Bad"\nextends = "nope"\n`);
        const broken = await daemonLine((s) => s.settings_error !== null);
        assert.match(broken.state.settings_error, /nope/);
        assert.equal(broken.state.theme.resolved.theme, "neon");
        rmSync(join(ctx.config, "themes", "bad.toml"));
        await daemonLine((s) => s.settings_error === null);

        // A file linked into a dotfiles folder after the daemon started: edits there apply too, and app writes keep
        // the link.
        const dotfiles = join(ctx.dir, "dotfiles");
        mkdirSync(dotfiles);
        const linked = join(dotfiles, "config.host.local.toml");
        writeFileSync(linked, "");
        rmSync(localFile);
        symlinkSync(linked, localFile);
        await sleep(500);
        writeFileSync(linked, `[projects]\nfavorites = ["/from/dotfiles"]\n`);
        await daemonLine((s) => setting(s, "host", "projects.favorites").value[0] === "/from/dotfiles");
        await set("host", "projects.favorites", ["/from/app"]);
        assert.ok(lstatSync(localFile).isSymbolicLink());
        assert.match(readFileSync(linked, "utf8"), /\/from\/app/);
        c.close();
    },

    async "client settings: each device sees its own section; a choice made on a device is in effect there"(ctx) {
        const clientFile = join(ctx.config, "config.client.toml");
        writeFileSync(clientFile, `[appearance.tokens]\n"font.mono.family" = { default = "D", ipad = "P" }\n`);
        const mac = viewClient(ctx, "mac", "mac");
        const ipad = viewClient(ctx, "ipad", "ipad");
        await Promise.all([mac.req("sessions.subscribe"), ipad.req("sessions.subscribe")]);
        const font = (state) => state.settings.find((s) => s.scope === "client" && s.key === CODE_FONT);
        const seen = async (c) => font((await c.req("daemon.state")).state);
        // The file was written as the daemon started: wait for it to be read.
        await Promise.all([mac, ipad].map((c) => c.wait((m) => m.type === "daemon" && font(m.state).value !== null)));
        const onMac = await seen(mac);
        assert.equal(onMac.value, "D");
        assert.deepEqual(onMac.location, { kind: "devices", sections: { default: "D", ipad: "P" }, section: "default" });
        const onIpad = await seen(ipad);
        assert.equal(onIpad.value, "P");
        assert.equal(onIpad.location.section, "ipad");

        // The Mac sets every Mac: both connections get their own pushed values.
        const macPush = mac.waitNew((m) => m.type === "daemon" && font(m.state).value === "C");
        const ipadPush = ipad.waitNew((m) => m.type === "daemon" && font(m.state).location.sections.mac === "C");
        await mac.req("settings.set", { scope: "client", key: CODE_FONT, value: "C", section: "mac" });
        await macPush;
        assert.equal(font((await ipadPush).state).value, "P", "the iPad keeps its own");

        // From the iPad, every device: its own `ipad` goes, so the choice is in effect there; the Mac keeps `mac`.
        const moved = await ipad.req("settings.set", { scope: "client", key: CODE_FONT, value: "E", section: "default" });
        assert.equal(font(moved.state).value, "E");
        assert.equal(font(moved.state).location.section, "default");
        assert.equal(readFileSync(clientFile, "utf8"), `[appearance.tokens]\n"font.mono.family" = { default = "E", mac = "C" }\n`);
        // Each device's resolved theme carries its own font.
        assert.deepEqual(moved.state.theme.resolved.tokens["font.mono.family"], ["E"]);
        assert.deepEqual((await mac.req("daemon.state")).state.theme.resolved.tokens["font.mono.family"], ["C"]);
        assert.equal((await seen(mac)).value, "C");
        mac.close();
        ipad.close();

        // A hello without a device is refused.
        const sock = net.connect(ctx.socket);
        let reply = "";
        sock.on("data", (chunk) => (reply += chunk));
        sock.write(JSON.stringify({ protocol: "view", version: 1, client: "nameless" }) + "\n");
        await new Promise((res) => sock.on("close", res));
        assert.match(reply, /invalid hello.*device/);
    },

    async "workspaces: the roots' tree; start only inside them"(ctx) {
        const c = viewClient(ctx, "phone");
        const tree = await c.req("workspaces.tree");
        assert.equal(tree.truncated, false);
        assert.deepEqual(tree.roots.map((n) => [n.kind, n.path]), [["group", ctx.root]]);
        assert.deepEqual(
            tree.roots[0].children.map((n) => [n.kind, n.name]),
            [["group", "group"], ["workspace", "ws"]],
        );
        assert.deepEqual(tree.roots[0].children[0].children.map((n) => [n.kind, n.name]), [["workspace", "inner"]]);
        const save = (project) =>
            c.reqRaw("draft.save", { draft: `d-${Math.random().toString(36).slice(2)}`, target: newSession(project), text: "hi", at: Date.now() });
        const escape = await save(join(ctx.root, ".."));
        assert.equal(escape.ok, false, "no draft outside the roots");
        const notCheckout = await save(join(ctx.root, "group"));
        assert.match(notCheckout.error, /isn't a git checkout/);
        const ok = await save(join(ctx.root, "group", "inner"));
        assert.equal(plainOf(ok.data.draft.text), "hi");
        // Workers and the folders that hold them aren't offered.
        mkdirSync(join(ctx.root, "group", "inner.workers", "w", ".git"), { recursive: true });
        const listed = (await c.req("workspaces.tree")).roots[0].children[0].children.map((n) => n.name);
        assert.deepEqual(listed, ["inner"]);
        // Projects only under the roots too: one started outside them, on this Mac, has a number, which opens nothing.
        const outsider = join(ctx.dir, "outsider");
        mkdirSync(outsider);
        execFileSync("git", ["init", "-q", outsider]);
        await startSession(piton, ctx, outsider);
        const { project } = (await c.req("sessions.list")).sessions.find((s) => s.project?.path === outsider);
        const item = { id: "github:o/r#1", title: "Epic" };
        const file = join(outsider, "s.jsonl");
        for (const [request, fields] of [
            ["project.sessions", { project: project.id }],
            ["project.workers", { project: project.id }],
            ["tracker.issues", { project: project.id, list: "recent" }],
            ["tracker.search", { project: project.id, query: "x" }],
            ["session.resume", { project: project.id, file }],
            ["session.delete", { project: project.id, file }],
            ["chat.open", { subject: { kind: "project", project: project.id } }],
            ["chat.open", { subject: { kind: "parent", project: project.id, item } }],
        ]) {
            const refused = await c.reqRaw(request, fields);
            assert.equal(refused.ok, false, request);
            assert.match(refused.error, /isn.t in a configured project folder/, request);
        }
        // Favorites: written to the host file, listed first, removed again; twice is once; outside the roots refused.
        const inner = join(ctx.root, "group", "inner");
        const added = await c.req("project.favorite", { project: inner, favorite: true });
        assert.deepEqual(added.favorites.map((p) => p.path), [inner]);
        await c.req("project.favorite", { project: inner, favorite: true });
        const hostFile = () => readFileSync(join(ctx.config, "config.host.toml"), "utf8");
        assert.equal(hostFile().split(inner).length - 1, 1, "listed once in the host file");
        const removed = await c.req("project.favorite", { project: inner, favorite: false });
        assert.deepEqual(removed.favorites, []);
        assert.equal((await c.reqRaw("project.favorite", { project: ctx.dir, favorite: true })).ok, false);
        c.close();
    },

    "the creation route: drafts survive a restart, submit runs the steps, failures keep the prompt, stopped sessions resume": {
        async run(ctx) {
        let daemon = ctx.daemon;
        const c0 = viewClient(ctx, "mac");
        // A draft: saved under the client's id, listed with its text, nothing launched; no session until it's submitted.
        const draftKey = "draft-e2e-1";
        const save = (client, text, at, target = newSession(ctx.ws)) =>
            client.req("draft.save", { draft: draftKey, target, text, at });
        const first = await save(c0, "half a thought", 1);
        assert.equal(plainOf(first.draft.text), "half a thought");
        // A save racing the first one with the same id updates it, never makes a second.
        await save(c0, "a whole thought", 2);
        const listed = await c0.req("sessions.list");
        assert.deepEqual((await c0.req("drafts.list")).drafts.map((d) => [d.key, plainOf(d.text)]), [[draftKey, "a whole thought"]]);
        assert.equal(listed.sessions.length, 0, "a draft isn't a session");
        // An older save loses and gets the kept draft back.
        const older = await save(c0, "stale", 1);
        assert.equal(plainOf(older.draft.text), "a whole thought");
        assert.equal((await c0.reqRaw("draft.save", { draft: draftKey, target: newSession(ctx.ws), text: "x".repeat(256 * 1024 + 1), at: 3 })).ok, false, "bounded");
        // Emptied, it's gone; typed again, it's back.
        assert.equal((await save(c0, "", 4)).draft, undefined);
        assert.equal((await c0.req("drafts.list")).drafts.length, 0);
        await save(c0, "a whole thought", 5);
        // Where it runs is the draft's; switching it is checked as a new one is.
        await c0.req("draft.retarget", { draft: draftKey, target: newSession(ctx.ws, "new_worker") });
        assert.equal((await c0.reqRaw("draft.retarget", { draft: draftKey, target: newSession(ctx.ws, { worker: "nope" }) })).ok, false);
        await c0.req("draft.retarget", { draft: draftKey, target: newSession(ctx.ws) });
        c0.close();

        // The daemon restarts: the draft and its text are there.
        daemon.kill("SIGTERM");
        await daemon.exited;
        daemon = ctx.daemon = await startDaemon(ctx);
        const c = viewClient(ctx, "mac");
        await c.req("sessions.subscribe");
        const entry = async (key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        const until = async (key, pred, what) => {
            for (let i = 0; i < 400; i++) {
                const e = await entry(key);
                if (pred(e)) return e;
                await sleep(50);
            }
            throw new Error(`session ${key} never ${what}: ${JSON.stringify(await entry(key))}`);
        };
        const kept = (await c.req("drafts.list")).drafts;
        assert.deepEqual(kept.map((d) => plainOf(d.text)), ["a whole thought"], "the draft survives a restart");

        // Submitting with no title model: the session is created, the title step fails, and the prompt stays with it.
        const { session: draft } = await c.req("session.create", { draft: draftKey, expected:kept[0].target });
        const failed = await until(draft.key, (e) => e.state === "failed", "failed");
        assert.deepEqual([failed.run, failed.step, failed.error.kind], ["first", "title", "title"]);
        const prompts = (await c.req("drafts.list")).drafts.map((d) => [d.key, d.target.session, plainOf(d.text)]);
        assert.deepEqual(prompts, [[draftKey, draft.key, "a whole thought"]], "the draft is the session's now");
        assert.ok(failed.message.length > 0);
        // Clearing a failed run's prompt clears only its text: the session and its error stay.
        await c.req("draft.save", { draft: draftKey, target: { kind: "session", session: draft.key }, text: "", at: 10 });
        assert.equal((await entry(draft.key)).state, "failed");
        await c.req("draft.save", { draft: draftKey, target: { kind: "session", session: draft.key }, text: "a whole thought", at: 11 });
        // A title model fixes it: the retry runs the steps from there, and the title names pi's session.
        mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
        writeFileSync(join(ctx.ws, ".piton/config.local.toml"), '[sessions.defaults.models]\ntitles = "faux/faux-1"\n');
        await c.req("session.choose", { session: draft.key, titles: "faux/faux-1" });
        await c.req("session.retry", { session: draft.key });
        const lived = await until(draft.key, (e) => e.state === "live", "went live");
        assert.equal(lived.title, "echo: a whole thought", "the faux model echoes the prompt as the title");
        assert.equal(lived.draft, undefined, "the first prompt is sent: the draft is done");
        await c.req("session.watch", { session: draft.key });
        await c.wait(() => c.model(draft.key).items.some((i) => i.type === "assistant" && !i.streaming), 20000);
        assert.equal(c.model(draft.key).state.title, "echo: a whole thought");
        // A live session's composer keeps a draft too; sending the message ends it.
        const composer = { kind: "session", session: draft.key };
        await c.req("draft.save", { draft: "composer-e2e", target: composer, text: "next thing", at: 20 });
        assert.equal(plainOf((await boxDraft(c, draft.key)).text), "next thing");
        await c.req("session.send", { session: draft.key, message_id: "m-composer", text: "next thing" });
        await c.wait(() => c.model(draft.key).items.filter((i) => i.type === "assistant" && !i.streaming).length >= 2, 20000);
        assert.equal((await entry(draft.key)).draft, undefined, "sent: the composer's draft is gone");
        const file = (await entry(draft.key)).pi_file;
        assert.ok(file);

        // Renaming a live session renames pi's session too.
        await c.req("session.rename", { session: draft.key, title: "Renamed" });
        await c.wait(() => c.model(draft.key).state.title === "Renamed");

        // Stopped isn't gone: listed, resumable, and resuming keeps the key and the conversation.
        await c.req("session.stop", { session: draft.key });
        await until(draft.key, (e) => e.state === "stopped", "stopped");
        const history = await c.req("project.sessions", { project: await projectID(c, ctx.ws) });
        assert.deepEqual(history.sessions.map((s) => [s.kind, s.key]), [["session", draft.key]]);
        await c.req("session.resume", { session: draft.key });
        const resumed = await until(draft.key, (e) => e.state === "live", "resumed");
        assert.equal(resumed.pi_file, file, "the same conversation");
        assert.equal(resumed.title, "Renamed");
        await c.req("session.unwatch", { session: draft.key });
        await c.req("session.watch", { session: draft.key });
        await c.wait((m) => m.type === "snapshot" && m.session === draft.key && m.items.some((i) => i.type === "user"));
        // An unsent composer draft, kept across the restart below.
        await c.req("draft.save", { draft: "composer-kept", target: composer, text: "half a reply", at: 30 });

        // A restart brings it back as it was: live, on the same conversation, its composer draft with it.
        daemon.kill("SIGTERM");
        await daemon.exited;
        daemon = ctx.daemon = await startDaemon(ctx);
        const restored = viewClient(ctx, "mac");
        let after;
        for (let i = 0; i < 400; i++) {
            after = (await restored.req("sessions.list")).sessions.find((s) => s.key === draft.key);
            if (after.state === "live") break;
            await sleep(50);
        }
        assert.deepEqual([after.state, after.pi_file], ["live", file], JSON.stringify(after));
        const composed = await boxDraft(restored, draft.key);
        assert.deepEqual([after.draft, composed?.key, plainOf(composed?.text)], [true, "composer-kept", "half a reply"], JSON.stringify(after));
        // Stopped by hand, it stays stopped across a restart.
        await restored.req("session.stop", { session: draft.key });
        for (let i = 0; i < 400; i++) {
            after = (await restored.req("sessions.list")).sessions.find((s) => s.key === draft.key);
            if (after.state === "stopped") break;
            await sleep(50);
        }
        restored.close();
        daemon.kill("SIGTERM");
        await daemon.exited;
        daemon = ctx.daemon = await startDaemon(ctx);
        const d = viewClient(ctx, "mac");
        after = (await d.req("sessions.list")).sessions.find((s) => s.key === draft.key);
        assert.equal(after.state, "stopped");

        // pi's files with no record are the project's history too, and resume as a new session: pi.nvim's
        // `:PiNewSession` (pi's own `new_session`) moves a session to a new file and leaves its old one unrecorded.
        const other = await live(d, ctx.ws, { prompt: "from an older conversation", title: "other" });
        const nvim = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.ws, env: ctx.env, stdio: ["pipe", "pipe", "pipe"] });
        let out = "";
        nvim.stdout.on("data", (b) => (out += b));
        const response = async (id) => {
            for (let i = 0; i < 200 && !out.includes(`"id":"${id}"`); i++) await sleep(50);
            return out.split("\n").filter(Boolean).map((l) => JSON.parse(l)).find((r) => r.id === id);
        };
        nvim.stdin.write(JSON.stringify({ id: "s", type: "get_state" }) + "\n");
        const oldFile = (await response("s")).data.sessionFile;
        assert.equal(oldFile, other.pi_file, "nvim joined the session that changed last");
        nvim.stdin.write(JSON.stringify({ id: "n", type: "new_session" }) + "\n");
        assert.equal((await response("n")).success, true);
        nvim.stdin.end();
        for (let i = 0; i < 100; i++) {
            const now = (await d.req("sessions.list")).sessions.find((s) => s.key === other.key);
            if (now.pi_file !== oldFile) break;
            await sleep(50);
        }
        const found = (await d.req("project.sessions", { project: await projectID(d, ctx.ws) })).sessions.find((s) => s.file === oldFile);
        // Its title is pi's session name: the session's title, which pi's file kept.
        assert.deepEqual([found.kind, found.title, found.checkout.kind], ["file", "other", "source"]);
        const { session: adopted } = await d.req("session.resume", { project: await projectID(d, ctx.ws), file: oldFile });
        assert.notEqual(adopted.key, other.key, "a session of its own");
        assert.ok(!(await d.req("project.sessions", { project: await projectID(d, ctx.ws) })).sessions.some((s) => s.file === oldFile), "recorded now");

        // A stopped session isn't discarded (discard is for a failed run).
        assert.equal((await d.reqRaw("session.discard", { session: draft.key })).ok, false, "a stopped session isn't discarded");
        // A stopped session's prompt box takes no draft.
        assert.equal(
            (await d.reqRaw("draft.save", { draft: "late", target: { kind: "session", session: draft.key }, text: "x", at: 30 })).ok,
            false,
        );

        // Delete: a live session is refused; a stopped one goes with its file. An unrecorded file in History is
        // deleted by path; a recorded one's file isn't, and neither is a file outside the project's session folders.
        // (`c` was the daemon before the restarts: these ask `d`.)
        const entryNow = async (key) => (await d.req("sessions.list")).sessions.find((s) => s.key === key);
        const untilNow = async (key, pred, what) => {
            for (let i = 0; i < 400; i++) {
                const e = await entryNow(key);
                if (pred(e)) return e;
                await sleep(50);
            }
            throw new Error(`session ${key} never ${what}: ${JSON.stringify(await entryNow(key))}`);
        };
        await d.req("session.resume", { session: draft.key });
        await untilNow(draft.key, (e) => e.state === "live", "resumed again");
        const liveDelete = await d.reqRaw("session.delete", { session: draft.key });
        assert.equal(liveDelete.ok, false);
        assert.match(liveDelete.error, /stop it first/);
        assert.equal((await d.reqRaw("session.delete", { project: await projectID(d, ctx.ws), file })).ok, false, "a recorded file isn't deleted by path");
        await d.req("session.stop", { session: draft.key });
        await untilNow(draft.key, (e) => e.state === "stopped", "stopped again");
        await d.req("session.delete", { session: draft.key });
        assert.ok(!(await d.req("sessions.list")).sessions.some((s) => s.key === draft.key));
        assert.ok(!existsSync(file), "its conversation went with it");
        const stray = join(ctx.dir, "stray.jsonl");
        writeFileSync(stray, '{"type":"session","id":"x","cwd":"/"}\n');
        const outside = await d.reqRaw("session.delete", { project: await projectID(d, ctx.ws), file: stray });
        assert.equal(outside.ok, false);
        assert.ok(existsSync(stray), "a file outside the project's sessions stays");
        // The adopted session went live on its file; stopped, it deletes with it.
        const adoptedFile = oldFile;
        await untilNow(adopted.key, (e) => e.state === "live" || e.state === "stopped" || e.state === "failed", "settled");
        if ((await entryNow(adopted.key)).state === "live") await d.req("session.stop", { session: adopted.key });
        await untilNow(adopted.key, (e) => e.state === "stopped" || e.state === "failed", "adopted stopped");
        await d.req("session.delete", { session: adopted.key });
        assert.ok(!existsSync(adoptedFile));
        d.close();
        c.close();
        },
    },

    "the creation route in workers: an existing worker, a new one, any number of sessions in each": {
        async run(ctx) {
        // A real repository with an origin, so workers can be created.
        const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { stdio: "pipe" }).toString().trim();
        const origin = join(ctx.dir, "origin.git");
        const repo = join(ctx.root, "repo");
        execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
        mkdirSync(repo);
        git(repo, "init", "-q", "-b", "main");
        git(repo, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
        git(repo, "remote", "add", "origin", origin);
        git(repo, "push", "-q", "-u", "origin", "main");
        git(repo, "remote", "set-head", "origin", "main");
        const c = viewClient(ctx, "mac");
        // A new worker, named from the title.
        const created = await live(c, repo, { checkout: "new_worker", title: "Fix login" });
        assert.deepEqual(created.checkout, { kind: "worker", name: "fix-login" });
        assert.equal(created.workspace, join(ctx.root, "repo.workers", "fix-login"));
        assert.ok(existsSync(join(ctx.root, "repo.workers", "fix-login", ".git")));
        // The project's workers, for the sheet.
        const { workers } = await c.req("project.workers", { project: await projectID(c, repo) });
        assert.deepEqual(workers.map((w) => w.name), ["fix-login"]);
        // A second session in that worker, and two in the source checkout, side by side.
        const second = await live(c, repo, { checkout: { worker: "fix-login" } });
        assert.equal(second.workspace, created.workspace);
        await live(c, repo);
        await live(c, repo);
        const { sessions } = await c.req("sessions.list");
        assert.equal(sessions.filter((s) => s.state === "live").length, 4);
        // A worker that isn't there is refused.
        assert.equal((await c.reqRaw("session.create", { target: newSession(repo, { worker: "nope" }), text: "hi" })).ok, false);
        // Projects: the route made this one recent.
        const projects = await c.req("projects.list");
        assert.ok(projects.recent.some((p) => p.path === repo && p.state === "available"));

        // A tracker item: its title is the session's (no title step), and it names the worker and becomes the worker's
        // item. Its prompt is the item's (the app sends what the daemon gave it).
        const item = { id: "github:me/repo#12", reference: "#12", title: "Fix login flow" };
        const trackerSave = await c.req("draft.save", { draft: "item-12", target: newSession(repo, "new_worker", "host", item), text: "/task #12 Fix login flow ", at: 1 });
        const { session: drafted } = await c.req("session.create", { draft: "item-12", expected:trackerSave.draft.target });
        assert.equal(drafted.title, "Fix login flow");
        let itemSession;
        for (let i = 0; i < 400 && itemSession?.state !== "live"; i++) {
            itemSession = (await c.req("sessions.list")).sessions.find((s) => s.key === drafted.key);
            if (itemSession.state === "failed") assert.fail(itemSession.message);
            await sleep(50);
        }
        assert.deepEqual(itemSession.checkout, { kind: "worker", name: "12-fix-login-flow" });
        const itemWorker = (await c.req("project.workers", { project: await projectID(c, repo) })).workers.find((w) => w.name === "12-fix-login-flow");
        assert.equal(itemWorker.item_id, "github:me/repo#12");
        // Watched, its widgets follow the work relations: a Task and its PR recorded mid-session by a session's workflow
        // tools (as start and submission record them) show in the Work widget without a prompt or a settled run. The widget
        // comes from what's kept at once, before the live read's 2 s debounce.
        const watchedAt = Date.now();
        await c.req("session.watch", { session: drafted.key });
        const contextsOf = () => c.lines.filter((m) => m.type === "context" && m.session === drafted.key).map((m) => m.context);
        const first = await c.wait((m) => m.type === "context" && m.session === drafted.key && m.context.work, 20000).catch((e) => {
            throw new Error(`no Work widget: ${JSON.stringify(contextsOf()).slice(0, 800)} (${e.message.slice(0, 80)})`);
        });
        assert.ok(Date.now() - watchedAt < 1900, `the Work widget came after ${Date.now() - watchedAt} ms: not before the live read`);
        assert.equal(first.context.work.current.item.reference, "#12");
        assert.deepEqual(first.context.work.branch, { kind: "base", name: "main" }, "on its base: the base row");
        const recorder = (await live(c, repo, { prompt: "env" })).key;
        await c.req("session.watch", { session: recorder });
        await c.wait(() => c.model(recorder).items.some((i) => i.type === "tool" && i.status === "done") && c.model(recorder).state?.status === "idle", 20000);
        const envTool = c.model(recorder).items.find((i) => i.type === "tool");
        const pi = JSON.parse((await c.req("session.tool_output", { session: recorder, call_id: envTool.call_id })).content[0].text);
        const taskDir = join(repo, ".piton/.local/tasks/12-fix-login-flow");
        const started = await agentRequest(pi.relay, pi.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: taskDir,
            owner: { kind: "tracked", item },
            shape: { kind: "task", branch: { name: "12-fix-login-flow", start: "main", target: "main" } },
            workflow: { kind: "bugfix" },
        });
        assert.equal(started.type, "relations", JSON.stringify(started));
        const pullRequestRecorded = await agentRequest(pi.relay, pi.token, {
            type: "pull_request_recorded",
            directory: taskDir,
            repository: "me/repo",
            number: 77,
            url: "https://github.com/me/repo/pull/77",
            head: "12-fix-login-flow",
            target: "main",
        });
        assert.equal(pullRequestRecorded.type, "relations", JSON.stringify(pullRequestRecorded));
        const recorded = await c
            .wait(
                (m) => m.type === "context" && m.session === drafted.key && m.context.work?.current?.pull_request?.number === 77,
                10000,
            )
            .catch((e) => {
                throw new Error(`no recorded PR: ${JSON.stringify(contextsOf().at(-1)?.work).slice(0, 600)} (${e.message.slice(0, 80)})`);
            });
        assert.equal(recorded.context.work.current.pull_request.url, "https://github.com/me/repo/pull/77");
        // The recorder started no item; its tools starting #12 make it its current item: in its widgets and in the list.
        const taken = await c
            .wait((m) => m.type === "context" && m.session === recorder && m.context.work?.current?.item?.reference === "#12", 10000)
            .catch((e) => {
                throw new Error(`the recorder's widgets didn't follow its item (${e.message.slice(0, 80)})`);
            });
        assert.equal(taken.context.work.history, undefined, "one item: no History");
        const recorderEntry = (await c.req("sessions.list")).sessions.find((s) => s.key === recorder);
        assert.equal(recorderEntry.item?.id, "github:me/repo#12", "the list shows its current item");
        await c.req("session.unwatch", { session: drafted.key });
        await c.req("session.unwatch", { session: recorder });
        await c.req("session.stop", { session: recorder });

        // A failed first run in a new worker: discarding it removes the session; its worker stays. A trust question at
        // launch fails the launch step: the grant is committed right after the session is created, while its worker
        // step copies the repository (creation itself checked trust before).
        const { session: failing } = await c.req("session.create", {
            target: newSession(repo, "new_worker"), text: "hi", title: "Doomed",
        });
        mkdirSync(join(repo, ".piton"), { recursive: true });
        writeFileSync(join(repo, ".piton/config.toml"), '[sandbox]\npresets = ["rust"]\n');
        let doomed;
        for (let i = 0; i < 400 && doomed?.state !== "failed"; i++) {
            doomed = (await c.req("sessions.list")).sessions.find((s) => s.key === failing.key);
            await sleep(50);
        }
        assert.deepEqual([doomed.step, doomed.error.kind], ["launch", "trust_needed"]);
        assert.deepEqual(doomed.checkout, { kind: "worker", name: "doomed" });
        assert.ok(existsSync(join(ctx.root, "repo.workers", "doomed")));
        await c.req("session.discard", { session: failing.key });
        assert.ok(existsSync(join(ctx.root, "repo.workers", "doomed")), "discard leaves the worker");
        assert.ok(!(await c.req("sessions.list")).sessions.some((s) => s.key === failing.key));
        rmSync(join(repo, ".piton"), { recursive: true, force: true });

        // Deleting a worker: the check lists its sessions and what the deletion does to each; the deletion archives a
        // stopped session (out of the list, into History, not resumable) and stops a live one first.
        // Gone from its place, then from the list: the deletion goes on after its answer.
        const gonePath = async (path) => {
            for (let i = 0; i < 400; i++) {
                const { sessions } = await c.req("sessions.list");
                if (!existsSync(path) && !sessions.some((s) => s.workspace === path)) return;
                await sleep(50);
            }
            assert.fail(`${path} is still there`);
        };
        const fixWorker = join(ctx.root, "repo.workers", "fix-login");
        await c.req("session.stop", { session: second.key });
        for (let i = 0; i < 200 && (await c.req("sessions.list")).sessions.find((s) => s.key === second.key)?.state !== "stopped"; i++) await sleep(50);
        const check = await c.req("worker.delete_check", { path: fixWorker });
        assert.deepEqual(
            check.sessions.map((s) => [s.key, s.now, s.fate]).sort(),
            [[created.key, "idle", "archived"], [second.key, "stopped", "archived"]].sort(),
        );
        const none = { state: "listed", first: [], total: 0 };
        assert.deepEqual(check.leftovers, { changes: none, commits: none });
        // A stale confirmation is refused: a session added after the check wasn't seen.
        const late = await live(c, repo, { checkout: { worker: "fix-login" } });
        const stale = await c.req("worker.delete", { path: fixWorker, seen: check.seen });
        assert.equal(stale.refused.kind, "changed");
        assert.ok(existsSync(fixWorker));
        const fresh = await c.req("worker.delete_check", { path: fixWorker });
        const deleted = await c.req("worker.delete", { path: fixWorker, seen: fresh.seen });
        assert.deepEqual(deleted, { state: "deleting" });
        await gonePath(fixWorker);
        assert.ok(!existsSync(fixWorker));
        const listed = (await c.req("sessions.list")).sessions;
        for (const key of [created.key, second.key, late.key]) assert.ok(!listed.some((s) => s.key === key), `session ${key} left the list`);
        const history = (await c.req("project.sessions", { project: await projectID(c, repo) })).sessions;
        const archived = history.filter((s) => s.kind === "archived").map((s) => [s.key, s.worker]).sort();
        assert.deepEqual(archived, [[created.key, "fix-login"], [second.key, "fix-login"], [late.key, "fix-login"]].sort());
        const notResumable = await c.reqRaw("session.resume", { session: second.key });
        assert.equal(notResumable.ok, false);
        // An archived session deletes like any other: its record and its file.
        await c.req("session.delete", { session: second.key });
        assert.ok(!(await c.req("project.sessions", { project: await projectID(c, repo) })).sessions.some((s) => s.key === second.key));

        // "Delete all worker sessions": the item's worker goes with its sessions and their files.
        const itemPath = join(ctx.root, "repo.workers", "12-fix-login-flow");
        const itemFile = itemSession.pi_file;
        const itemCheck = await c.req("worker.delete_check", { path: itemPath });
        await c.req("worker.delete", { path: itemPath, seen: itemCheck.seen, delete_sessions: true });
        await gonePath(itemPath);
        assert.ok(!existsSync(itemPath));
        assert.ok(!existsSync(itemFile), "the session's conversation went with it");
        assert.ok(!(await c.req("project.sessions", { project: await projectID(c, repo) })).sessions.some((s) => s.key === drafted.key));

        // A worker deleted outside Piton: its stopped session is archived at the next resume instead of failing.
        const outside = await live(c, repo, { checkout: { worker: "doomed" } });
        await c.req("session.stop", { session: outside.key });
        for (let i = 0; i < 200 && (await c.req("sessions.list")).sessions.find((s) => s.key === outside.key)?.state !== "stopped"; i++) await sleep(50);
        rmSync(join(ctx.root, "repo.workers", "doomed"), { recursive: true, force: true });
        await c.req("session.resume", { session: outside.key });
        let gone;
        for (let i = 0; i < 200; i++) {
            gone = (await c.req("project.sessions", { project: await projectID(c, repo) })).sessions.find((s) => s.key === outside.key);
            if (gone?.kind === "archived") break;
            await sleep(50);
        }
        assert.equal(gone?.kind, "archived");

        // A worker deleted while its session resumes: the deletion waits for the launch, then stops the pi it started,
        // so no pi is left running in the deleted folder.
        const racePath = join(ctx.root, "repo.workers", "race");
        const race = await live(c, repo, { checkout: "new_worker", title: "Race" });
        await c.req("session.stop", { session: race.key });
        for (let i = 0; i < 200 && (await c.req("sessions.list")).sessions.find((s) => s.key === race.key)?.state !== "stopped"; i++) await sleep(50);
        const raceCheck = await c.req("worker.delete_check", { path: racePath });
        await c.req("session.resume", { session: race.key });
        // The session was stopped when the user looked. Still launching, it's busy, so they're asked again; a launch that
        // was over by then left it idle, which is no surprise.
        let raced = await c.req("worker.delete", { path: racePath, seen: raceCheck.seen });
        if (raced.refused) {
            assert.equal(raced.refused.kind, "changed", JSON.stringify(raced));
            const launching = await c.req("worker.delete_check", { path: racePath });
            raced = await c.req("worker.delete", { path: racePath, seen: launching.seen });
        }
        assert.deepEqual(raced, { state: "deleting" });
        await gonePath(racePath);
        assert.ok(!existsSync(racePath));
        const after = (await c.req("sessions.list")).sessions;
        assert.ok(!after.some((s) => s.key === race.key), "no live pi left for it");
        assert.ok(
            (await c.req("project.sessions", { project: await projectID(c, repo) })).sessions.some((s) => s.key === race.key && s.kind === "archived"),
        );

        // A worker removed by hand while the daemon is down, with a live session in it: at the next start the session
        // is archived, and no pi is launched in the missing folder.
        const downPath = join(ctx.root, "repo.workers", "down");
        const down = await live(c, repo, { checkout: "new_worker", title: "Down" });
        c.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        rmSync(downPath, { recursive: true, force: true });
        ctx.daemon = await startDaemon(ctx);
        const d = viewClient(ctx, "mac");
        const afterStart = (await d.req("project.sessions", { project: await projectID(d, repo) })).sessions;
        assert.equal(afterStart.find((s) => s.key === down.key)?.kind, "archived");
        assert.ok(!(await d.req("sessions.list")).sessions.some((s) => s.key === down.key));
        assert.ok(!readFileSync(join(ctx.dir, "piton.log"), "utf8").includes(`session ${down.key}: resuming`), "not resumed");
        d.close();
        },
    },

    "the creation route from the CLI: not limited by roots; the apps don't resume what's outside them": {
        setup: { roots: false },
        async run(ctx) {
        const start = (args) =>
            new Promise((res) => {
                const p = spawn(piton, pitonArgs(ctx.dir, ["start", ...args]), { env: ctx.env, stdio: ["ignore", "pipe", "pipe"] });
                let out = "";
                let err = "";
                p.stdout.on("data", (d) => (out += d));
                p.stderr.on("data", (d) => (err += d));
                p.on("exit", (code) => res({ code, out, err }));
            });
        // No roots at all: the CLI still saves a draft (--draft), and starts a session.
        mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
        writeFileSync(join(ctx.ws, ".piton/config.local.toml"), '[sessions.defaults]\ncheckout="source"\nruntime="host"\nmodels="team"\n[models.profiles.team]\nmain="faux/faux-2:low"\nreviewer="@main:high"\n');
        const drafted = await start([ctx.ws, "--prompt", "later", "--draft"]);
        assert.equal(drafted.code, 0, drafted.err);
        assert.match(drafted.out, /^drafted \S+/);
        const submitted = await start([ctx.ws, "--source", "--host", "--title", "From the CLI", "--prompt", "hi"]);
        assert.equal(submitted.code, 0, submitted.err);
        assert.match(submitted.out, /^started \d+ in /);
        const c = viewClient(ctx, "phone");
        const sessions = async () => (await c.req("sessions.list")).sessions;
        let cli;
        for (let i = 0; i < 200 && cli?.state !== "live"; i++) {
            cli = (await sessions()).find((s) => s.title === "From the CLI");
            await sleep(50);
        }
        assert.equal(cli.state, "live");
        const saved = (await c.req("drafts.list")).drafts[0].target;
        assert.deepEqual([saved.checkout.kind, saved.runtime, saved.choice.model, saved.choice.reviewers[0].thinking],
            ["source", "host", "faux/faux-2", "high"]);
        const opposite = await start([ctx.ws, "--new-worker", "--sandbox", "--prompt", "override", "--draft"]);
        assert.equal(opposite.code, 0, opposite.err);
        const override = (await c.req("drafts.list")).drafts.find(d => plainOf(d.text) === "override");
        assert.deepEqual([override.target.checkout.kind, override.target.runtime], ["new_worker", "sandbox"]);
        await c.req("draft.save", { draft: override.key, target: override.target, text: "", at: Date.now() + 1000 });
        for (const flags of [["--source", "--new-worker"], ["--host", "--sandbox"]]) {
            assert.equal((await start([ctx.ws, ...flags, "--prompt", "conflict", "--draft"])).code, 2);
        }
        const file = cli.pi_file;
        assert.ok(file);
        assert.deepEqual(
            (await c.req("drafts.list")).drafts.map((d) => plainOf(d.text)),
            ["later"],
            "the draft is listed for the apps",
        );
        // Stopped, it's outside the apps' roots: they can't resume it, by key or by file.
        await c.req("session.stop", { session: cli.key });
        for (let i = 0; i < 100 && (await sessions()).find((s) => s.key === cli.key).state !== "stopped"; i++) await sleep(50);
        const byKey = await c.reqRaw("session.resume", { session: cli.key });
        assert.equal(byKey.ok, false);
        assert.match(byKey.error, /no project folders configured/);
        const { project } = (await sessions()).find((s) => s.key === cli.key);
        const byFile = await c.reqRaw("session.resume", { project: project.id, file });
        assert.equal(byFile.ok, false);
        c.close();
        },
    },

    "the queue: shown, edited, removed, switched, and delivered at pi's boundaries": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            await c.req("sessions.subscribe");
            const key = await settled(c, ctx.ws);
            const text = (i) => (typeof i.content === "string" ? i.content : i.content.find((b) => b.type === "text")?.text);
            const queue = () => c.model(key).state?.queue?.messages ?? [];
            const users = () => c.model(key).items.filter((i) => i.type === "user").map((i) => [text(i), i.delivery ?? null]);

            // A tool call keeps the run busy: everything sent meanwhile waits in the daemon's queue, shown in the state.
            await c.req("session.send", { session: key, message_id: "q-run", text: "tool" });
            await c.wait(() => c.model(key).items.some((i) => i.type === "tool" && i.status === "running"), 20000);
            for (const [id, text, mode] of [["q1", "first steer", "steer"], ["q2", "second steer", "steer"], ["q3", "a follow-up", "follow_up"], ["q4", "dropped", "follow_up"], ["q5", "switched", "follow_up"]]) {
                await c.req("session.send", { session: key, message_id: id, text, mode });
            }
            // The steers are one message, as they'll be sent, which both sends landed as.
            await c.wait(() => queue().some((m) => m.text === "switched"));
            assert.deepEqual(queue().map((m) => [m.lane, m.text, m.state, m.message_ids]), [
                ["steer", "first steer\n\nsecond steer", "waiting", ["q1", "q2"]],
                ["follow_up", "a follow-up", "waiting", ["q3"]],
                ["follow_up", "dropped", "waiting", ["q4"]],
                ["follow_up", "switched", "waiting", ["q5"]],
            ]);
            await c.wait(() => (c.model(key).state?.arriving ?? []).length === 0);
            const id = (t) => queue().find((m) => m.text === t).id;
            // Removed and switched; a message that's gone is refused with its code.
            const dropped = id("dropped");
            assert.deepEqual(await c.req("queue.remove", { session: key, message: dropped }), {});
            const again = await c.req("queue.remove", { session: key, message: dropped });
            assert.equal(again.refused.code, "already_sent", JSON.stringify(again));
            await c.req("queue.switch", { session: key, message: id("switched") });
            const steers = "first steer\n\nsecond steer\n\nswitched";
            await c.wait(() => queue().some((m) => m.text === steers));
            // Opened in the prompt box, which had text: the box shows it, and it's held there.
            await c.req("draft.save", { draft: "box-1", target: { kind: "session", session: key }, text: "half-written", at: Date.now() });
            const opened = await c.req("queue.edit", { session: key, message: id(steers), draft: "box-1" });
            assert.equal(plainOf(opened.draft.text), steers);
            await c.wait(() => queue().find((m) => m.text === steers)?.state === "editing");
            const busy = await c.req("queue.remove", { session: key, message: id(steers) });
            assert.equal(busy.refused.code, "being_edited");

            // The tool ends: the agent waits there, and the state says so.
            await c.wait(() => c.model(key).state?.run?.doing?.type === "paused_for_edit", 20000);
            await sleep(500);
            assert.equal(c.model(key).state.status, "working");
            assert.ok(!users().some(([, delivery]) => delivery), "nothing delivered");
            assert.deepEqual(queue().map((m) => [m.lane, m.text, m.state]), [
                ["steer", steers, "editing"],
                ["follow_up", "a follow-up", "waiting"],
            ]);

            // Saved from the box (⌥↩ too keeps its lane): it goes at that boundary, then the follow-up when the same run
            // would stop.
            // Without the box's key, as a box sends a text-only message: the box gets its text back under its own key.
            const sent = await c.req("session.send", { session: key, message_id: "q-edit", text: "steers, edited", mode: "follow_up" });
            assert.equal(sent.disposition, "edited", JSON.stringify(sent));
            assert.equal(plainOf(sent.draft?.text), "half-written", "the box gets back what it had");
            assert.equal(sent.draft?.key, "box-1");
            await c.wait(() => queue().length === 0 && users().some(([t]) => t === "a follow-up") && c.model(key).state?.status === "idle", 30000);
            assert.deepEqual(users().slice(-3), [
                ["tool", null],
                ["steers, edited", "steer"],
                ["a follow-up", "follow_up"],
            ]);

            // Opened and cancelled after the run ended: it goes as it would have.
            await c.req("session.send", { session: key, message_id: "q-slow0", text: "slow 60" });
            await c.wait(() => c.model(key).items.some((i) => i.type === "assistant" && i.streaming), 20000);
            await c.req("session.send", { session: key, message_id: "q-later", text: "later", mode: "follow_up" });
            await c.wait(() => queue().length === 1);
            await c.req("queue.edit", { session: key, message: id("later"), draft: "box-1" });
            await c.wait(() => c.model(key).state?.status === "idle", 20000);
            assert.equal(queue()[0]?.state, "editing", "held while open");
            const cancelled = await c.req("queue.cancel_edit", { session: key, draft: "box-1" });
            assert.equal(cancelled.gone?.session, key, "the messages sent since emptied the box");
            await c.wait(() => users().some(([t]) => t === "later") && c.model(key).state?.status === "idle", 20000);
            assert.equal(queue().length, 0);

            // An abort keeps what waits; sending it later runs it.
            await c.req("session.send", { session: key, message_id: "q-slow", text: "slow 400" });
            await c.wait(() => c.model(key).items.some((i) => i.type === "assistant" && i.streaming), 20000);
            await c.req("session.send", { session: key, message_id: "q-kept", text: "kept", mode: "follow_up" });
            await c.wait(() => queue().length === 1);
            // While the agent works, Send Now can't make it go sooner: refused, and not offered.
            assert.equal(queue()[0].sendable, false);
            const early = await c.req("queue.send", { session: key, message: id("kept") });
            assert.equal(early.refused?.code, "agent_working", JSON.stringify(early));
            await c.req("session.abort", { session: key });
            await c.wait(() => c.model(key).state?.status === "idle" && queue()[0]?.state === "paused" && queue()[0]?.sendable, 20000);
            await sleep(500);
            assert.equal(queue().length, 1, "nothing sent by itself");
            await c.req("queue.send", { session: key, message: id("kept") });
            await c.wait(() => users().some(([t]) => t === "kept") && c.model(key).state?.status === "idle", 20000);
            assert.equal(queue().length, 0);

            // Stopped during a tool, whose turn pi ends as any other: a waiting steer is kept too, not delivered into the
            // stopped run.
            await c.req("session.send", { session: key, message_id: "q-tool", text: "tool" });
            await c.wait(() => c.model(key).items.some((i) => i.type === "tool" && i.status === "running"), 20000);
            await c.req("session.send", { session: key, message_id: "q-stopped", text: "stopped steer", mode: "steer" });
            await c.wait(() => queue().length === 1);
            await c.req("session.abort", { session: key });
            await c.wait(() => c.model(key).state?.status === "idle", 20000);
            assert.deepEqual(queue().map((m) => [m.text, m.state]), [["stopped steer", "paused"]]);
            assert.ok(!users().some(([t]) => t === "stopped steer"), "not delivered");
            await c.req("queue.remove", { session: key, message: id("stopped steer") });

            // A new message after an abort resumes what the abort kept: it goes when the new run would stop.
            await c.req("session.send", { session: key, message_id: "q-slow2", text: "slow 400" });
            await c.wait(() => c.model(key).items.filter((i) => i.type === "assistant" && i.streaming).length > 0, 20000);
            await c.req("session.send", { session: key, message_id: "q-kept2", text: "kept again", mode: "follow_up" });
            await c.wait(() => queue().length === 1);
            await c.req("session.abort", { session: key });
            await c.wait(() => c.model(key).state?.status === "idle" && queue()[0]?.state === "paused", 20000);
            await c.req("session.send", { session: key, message_id: "q-new", text: "a new one" });
            await c.wait(() => users().some(([t]) => t === "kept again") && c.model(key).state?.status === "idle", 20000);
            assert.deepEqual(users().slice(-2), [["a new one", null], ["kept again", "follow_up"]]);
            assert.equal(queue().length, 0);
            c.close();
        },
    },

    "the queue: the agent waits at a turn's end while a steer is edited, until it's cancelled, emptied, or stopped": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            await c.req("sessions.subscribe");
            const key = await settled(c, ctx.ws);
            const state = () => c.model(key).state;
            const queue = () => state()?.queue?.messages ?? [];
            const text = (i) => (typeof i.content === "string" ? i.content : i.content.find((b) => b.type === "text")?.text);
            const items = (type) => c.model(key).items.filter((i) => i.type === type);
            const lastUser = () => text(items("user").at(-1));
            const paused = () => state()?.run?.doing?.type === "paused_for_edit";
            const idle = () => c.wait(() => state()?.status === "idle", 20000);
            let sends = 0;
            const send = (text, mode) => c.req("session.send", { session: key, message_id: `w-${++sends}`, text, mode });
            // A run whose tool is running, with `message` queued and open in the prompt box.
            const editing = async (message, mode = "steer") => {
                const before = items("tool").length;
                await send("tool");
                await c.wait(() => items("tool").length > before && items("tool").at(-1).status === "running", 20000);
                await send(message, mode);
                await c.wait(() => queue().length === 1);
                await c.req("queue.edit", { session: key, message: queue()[0].id, draft: "box-w" });
            };
            const cancel = () => c.req("queue.cancel_edit", { session: key, draft: "box-w" });

            // Cancelled: the original goes at that boundary, joined by a steer that came meanwhile (from an attached
            // client, as pi.nvim: the box's own send would save the edit).
            await editing("original");
            await c.wait(paused, 20000);
            const attached = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.ws, env: ctx.env, stdio: ["pipe", "ignore", "ignore"] });
            attached.stdin.write(`${JSON.stringify({ type: "prompt", id: "a-1", message: "meanwhile", streamingBehavior: "steer" })}\n`);
            await c.wait(() => queue().length === 2, 20000);
            assert.deepEqual(queue().map((m) => [m.text, m.state]), [["original", "editing"], ["meanwhile", "waiting"]]);
            assert.ok(paused());
            await cancel();
            await c.wait(() => lastUser() === "original\n\nmeanwhile", 20000);
            await idle();
            attached.stdin.end();

            // Saved empty: removed, and the run goes on.
            await editing("unwanted");
            await c.wait(paused, 20000);
            await send("");
            await idle();
            assert.equal(lastUser(), "tool");
            assert.equal(queue().length, 0);
            assert.match(text(items("assistant").at(-1)), /^tool finished/);

            // An edit that ends before the turn does pauses nothing, and neither does a follow-up's.
            const from = c.lines.length;
            await editing("early");
            await cancel();
            await c.wait(() => lastUser() === "early", 20000);
            await idle();
            await editing("later", "follow_up");
            await idle();
            assert.equal(queue()[0].state, "editing");
            await cancel();
            await c.wait(() => lastUser() === "later", 20000);
            await idle();
            assert.ok(!c.lines.slice(from).some((m) => m.change?.state?.run?.doing?.type === "paused_for_edit"));

            // Stopped during the pause: at once, and the steer is kept.
            await editing("kept");
            await c.wait(paused, 20000);
            const stopping = Date.now();
            await c.req("session.abort", { session: key });
            await idle();
            assert.ok(Date.now() - stopping < 5000, `${Date.now() - stopping} ms`);
            await cancel();
            await c.wait(() => queue()[0]?.state === "paused");
            await sleep(300);
            assert.equal(queue()[0].text, "kept");
            assert.equal(lastUser(), "tool", "not delivered");
            await c.req("queue.remove", { session: key, message: queue()[0].id });

            // Restarted during the pause: pi exits by itself, well before it would be terminated (15 s).
            await editing("lost");
            await c.wait(paused, 20000);
            const restarting = Date.now();
            assert.deepEqual(await c.req("session.restart", { session: key, interrupt: true }), { state: "restarted" });
            assert.ok(Date.now() - restarting < 10000, `${Date.now() - restarting} ms`);
            c.close();
        },
    },

    "a send is tagged with its message_id where it lands: its user item, or its queue entry": {
        setup: { queue: true },
        async run(ctx) {
            const c = viewClient(ctx, "mac");
            await c.req("sessions.subscribe");
            const key = await settled(c, ctx.ws);
            const state = () => c.model(key).state;
            const tagged = (id) => c.model(key).items.some((i) => i.type === "user" && i.message_id === id);

            // Idle: it starts a run, and its user item carries its id. The reply's point is the view's, and the state the
            // client has at that point shows the send: arriving, or landed.
            const first = await c.req("session.send", { session: key, message_id: "t-run", text: "slow 60" });
            const snapshot = c.lines.find((m) => m.type === "snapshot" && m.session === key);
            assert.equal(first.view, snapshot.view, JSON.stringify(first));
            await c.wait(() => c.lines.some((m) => m.session === key && m.seq === first.seq));
            const upTo = c.lines.filter((m) => m.session === key && (m.type !== "change" || m.seq <= first.seq));
            const shown = upTo.some((m) => m.type === "change" && m.change.item?.message_id === "t-run");
            const stateAt = upTo.findLast((m) => m.type === "snapshot" || m.change?.op === "state");
            const arriving = (stateAt.state ?? stateAt.change.state).arriving ?? [];
            assert.ok(shown || arriving.includes("t-run"), JSON.stringify({ first, arriving }));
            await c.wait(() => tagged("t-run"), 20000);
            await c.wait(() => c.model(key).items.some((i) => i.type === "assistant" && i.streaming), 20000);

            // During the run: queued, and its queue entry carries its id; nothing is left arriving.
            await c.req("session.send", { session: key, message_id: "t-queued", text: "later", mode: "follow_up" });
            await c.wait(() => state()?.queue?.messages?.some((m) => m.message_ids?.includes("t-queued")));
            await c.wait(() => (state()?.arriving ?? []).length === 0);
            // Delivered from the queue: the hand-off's item isn't the send's (the queue entry was).
            await c.wait(() => state()?.status === "idle" && (state()?.queue?.messages ?? []).length === 0, 30000);

            // Two sends back to back: the second is taken by the queue extension before the first's run is seen to
            // start, and still lands as its queue entry, never dropped meanwhile.
            const a = c.req("session.send", { session: key, message_id: "t-a", text: "slow 60" });
            const b = c.req("session.send", { session: key, message_id: "t-b", text: "second" });
            await Promise.all([a, b]);
            await c.wait(() => tagged("t-a"), 20000);
            await c.wait(() => tagged("t-b") || state()?.queue?.messages?.some((m) => m.message_ids?.includes("t-b")), 20000);
            await c.wait(() => state()?.status === "idle" && (state()?.arriving ?? []).length === 0, 30000);
            c.close();
        },
    },

    async "previews: an agent shows a mockup, its revisions are kept, and it goes with its session"(ctx) {
        let c = viewClient(ctx, "mac");
        const key = await settled(c, ctx.ws);
        const file = join(ctx.dir, "cards.html");
        writeFileSync(file, "<p>first");
        const list = join(ctx.dir, "list.html");
        writeFileSync(list, "<p>list");
        const show = async (id, variants) => {
            const text = `call show_mockup ${JSON.stringify({ title: "Settings page", variants })}`;
            await c.req("session.send", { session: key, message_id: id, text });
            const shown = () => c.model(key).items.filter((i) => i.type === "tool" && i.name === "show_mockup");
            await c.wait(() => c.model(key).state?.status === "idle" && shown().some((i) => i.view?.revision === Number(id.at(-1))), 20000);
            return shown().at(-1);
        };
        const mark = async (client = c) => (await client.req("sessions.list")).sessions.find((s) => s.key === key).previews;
        const page = async (client, at) => Buffer.from((await client.req("preview.page", at)).data, "base64").toString();

        assert.equal(await mark(), undefined);
        const item = await show("show-1", [{ name: "Cards", file }]);
        const { preview } = item.view;
        assert.deepEqual(item.view, { type: "preview", preview, revision: 1, title: "Settings page", variants: ["Cards"] });
        assert.deepEqual(item.actions, [{ type: "showed", title: "Settings page" }]);
        assert.deepEqual(await mark(), { newest: { preview, revision: 1 }, unseen: true, changes: 0 });

        // The file changes: what's kept doesn't, until it's shown again.
        writeFileSync(file, "<p>second");
        assert.equal(await page(c, { preview, revision: 1, variant: 0 }), "<p>first");
        assert.deepEqual(await mark(), { newest: { preview, revision: 1 }, unseen: false, changes: 0 });
        await show("show-2", [{ name: "Cards", file }, { name: "List", file: list }]);
        assert.deepEqual(await mark(), { newest: { preview, revision: 2 }, unseen: true, changes: 0 });

        // Another device, after the daemon restarted.
        c.close();
        ctx.daemon.kill("SIGTERM");
        await ctx.daemon.exited;
        ctx.daemon = await startDaemon(ctx);
        c = viewClient(ctx, "phone", "iphone");
        const { previews } = await c.req("previews.list", { session: key });
        assert.deepEqual(
            previews.map((p) => [p.id, p.title, p.seen, p.revisions.map((r) => [r.number, r.variants.map((v) => [v.name, v.content.kind])])]),
            [[preview, "Settings page", 1, [[1, [["Cards", "page"]]], [2, [["Cards", "page"], ["List", "page"]]]]]],
        );
        assert.equal(await page(c, { preview, revision: 1, variant: 0 }), "<p>first");
        assert.equal(await page(c, { preview, revision: 2, variant: 0 }), "<p>second");
        assert.equal(await page(c, { preview, revision: 2, variant: 1 }), "<p>list");
        const missing = await c.reqRaw("preview.page", { preview, revision: 2, variant: 2 });
        assert.match(missing.error, /isn't kept/);

        // Deleted with its session, its files too.
        const pages = join(ctx.state, "previews");
        assert.equal(readdirSync(pages).length, 2);
        await waitLive(c, key);
        await c.req("session.stop", { session: key });
        await c.req("session.delete", { session: key });
        assert.deepEqual(readdirSync(pages), []);
        assert.match((await c.reqRaw("preview.page", { preview, revision: 1, variant: 0 })).error, /isn't kept/);
        c.close();
    },

    "comments: a mockup's drafts go to its agent together, come back when their message is removed, and go with a pick": {
        setup: { queue: true },
        async run(ctx) {
            let c = viewClient(ctx, "mac");
            const key = await settled(c, ctx.ws);
            const state = () => c.model(key).state;
            const queue = () => state()?.queue?.messages ?? [];
            const idle = () => c.wait(() => state()?.status === "idle", 20000);
            const file = join(ctx.dir, "cards.html");
            writeFileSync(file, "<button id=save>Save</button>");
            const call = async (id, tool, args) => {
                await c.req("session.send", { session: key, message_id: id, text: `call ${tool} ${JSON.stringify(args)}` });
            };
            const calls = (name) => c.model(key).items.filter((i) => i.type === "tool" && i.name === name && i.status !== "running");
            const variants = [{ name: "Cards", file }, { name: "List", file }];
            await call("c-show", "show_mockup", { title: "Settings page", variants });
            await c.wait(() => calls("show_mockup").length === 1, 20000);
            await idle();
            const { preview } = calls("show_mockup")[0].view;

            const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1]).toString("base64");
            const target = {
                kind: "element", on: "page", tag: "button", role: "button", name: "Save", selector: "#save",
                bounds: { x: 1, y: 2, width: 30, height: 20 },
            };
            const comment = (key, text, more = {}) => ({
                preview, revision: 1, variant: 0, key, size: { name: "mobile", width: 390, height: 844 }, target, text, picture: png, ...more,
            });
            const comments = async () => (await c.req("previews.list", { session: key })).previews[0].comments;
            const states = async () => (await comments()).map((m) => [m.number, m.state.kind]);
            const changes = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key).previews.changes;

            assert.match((await c.reqRaw("comments.send", { preview })).error, /no comment/);
            assert.deepEqual(await c.req("comment.add", comment("k1", "Bigger")), { number: 1 });
            // Its reply lost, it's sent again.
            assert.deepEqual(await c.req("comment.add", comment("k1", "Bigger")), { number: 1 });
            assert.deepEqual(await c.req("comment.add", comment("k2", "Why?", { variant: 1, target: { kind: "position", on: "page", x: 5, y: 6 } })), { number: 2 });
            await c.req("comment.edit", { preview, number: 1, text: "Much bigger" });
            assert.match((await c.reqRaw("comment.add", comment("k3", "x", { variant: 2 }))).error, /isn't kept/);
            assert.match((await c.reqRaw("comment.add", comment("k3", "x", { picture: "cG5n" }))).error, /PNG/);
            assert.deepEqual(await states(), [[1, "draft"], [2, "draft"]]);

            // The prompt box has text, which isn't theirs to take.
            await c.req("draft.save", { draft: "box-c", target: { kind: "session", session: key }, text: "half-written", at: Date.now() });
            const draft = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key).draft;
            await c.req("session.send", { session: key, message_id: "c-run", text: "slow 400" });
            await c.wait(() => c.model(key).items.some((i) => i.type === "assistant" && i.streaming), 20000);
            await c.req("draft.save", { draft: "box-c", target: { kind: "session", session: key }, text: "half-written", at: Date.now() });
            const before = await changes();
            await c.req("comments.send", { preview });
            await c.wait(() => queue().length === 1);
            assert.ok((await changes()) > before);
            assert.deepEqual(await states(), [[1, "sent"], [2, "sent"]]);
            assert.match((await c.reqRaw("comment.edit", { preview, number: 1, text: "late" })).error, /already sent/);
            assert.ok(await draft(), "the prompt box keeps its text");
            const [waiting] = queue();
            assert.match(waiting.text, /Comment 1.*button "Save".*#save[^]*Much bigger[^]*Comment 2.*5, 6[^]*Why\?/);
            assert.equal(waiting.images.length, 2);

            // Removed from the queue, the agent never gets them: they're drafts again, also after an edit was cancelled.
            await c.req("queue.edit", { session: key, message: waiting.id, draft: "box-c" });
            // More of them sent meanwhile are a message of their own: the one open in the box stays open there.
            assert.deepEqual(await c.req("comment.add", comment("k5", "One more")), { number: 3 });
            await c.req("comments.send", { preview });
            await c.wait(() => queue().length === 2);
            assert.deepEqual(queue().map((m) => m.state), ["editing", "waiting"]);
            assert.equal(queue()[0].text, waiting.text);
            await c.req("queue.remove", { session: key, message: queue()[1].id });
            assert.deepEqual(await states(), [[1, "sent"], [2, "sent"], [3, "draft"]]);
            await c.req("comment.delete", { preview, number: 3 });
            await c.req("queue.cancel_edit", { session: key, draft: "box-c" });
            await c.req("queue.remove", { session: key, message: waiting.id });
            assert.deepEqual(await states(), [[1, "draft"], [2, "draft"]]);

            // Left in the queue by a session that ends.
            await c.req("comments.send", { preview });
            await c.wait(() => queue().length === 1);
            assert.deepEqual(await states(), [[1, "sent"], [2, "sent"]]);
            await c.req("session.restart", { session: key, interrupt: true });
            await waitLive(c, key);
            assert.deepEqual(await states(), [[1, "draft"], [2, "draft"]]);
            await c.req("comment.delete", { preview, number: 2 });

            // Sent to an idle agent, it's a message from the user, with its picture.
            await c.req("session.watch", { session: key });
            await idle();
            await c.req("comments.send", { preview });
            const sent = () => c.model(key).items.findLast((i) => i.type === "user" && JSON.stringify(i.content).includes("Comment 1"));
            await c.wait(() => sent(), 20000);
            await idle();
            assert.deepEqual(await states(), [[1, "sent"]]);

            // The agent says what it did, and only about comments it has.
            await call("c-bad", "show_mockup", { title: "Settings page", variants, addressed: [{ comment: 9, did: "x" }] });
            await c.wait(() => calls("show_mockup").length === 2, 20000);
            await idle();
            assert.equal(calls("show_mockup")[1].status, "error");
            await call("c-next", "show_mockup", { title: "Settings page", variants, addressed: [{ comment: 1, did: "Made it wider" }] });
            await c.wait(() => calls("show_mockup").length === 3, 20000);
            await idle();
            assert.equal(calls("show_mockup")[2].view.revision, 2, "the refused one kept nothing");
            const { at: _, ...answered } = (await comments())[0].state;
            assert.deepEqual(answered, { kind: "answered", revision: 2, text: "Made it wider" });

            // A pick waits, and a draft goes with the answer.
            assert.deepEqual(await c.req("comment.add", comment("k4", "Less shadow", { revision: 2 })), { number: 2 });
            await call("c-pick", "pick_variant", { title: "Settings page", question: "Which one?" });
            await c.wait(() => state()?.question?.title === "Which one?", 20000);
            const { question } = state();
            assert.deepEqual(question.subject, { kind: "preview", preview, revision: 2, title: "Settings page" });
            await c.req("session.answer", { session: key, question: question.id, answer: { answer: "send", fields: { variant: { option: "List" } } } });
            await c.wait(() => calls("pick_variant").length === 1, 20000);
            const out = await c.req("session.tool_output", { session: key, call_id: calls("pick_variant")[0].call_id });
            assert.match(JSON.stringify(out.content), /List.*Less shadow/);
            assert.deepEqual(await states(), [[1, "answered"], [2, "sent"]]);
            await idle();

            // Kept over a restart of the daemon, and gone with the session.
            c.close();
            ctx.daemon.kill("SIGTERM");
            await ctx.daemon.exited;
            ctx.daemon = await startDaemon(ctx);
            c = viewClient(ctx, "phone", "iphone");
            assert.deepEqual(await states(), [[1, "answered"], [2, "sent"]]);
            c.close();
        },
    },

    "workspaces: without roots, the apps can't browse or start sessions": {
        setup: { roots: false },
        async run(ctx) {
            const c = viewClient(ctx, "phone");
            const tree = await c.reqRaw("workspaces.tree");
            assert.equal(tree.ok, false);
            assert.match(tree.error, /no project folders configured/);
            const start = await c.reqRaw("session.create", { target: newSession(ctx.ws), text: "hi" });
            assert.equal(start.ok, false);
            assert.match(start.error, /no project folders configured/);
            c.close();
        },
    },
};

await runCases(tests, (test, dir) => {
    const { setup: options, run } = typeof test === "function" ? { run: test } : test;
    return withDaemon(setup(dir, options), run);
});
