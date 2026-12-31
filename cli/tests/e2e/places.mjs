// End-to-end tests of whose checkout is at a path (`daemon/places.rs`): a session, a draft, a chat, or a pi file is refused on
// every way to a launch once another project's checkout is in its folder, so it never runs with that project's trust and
// settings; and what's ordinary goes on.
// Usage (in cli/): cargo build && node tests/e2e/places.mjs, or `mise run cli:test:sockets`.
import { mkdirSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { liveSession, projectID } from "./config.mjs";
import { agentRequest, cli, git, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const socket = (ctx) => join(ctx.dir, "state/piton.sock");
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};
const entry = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
const trust = async (ctx, cwd) => {
    const status = await cli(ctx, ["trust", "status", "--json"], cwd);
    await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants)], cwd);
};
const create = async (ctx, name, item, cwd) => {
    const made = await cli(ctx, ["worker", "create", name, ...(item ? ["--item-id", item] : []), "--json"], cwd);
    assert.equal(made.code, 0, made.err || made.out);
    return made.json.worker;
};
/// A repository of its own at `path`.
const repository = (path) => {
    mkdirSync(path, { recursive: true });
    git(path, "init", "-q", "-b", "main");
};
const live = async (c, project, checkout) => {
    const session = await liveSession(c, project, { prompt: "hi", checkout });
    assert.equal(session.state, "live", JSON.stringify(session));
    await until(async () => (await entry(c, session.key)).status === "idle", "it didn't settle");
    return session.key;
};
const stopped = async (c, project, checkout) => {
    const key = await live(c, project, checkout);
    await c.req("session.stop", { session: key });
    await until(async () => (await entry(c, key)).state === "stopped", "it didn't stop");
    return key;
};
const replaced = /is a checkout of .* now|isn't a worker of .* any more/;
const refused = async (c, type, params) => {
    const reply = await c.reqRaw(type, params);
    assert.equal(reply.ok, false, `${type}: ${JSON.stringify(reply)}`);
    assert.match(reply.error, replaced, type);
};
/// A repository where a worker of the trusted `ctx.source` can come: `swap` puts that worker in its place.
const contested = async (ctx) => {
    await trust(ctx);
    const path = join(`${ctx.source}.workers`, "fix");
    const other = await create(ctx, "other");
    repository(path);
    const swap = () => {
        renameSync(path, join(ctx.dir, "away"));
        renameSync(other.path, path);
    };
    return { path, swap };
};

await runCases({
    // That project is trusted: before, the session started with its trust, without a question.
    async "a stopped session isn't resumed in a trusted other project's checkout"(ctx) {
        const { path, swap } = await contested(ctx);
        const c = viewClient(socket(ctx));
        const key = await stopped(c, path);
        swap();
        await refused(c, "session.resume", { session: key });
        assert.equal((await entry(c, key)).state, "stopped", "it stays as it was");
        // Its one-off runs would have that project's settings too.
        await refused(c, "models.list", { session: key });
        await refused(c, "commands.list", { session: key });
        // Its own repository back, it runs.
        renameSync(path, join(ctx.dir, "theirs"));
        renameSync(join(ctx.dir, "away"), path);
        await c.req("session.resume", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't resume at home");
        c.close();
    },

    async "a session that was live isn't started again in another project's checkout, nor retried there"(ctx) {
        const { path, swap } = await contested(ctx);
        let c = viewClient(socket(ctx));
        const key = await live(c, path);
        c.close();
        await ctx.restart(swap);
        c = viewClient(socket(ctx));
        await until(async () => (await entry(c, key)).state === "failed", "it didn't fail");
        assert.match((await entry(c, key)).message, replaced);
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "failed", "the retry didn't fail");
        assert.match((await entry(c, key)).message, replaced);
        c.close();
    },

    async "a worker's session isn't resumed in what has its worker's place"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const worker = await create(ctx, "fix");
        const two = await create(ctx, "two");
        const key = await stopped(c, ctx.source, { worker: "fix" });
        for (const put of [() => repository(worker.path), () => symlinkSync(two.path, worker.path)]) {
            rmSync(worker.path, { recursive: true });
            put();
            await refused(c, "session.resume", { session: key });
            assert.equal((await entry(c, key)).state, "stopped");
        }
        c.close();
    },

    async "a chat and an agent's start aren't run in another project's checkout"(ctx) {
        const { path, swap } = await contested(ctx);
        const c = viewClient(socket(ctx));
        const project = await projectID(c, path);
        const { chat } = await c.req("chat.open", { scope: { kind: "project", project } });
        const { token, relay } = await piSession(c, path);
        const before = (await c.req("sessions.list")).sessions.length;
        swap();
        const sent = await c.reqRaw("chat.send", { chat, message_id: "a", text: "hi" });
        assert.equal(sent.ok, false, JSON.stringify(sent));
        assert.match(sent.error, replaced);
        await refused(c, "models.list", { chat });
        const started = await agentRequest(relay, token, { type: "session_start", work: { kind: "prompt", text: "go", title: "Started" } });
        assert.notEqual(started.type, "session_started", JSON.stringify(started));
        const listed = await c.req("sessions.list");
        assert.equal(listed.sessions.length, before, "nothing was created");
        assert.equal(listed.chats.find((one) => one.chat === chat).session, undefined);
        c.close();
    },

    // The folder above the project is a link by now, to a place with a repository of the same name.
    async "a parent folder replaced by a link leads nowhere"(ctx) {
        const c = viewClient(socket(ctx));
        const [team, place] = [join(ctx.dir, "team"), join(ctx.dir, "place")];
        const path = join(team, "app");
        repository(path);
        repository(join(place, "app"));
        const project = await projectID(c, path);
        const key = await stopped(c, path);
        const target = { kind: "new_session", project: path, checkout: { kind: "source" }, runtime: "host" };
        const kept = (await c.req("draft.save", { draft: "kept", target, text: "mine", at: 1 })).draft.target;
        // Without a commit or a remote, no worker can be made.
        const failing = { ...target, checkout: { kind: "new_worker" } };
        const failed = (await c.req("session.create", { target: failing, text: "keep me", title: "Work" })).session.key;
        await until(async () => (await entry(c, failed)).state === "failed", "it didn't fail");
        renameSync(team, join(ctx.dir, "away"));
        symlinkSync(place, team);
        await refused(c, "session.resume", { session: key });
        await refused(c, "project.workers", { project });
        await refused(c, "project.sessions", { project });
        await refused(c, "chat.open", { scope: { kind: "project", project } });
        await refused(c, "session.create", { draft: "kept", expected: kept });
        await refused(c, "draft.retarget", { draft: "kept", target: { ...kept, runtime: "sandbox" } });
        await refused(c, "session.create", { target: kept, text: "at once" });
        const late = await c.req("draft.save", { draft: "late", target: kept, text: "typed offline", at: 2 });
        assert.equal(late.draft.target.project, path);
        await c.reqRaw("session.retry", { session: failed });
        await until(async () => replaced.test((await entry(c, failed)).message ?? ""), "the retry doesn't say why");
        assert.ok((await entry(c, failed)).draft, "its prompt is kept");
        const { drafts } = await c.req("sessions.list");
        assert.deepEqual(drafts.map((d) => [d.project.id, d.project.path]), [[project, path], [project, path]]);
        // What the user opens now is what's there now: another project.
        const opened = (await c.req("project.open", { project: path })).project;
        assert.deepEqual([opened.path, opened.id === project], [join(place, "app"), false]);
        c.close();
    },

    async "search offers to resume a pi file only where the resume takes it"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const worker = await create(ctx, "fix");
        const folder = join(ctx.dir, "agent/sessions", `--${worker.path.slice(1).replaceAll("/", "-")}--`);
        mkdirSync(folder, { recursive: true });
        const [file, at] = [join(folder, "former.jsonl"), "2026-01-01T00:00:00.000Z"];
        const lines = [
            { type: "session", version: 3, id: "former", timestamp: at, cwd: worker.path },
            { type: "message", id: "1", parentId: null, timestamp: at, message: { role: "user", timestamp: 1767225600000, content: "The zeppelin decision" } },
        ];
        writeFileSync(file, lines.map((line) => JSON.stringify(line) + "\n").join(""));
        // Known, so search looks there.
        await stopped(c, ctx.source);
        const found = async () => (await c.req("sessions.search", { query: "zeppelin" })).results;
        await until(async () => (await found()).length === 1, "it isn't found");
        assert.deepEqual((await found())[0].place, { kind: "file", file, resumable: true });
        rmSync(worker.path, { recursive: true });
        repository(worker.path);
        assert.deepEqual((await found())[0].place, { kind: "file", file, resumable: false }, "still found, to read");
        await refused(c, "session.resume", { project: await projectID(c, ctx.source), file });
        c.close();
    },

    async "ordinary paths aren't refused: an alias, a subfolder, the shared folder, a worker made again"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        // As `/var` is on macOS: a link above the project, which was there before Piton knew it.
        const alias = join(ctx.dir, "alias");
        symlinkSync(ctx.dir, alias);
        const written = join(alias, "repo");
        const { project } = await c.req("project.open", { project: written });
        assert.equal(project.path, ctx.source);
        await stopped(c, written);
        const target = { kind: "new_session", project: written, checkout: { kind: "source" }, runtime: "host" };
        assert.equal((await c.req("draft.save", { draft: "a", target, text: "x", at: 1 })).draft.target.project, ctx.source);
        // A folder inside a checkout, for what takes one.
        const inside = join(written, "sub/folder");
        mkdirSync(inside, { recursive: true });
        assert.equal((await cli(ctx, ["trust", "status", "--json"], inside)).json.source, ctx.source);
        const first = await create(ctx, "fix", "github:o/r#1", inside);
        assert.equal(first.source, ctx.source);
        const listed = await cli(ctx, ["worker", "ls", "--json"], inside);
        assert.equal(listed.code, 0, listed.err);
        // A worker shares `.piton/.local` with its source by a link.
        mkdirSync(join(ctx.source, ".piton/.local"), { recursive: true });
        const before = await stopped(c, ctx.source, { worker: "fix" });
        await c.req("session.resume", { session: before });
        await until(async () => (await entry(c, before)).state === "live", "a worker's session doesn't resume");
        await c.req("session.stop", { session: before });
        await until(async () => (await entry(c, before)).state === "stopped", "it didn't stop");
        // Deleted, and made again for the same item.
        assert.equal((await cli(ctx, ["worker", "delete", first.path, "--force", "--json"])).code, 0);
        await until(async () => (await entry(c, before)) === undefined, "it wasn't archived");
        const again = await create(ctx, "fix", "github:o/r#1");
        assert.equal(again.path, first.path);
        const after = await stopped(c, ctx.source, { worker: "fix" });
        await c.req("session.resume", { session: after });
        await until(async () => (await entry(c, after)).state === "live", "the new worker's session doesn't resume");
        // And over a restart of the daemon.
        c.close();
        await ctx.restart();
        const next = viewClient(socket(ctx));
        await until(async () => (await entry(next, after)).state === "live", "it isn't live after a restart");
        next.close();
    },
}, runWorker);
