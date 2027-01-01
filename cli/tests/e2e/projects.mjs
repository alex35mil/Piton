// End-to-end tests of projects and their folders: which clone a session ran in, clones Piton has no record of, a project
// that's only known, and what a moved folder does.
// Usage (in cli/): cargo build && node tests/e2e/projects.mjs, or `mise run cli:test:sockets`.
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { liveSession, projectID } from "./config.mjs";
import { agentRequest, cli, git, pausedCheckout, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const socket = (ctx) => join(ctx.dir, "state/piton.sock");
/// The rows `query` gives, each its columns joined with `|`.
const rows = (ctx, query) => {
    const db = join(ctx.dir, "state/piton.db");
    return execFileSync("sqlite3", ["-cmd", ".timeout 5000", db, query]).toString().trim().split("\n").filter(Boolean);
};
const trust = async (ctx, cwd) => {
    const status = await cli(ctx, ["trust", "status", "--json"], cwd);
    await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants), "--repository", String(status.json.repository)], cwd);
};
const create = async (ctx, name, item) => {
    const made = await cli(ctx, ["worker", "create", name, ...(item ? ["--item-id", item] : []), "--json"]);
    assert.equal(made.code, 0, made.err);
    return made.json.worker;
};
const entry = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};
/// A stopped session in `source`'s checkout, with a conversation.
const stopped = async (c, source, checkout) => {
    const session = await liveSession(c, source, { prompt: "hi", checkout });
    assert.equal(session.state, "live", JSON.stringify(session));
    await until(async () => (await entry(c, session.key)).status === "idle", "it didn't settle");
    await c.req("session.stop", { session: session.key });
    await until(async () => (await entry(c, session.key)).state === "stopped", "it didn't stop");
    return session.key;
};
/// A session in a worker whose first launch failed, with its prompt kept as its draft: it never had a conversation.
const neverRan = async (c, source, name) => {
    const choice = { model: "nowhere/none", reviewers: [{ kind: "follow" }] };
    const gates = { plan: false, submit: true, ship: true };
    const target = { kind: "new_session", project: source, checkout: { kind: "worker", name }, runtime: "host", choice, gates };
    const { key } = (await c.req("session.create", { target, text: "keep me", title: name })).session;
    await until(async () => (await entry(c, key)).state === "failed", "it didn't fail");
    assert.ok((await entry(c, key)).draft, "its prompt is kept");
    return key;
};

await runCases({
    async "each archived session names the clone it ran in, whatever has its name later"(ctx) {
        await trust(ctx);
        let c = viewClient(socket(ctx));
        const items = ["github:o/r#1", "github:o/r#2"];
        const keys = [];
        for (const item of items) {
            const worker = await create(ctx, "fix", item);
            keys.push(await stopped(c, ctx.source, { worker: "fix" }));
            assert.equal((await cli(ctx, ["worker", "delete", worker.path, "--json"])).code, 0);
            await until(async () => (await entry(c, keys.at(-1))) === undefined, "it wasn't archived");
        }
        const ran = () => rows(ctx, "SELECT s.id, f.item, f.state, f.name FROM sessions s JOIN project_folders f ON f.id = s.folder ORDER BY s.id");
        const expected = keys.map((key, n) => `${key}|${items[n]}|deleted|fix`);
        assert.deepEqual(ran(), expected);
        assert.equal(new Set(rows(ctx, "SELECT folder FROM sessions")).size, 2, "two clones, not one");
        c.close();
        await ctx.restart();
        assert.deepEqual(ran(), expected, "after a restart too");
        // What's deleted is nobody's: not listed, and a new worker of that name isn't for an earlier one's item.
        c = viewClient(socket(ctx));
        const project = await projectID(c, ctx.source);
        assert.deepEqual((await c.req("project.workers", { project })).workers, []);
        const third = await create(ctx, "fix");
        const [listed] = (await c.req("project.workers", { project })).workers;
        assert.deepEqual([listed.path, listed.item_id], [third.path, undefined]);
        c.close();
    },

    async "a clone Piton has no record of has a number, and is as unrecorded as before"(ctx) {
        await trust(ctx);
        const worker = await create(ctx, "mine", "github:o/r#5");
        rows(ctx, "DELETE FROM project_folders WHERE kind = 'clone'");
        const c = viewClient(socket(ctx));
        const project = await projectID(c, ctx.source);
        const list = async () => (await c.req("project.workers", { project })).workers;
        const [first] = await list();
        const unrecorded = { kind: "default", branch: "main", why: "unrecorded" };
        assert.deepEqual([first.name, first.item_id, first.base], ["mine", undefined, unrecorded]);
        assert.equal((await list())[0].id, first.id, "the same one each time");
        const info = (await cli(ctx, ["worker", "info", worker.path, "--json"])).json.worker;
        assert.deepEqual([info.item_id, info.base], [null, unrecorded]);
        // A session there starts an Epic: its worker is still nobody's.
        const { token, relay } = await piSession(c, ctx.source, { worker: "mine" });
        await agentRequest(relay, token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/9-e"),
            owner: { kind: "tracked", item: { id: "github:o/r#9", reference: "#9", title: "Epic 9" } },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        await until(async () => (await c.req("sessions.list")).chats.some((chat) => chat.scope.kind === "parent" && chat.session), "it isn't in its chat");
        assert.equal((await list())[0].item_id, undefined);
        assert.deepEqual(rows(ctx, "SELECT coalesce(item, 'none'), coalesce(base, 'none') FROM project_folders WHERE kind = 'clone'"), ["none|none"]);
        const check = await c.req("worker.delete_check", { path: worker.path });
        assert.equal(check.state, "ready", JSON.stringify(check));
        assert.deepEqual([check.chat?.name, check.chat?.fate], ["Epic 9", "stays"], "the chat that runs there is named");
        assert.deepEqual(await c.req("worker.delete", { path: worker.path, seen: check.seen }), { state: "deleting" });
        await until(async () => !existsSync(worker.path) && (await list()).length === 0, "it wasn't deleted");
        assert.ok((await c.req("sessions.list")).chats.some((chat) => chat.chat === check.chat.chat), "the chat stays: the worker was nobody's");
        c.close();
    },

    async "the Assistant's session has no project, and starting it makes none"(ctx) {
        const c = viewClient(socket(ctx));
        const { chat } = await c.req("chat.open", { scope: { kind: "app" } });
        // Its pi runs in the sandbox, which can't start inside another one: its session is there either way.
        await c.reqRaw("chat.send", { chat, message_id: "a", text: "hi" });
        await until(async () => rows(ctx, "SELECT id FROM sessions").length === 1, "it has no session");
        const listed = (await c.req("sessions.list")).chats.find((one) => one.chat === chat);
        assert.deepEqual(listed.scope, { kind: "app" });
        assert.equal(listed.session?.project, undefined);
        assert.deepEqual(rows(ctx, "SELECT count(*) FROM projects"), ["0"]);
        assert.deepEqual(rows(ctx, "SELECT f.kind FROM sessions s JOIN project_folders f ON f.id = s.folder"), ["assistant"]);
        assert.deepEqual((await c.req("projects.list")).recent, []);
        c.close();
    },

    // Resuming a pi file makes a session without making its project recent: search still reads the project's other files.
    async "search finds a file no session has in a project that was never recent"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const folder = join(ctx.dir, "agent/sessions", `--${ctx.source.slice(1).replaceAll("/", "-")}--`);
        mkdirSync(folder, { recursive: true });
        const conversation = (name, text) => {
            const lines = [
                { type: "session", version: 3, id: name, timestamp: "2026-01-01T00:00:00.000Z", cwd: ctx.source },
                { type: "message", id: "1", parentId: null, timestamp: "2026-01-01T00:00:00.000Z", message: { role: "user", timestamp: 1767225600000, content: text } },
            ];
            writeFileSync(join(folder, `${name}.jsonl`), lines.map((line) => JSON.stringify(line) + "\n").join(""));
            return join(folder, `${name}.jsonl`);
        };
        const resumed = conversation("resumed", "The first one");
        const other = conversation("other", "The zeppelin decision");
        const { project } = await c.req("project.open", { project: ctx.source });
        await c.req("session.resume", { project: project.id ?? project.path, file: resumed });
        assert.deepEqual((await c.req("projects.list")).recent, []);
        let results = [];
        await until(async () => {
            results = (await c.req("sessions.search", { query: "zeppelin" })).results;
            return results.length === 1;
        }, "it isn't found");
        assert.equal(results[0].place.file, other);
        c.close();
    },

    // Its checkout waits: the clone is there and listed before it's done and recorded.
    async "a clone listed while it's being made keeps its number"(ctx) {
        await trust(ctx);
        const checkout = pausedCheckout(ctx);
        const c = viewClient(socket(ctx));
        const project = await projectID(c, ctx.source);
        const list = async () => (await c.req("project.workers", { project })).workers;
        let done = false;
        const making = create(ctx, "slow", "github:o/r#1").finally(() => (done = true));
        await until(async () => checkout.reached(), "it didn't get to its checkout");
        let listed;
        await until(async () => ([listed] = await list()) && listed !== undefined, "it isn't listed");
        assert.deepEqual([done, listed.item_id, listed.base.kind], [false, undefined, "default"], "before it's done");
        checkout.release();
        await making;
        const [made] = await list();
        assert.deepEqual([made.id, made.item_id, made.base], [listed.id, "github:o/r#1", { kind: "recorded", branch: "main" }]);
        // One whose creation fails leaves nothing that's listed.
        renameSync(join(ctx.dir, "origin.git"), join(ctx.dir, "away.git"));
        assert.notEqual((await cli(ctx, ["worker", "create", "lost", "--json"])).code, 0);
        assert.deepEqual((await list()).map((w) => w.name), ["slow"]);
        assert.deepEqual(rows(ctx, "SELECT name FROM project_folders WHERE kind = 'clone' AND state = 'present'"), ["slow"]);
        c.close();
    },

    async "a session whose worker couldn't be made has its folder once a retry after a restart makes it"(ctx) {
        await trust(ctx);
        let c = viewClient(socket(ctx));
        const [origin, away] = [join(ctx.dir, "origin.git"), join(ctx.dir, "away.git")];
        renameSync(origin, away);
        const target = { kind: "new_session", project: ctx.source, checkout: { kind: "new_worker" }, runtime: "host" };
        const { key } = (await c.req("session.create", { target, text: "hi", title: "Fix login" })).session;
        const failed = async () => (await entry(c, key)).state === "failed";
        // It has a planned folder, one through every try, that no list shows.
        const ran = `SELECT f.path, f.state, f.base FROM sessions s JOIN project_folders f ON f.id = s.folder WHERE s.id = ${key}`;
        const planned = () => rows(ctx, "SELECT id FROM project_folders WHERE state = 'planned'");
        await until(failed, "it didn't fail");
        assert.deepEqual(rows(ctx, ran), ["|planned|"]);
        const waiting = planned();
        assert.equal(waiting.length, 1);
        assert.deepEqual((await c.req("project.workers", { project: await projectID(c, ctx.source) })).workers, []);
        c.close();
        await ctx.restart(() => renameSync(away, origin));
        c = viewClient(socket(ctx));
        assert.ok(await failed());
        assert.deepEqual(planned(), waiting);
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "the retry didn't make it");
        const worker = (await entry(c, key)).workspace;
        assert.deepEqual(rows(ctx, ran), [`${worker}|present|main`]);
        assert.deepEqual(planned(), []);
        c.close();
    },

    async "another repository where a worker's clone was is a project of its own"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const worker = await create(ctx, "fix", "github:o/r#1");
        rmSync(worker.path, { recursive: true });
        mkdirSync(worker.path);
        git(worker.path, "init", "-q");
        const app = await projectID(c, ctx.source);
        const { project } = await c.req("project.open", { project: worker.path });
        assert.deepEqual([project.path, project.name], [worker.path, "fix"]);
        assert.notEqual(project.id, app);
        assert.deepEqual((await c.req("project.workers", { project: app })).workers, []);
        assert.equal(await projectID(c, ctx.source), app);
        c.close();
    },

    // What the app kept of a repository that was where a worker is now reaches neither the worker nor its project.
    async "what's kept of a project whose place a worker took reaches nothing there"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        await create(ctx, "other");
        const path = join(`${ctx.source}.workers`, "fix");
        mkdirSync(path);
        git(path, "init", "-q", "-b", "main");
        const old = await projectID(c, path);
        const target = { kind: "new_session", project: path, checkout: { kind: "source" }, runtime: "host" };
        const saved = await c.req("draft.save", { draft: "kept", target, text: "for the old one", at: 1 });
        renameSync(path, join(ctx.dir, "moved-away"));
        const worker = await create(ctx, "fix", "github:o/r#1");
        assert.equal(worker.path, path);
        const clones = () => rows(ctx, "SELECT id, name, item, base FROM project_folders WHERE kind = 'clone' AND state = 'present' AND name = 'fix'");
        const before = clones();
        const project = await projectID(c, ctx.source);
        for (const [type, params] of [
            ["project.workers", { project: old }],
            ["project.sessions", { project: old }],
            ["chat.open", { scope: { kind: "project", project: old } }],
            ["session.resume", { project: old, file: join(ctx.dir, "any.jsonl") }],
        ]) {
            const refused = await c.reqRaw(type, params);
            assert.equal(refused.ok, false, `${type}: ${JSON.stringify(refused)}`);
            assert.match(refused.error, /is a checkout of .* now/, type);
        }
        const changed = await c.reqRaw("draft.retarget", { draft: "kept", target: { ...saved.draft.target, runtime: "sandbox" } });
        assert.equal(changed.ok, false, JSON.stringify(changed));
        assert.match(changed.error, /is a checkout of .* now/);
        const sent = await c.reqRaw("session.create", { draft: "kept", expected: saved.draft.target });
        assert.equal(sent.ok, false, JSON.stringify(sent));
        assert.match(sent.error, /is a checkout of .* now/);
        const listed = await c.req("sessions.list");
        assert.deepEqual([listed.sessions, listed.drafts.length], [[], 1], "the draft is kept");
        assert.deepEqual(clones(), before, "and the worker is as it was made");
        assert.equal((await c.req("project.workers", { project })).workers.length, 2);
        c.close();
    },

    // The project was never opened, so the list is the first to ask for its number.
    async "listing a draft of a repository whose place a worker took leaves the worker its record"(ctx) {
        await trust(ctx);
        await create(ctx, "other");
        const path = join(`${ctx.source}.workers`, "fix");
        mkdirSync(path);
        git(path, "init", "-q", "-b", "main");
        const target = { kind: "new_session", project: path, checkout: { kind: "source" }, runtime: "host" };
        const writer = viewClient(socket(ctx));
        await writer.req("draft.save", { draft: "kept", target, text: "hi", at: 1 });
        writer.close();
        rows(ctx, "DELETE FROM project_folders WHERE name = 'fix'");
        renameSync(path, join(ctx.dir, "moved-away"));
        await create(ctx, "fix", "github:o/r#1");
        const clone = () => rows(ctx, "SELECT id, item, base, state FROM project_folders WHERE kind = 'clone' AND name = 'fix'");
        const before = clone();
        assert.match(before[0], /github:o\/r#1\|main\|present$/);
        const c = viewClient(socket(ctx));
        const [draft] = (await c.req("sessions.list")).drafts;
        assert.equal(draft.project.path, path);
        assert.notEqual(draft.project.id, await projectID(c, ctx.source));
        assert.deepEqual(clone(), before);
        c.close();
    },

    // Typed while the app had no connection, and saved first once a worker has the repository's place.
    async "a draft first saved after a worker took its repository's place is kept for the repository"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const path = join(`${ctx.source}.workers`, "fix");
        await create(ctx, "other");
        mkdirSync(path);
        git(path, "init", "-q", "-b", "main");
        const old = await projectID(c, path);
        // The whole target, as the app has it from the opened project.
        const asked = { kind: "new_session", project: path, checkout: { kind: "source" }, runtime: "host" };
        const { target } = (await c.req("draft.save", { draft: "whole", target: asked, text: "x", at: 1 })).draft;
        await c.req("draft.save", { draft: "whole", target, text: "", at: 2 });
        renameSync(path, join(ctx.dir, "moved-away"));
        await create(ctx, "fix", "github:o/r#1");
        const clones = () => rows(ctx, "SELECT id, name, item, base, state FROM project_folders WHERE kind = 'clone' ORDER BY id");
        const before = clones();
        const saved = await c.req("draft.save", { draft: "late", target, text: "typed offline", at: 3 });
        assert.deepEqual(saved.draft.target, target, "it's for what it was typed for");
        const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        const attached = await c.req("draft.attach", { draft: "image", image: "i1", target, mime_type: "image/png", data: png, at: 4 });
        assert.deepEqual(attached.draft.target, target);
        const { drafts } = await c.req("sessions.list");
        assert.deepEqual(drafts.map((d) => d.project.id), [old, old]);
        for (const [type, params] of [
            ["session.create", { draft: "late", expected: target }],
            ["session.create", { target, text: "at once" }],
            ["draft.retarget", { draft: "late", target: { ...target, runtime: "sandbox" } }],
        ]) {
            const refused = await c.reqRaw(type, params);
            assert.equal(refused.ok, false, `${type}: ${JSON.stringify(refused)}`);
            assert.match(refused.error, /is a checkout of .* now/, type);
        }
        const listed = await c.req("sessions.list");
        assert.deepEqual([listed.sessions, listed.drafts.length], [[], 2]);
        assert.deepEqual(clones(), before);
        c.close();
    },

    async "a pi file of a deleted worker isn't resumed in the repository that has its place"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const worker = await create(ctx, "fix");
        const folder = join(ctx.dir, "agent/sessions", `--${worker.path.slice(1).replaceAll("/", "-")}--`);
        mkdirSync(folder, { recursive: true });
        const file = join(folder, "former.jsonl");
        const at = "2026-01-01T00:00:00.000Z";
        const lines = [
            { type: "session", version: 3, id: "former", timestamp: at, cwd: worker.path },
            { type: "message", id: "1", parentId: null, timestamp: at, message: { role: "user", timestamp: 1767225600000, content: "The zeppelin decision" } },
        ];
        writeFileSync(file, lines.map((line) => JSON.stringify(line) + "\n").join(""));
        assert.equal((await cli(ctx, ["worker", "delete", worker.path, "--json"])).code, 0);
        mkdirSync(worker.path, { recursive: true });
        git(worker.path, "init", "-q", "-b", "main");
        const own = await projectID(c, worker.path);
        const folders = () => rows(ctx, "SELECT id, kind, state FROM project_folders ORDER BY id");
        const before = folders();
        const project = await projectID(c, ctx.source);
        const refused = await c.reqRaw("session.resume", { project, file });
        assert.equal(refused.ok, false, JSON.stringify(refused));
        assert.deepEqual((await c.req("sessions.list")).sessions, []);
        assert.deepEqual(folders(), before);
        assert.equal(await projectID(c, worker.path), own);
        c.close();
    },

    async "a failed session isn't retried into the project whose worker has its repository's place"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const path = join(`${ctx.source}.workers`, "fix");
        await create(ctx, "other");
        mkdirSync(path);
        // Without a commit or a remote, no worker can be made of it.
        git(path, "init", "-q", "-b", "main");
        const target = { kind: "new_session", project: path, checkout: { kind: "new_worker" }, runtime: "host" };
        const { key } = (await c.req("session.create", { target, text: "keep me", title: "Some work" })).session;
        await until(async () => (await entry(c, key)).state === "failed", "it didn't fail");
        renameSync(path, join(ctx.dir, "moved-away"));
        await create(ctx, "fix", "github:o/r#1");
        const folders = () => rows(ctx, "SELECT id, kind, name, item, state FROM project_folders ORDER BY id");
        const before = folders();
        await c.reqRaw("session.retry", { session: key });
        await until(async () => /is a checkout of .* now/.test((await entry(c, key))?.message ?? ""), "it doesn't say why");
        const failed = await entry(c, key);
        assert.equal(failed.state, "failed");
        assert.ok(failed.draft, "its prompt is kept");
        assert.deepEqual(folders(), before);
        const { workers } = await c.req("project.workers", { project: await projectID(c, ctx.source) });
        assert.deepEqual(workers.map((w) => w.name).sort(), ["fix", "other"]);
        c.close();
    },

    async "a draft for a worker that's gone, or another repository by now, is refused and kept"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const worker = await create(ctx, "fix");
        const target = { kind: "new_session", project: ctx.source, checkout: { kind: "worker", name: "fix" }, runtime: "host" };
        const { draft } = await c.req("draft.save", { draft: "kept", target, text: "hi", at: 1 });
        const send = async (why) => {
            const sent = await c.reqRaw("session.create", { draft: "kept", expected: draft.target });
            assert.equal(sent.ok, false, `${why}: ${JSON.stringify(sent)}`);
            const listed = await c.req("sessions.list");
            assert.deepEqual([listed.sessions, listed.drafts.length], [[], 1], `${why}: the draft is kept`);
        };
        const folders = () => rows(ctx, "SELECT kind, name, state FROM project_folders WHERE path LIKE '%/fix' ORDER BY id");
        assert.equal((await cli(ctx, ["worker", "delete", worker.path, "--json"])).code, 0);
        await send("deleted");
        assert.deepEqual(folders(), ["clone|fix|deleted"]);
        const other = await create(ctx, "other");
        symlinkSync(other.path, worker.path);
        await send("a link to another worker");
        assert.deepEqual(folders(), ["clone|fix|deleted"]);
        rmSync(worker.path);
        mkdirSync(worker.path, { recursive: true });
        git(worker.path, "init", "-q", "-b", "main");
        await projectID(c, worker.path);
        await send("another repository");
        assert.deepEqual(folders(), ["clone|fix|deleted", "source|fix|present"]);
        c.close();
    },

    async "a worker whose folder can't be read keeps its record when one of its name is asked for"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        await create(ctx, "fix", "github:o/r#1");
        const clone = () => rows(ctx, "SELECT id, item, base, state FROM project_folders WHERE kind = 'clone'");
        const before = clone();
        chmodSync(`${ctx.source}.workers`, 0o000);
        try {
            assert.notEqual((await cli(ctx, ["worker", "create", "fix", "--json"])).code, 0);
        } finally {
            chmodSync(`${ctx.source}.workers`, 0o755);
        }
        assert.deepEqual(clone(), before);
        const [worker] = (await c.req("project.workers", { project: await projectID(c, ctx.source) })).workers;
        assert.deepEqual([worker.item_id, worker.base.kind], ["github:o/r#1", "recorded"]);
        c.close();
    },

    // Following a folder that moved isn't built: these say what it does meanwhile. The user's approvals of runs on the host
    // are project-apps-host.mjs's.
    async "a moved project is a new one: its sessions stay with the old place, and so do its answers"(ctx) {
        await trust(ctx);
        let c = viewClient(socket(ctx));
        await create(ctx, "talked", "github:o/r#1");
        await create(ctx, "silent");
        const [atSource, talked] = [await stopped(c, ctx.source), await stopped(c, ctx.source, { worker: "talked" })];
        const silent = await neverRan(c, ctx.source, "silent");
        const answers = () => rows(ctx, "SELECT f.path, t.decision FROM trust t JOIN project_folders f ON f.id = t.folder ORDER BY f.path");
        const before = answers();
        assert.deepEqual(before, [`${ctx.source}|trusted`]);
        c.close();
        const place = join(ctx.dir, "moved");
        const source = join(place, "repo");
        await ctx.restart(() => {
            mkdirSync(place);
            renameSync(ctx.source, source);
            renameSync(`${ctx.source}.workers`, `${source}.workers`);
        });
        c = viewClient(socket(ctx));
        // The daemon found the workers missing: a conversation is archived, a session without one goes with its draft.
        assert.equal((await entry(c, atSource)).state, "stopped");
        assert.deepEqual([await entry(c, talked), await entry(c, silent)], [undefined, undefined]);
        const kept = rows(ctx, "SELECT id, state_detail FROM sessions ORDER BY id").map((row) => row.split("|"));
        assert.deepEqual(kept.map(([key]) => Number(key)), [atSource, talked].sort((a, b) => a - b));
        assert.match(kept.find(([key]) => Number(key) === talked)[1], /"archived":true/);
        assert.deepEqual(rows(ctx, "SELECT key FROM drafts"), []);
        assert.equal((await c.reqRaw("session.resume", { session: atSource })).ok, false, "its folder is gone");
        // The new place is asked about anew, and has nothing of the old one's. Its workers still name the old source.
        assert.equal((await c.req("project.open", { project: source })).state, "trust_needed");
        assert.deepEqual(answers(), before);
        await trust(ctx, source);
        const { project } = await c.req("project.open", { project: source });
        assert.equal(project.first_open, true);
        const named = project.id ?? project.path;
        assert.deepEqual((await c.req("project.sessions", { project: named })).sessions, []);
        assert.deepEqual((await c.req("project.workers", { project: named })).workers, []);
        const info = await cli(ctx, ["worker", "info", join(`${source}.workers`, "talked"), "--json"], source);
        assert.equal(info.json.refusal?.kind, "not_a_worker", info.out);
        assert.deepEqual(answers(), [`${source}|trusted`, `${ctx.source}|trusted`]);
        c.close();
    },

    async "another repository at a moved project's old place is asked about, and so is the moved one"(ctx) {
        await trust(ctx);
        let c = viewClient(socket(ctx));
        const key = await stopped(c, ctx.source);
        c.close();
        await ctx.restart(() => {
            renameSync(ctx.source, `${ctx.source}-moved`);
            mkdirSync(join(ctx.source, ".piton"), { recursive: true });
            git(ctx.source, "init", "-q", "-b", "main");
            writeFileSync(join(ctx.source, ".piton/config.toml"), readFileSync(join(`${ctx.source}-moved`, ".piton/config.toml")));
        });
        c = viewClient(socket(ctx));
        const asked = await c.req("project.open", { project: ctx.source });
        assert.deepEqual([asked.state, asked.needed.asked], ["trust_needed", "another_repository"]);
        assert.equal((await entry(c, key)).state, "stopped");
        assert.equal((await c.req("project.open", { project: `${ctx.source}-moved` })).state, "trust_needed");
        c.close();
    },

    async "a moved clone is a worker with no record, and its session is archived"(ctx) {
        await trust(ctx);
        let c = viewClient(socket(ctx));
        const worker = await create(ctx, "one", "github:o/r#1");
        const key = await stopped(c, ctx.source, { worker: "one" });
        c.close();
        const moved = join(`${ctx.source}.workers`, "two");
        await ctx.restart(() => renameSync(worker.path, moved));
        c = viewClient(socket(ctx));
        assert.equal(await entry(c, key), undefined);
        const { project } = await c.req("project.open", { project: ctx.source });
        const list = async () => (await c.req("project.workers", { project: project.id ?? project.path })).workers;
        const unrecorded = { kind: "default", branch: "main", why: "unrecorded" };
        assert.deepEqual((await list()).map((w) => [w.name, w.item_id, w.base]), [["two", undefined, unrecorded]]);
        assert.equal((await cli(ctx, ["worker", "delete", moved, "--force", "--json"])).code, 0);
        assert.deepEqual(await list(), []);
        c.close();
    },
}, runWorker);
