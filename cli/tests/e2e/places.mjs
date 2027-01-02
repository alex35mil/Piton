// End-to-end tests of whose checkout is at a path (`daemon/places.rs`): a session, a draft, a chat, or a pi file is refused on
// every way to a launch once another project's checkout is in its folder, so it never runs with that project's trust and
// settings; and what's ordinary goes on.
// Usage (in cli/): cargo build && node tests/e2e/places.mjs, or `mise run cli:test:sockets`.
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { liveSession, newDrafts, piton, projectID, startSession } from "./config.mjs";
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
    await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants), "--repository", String(status.json.repository)], cwd);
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

    // Before, Piton asked the user to trust that project for this session.
    async "a stopped session isn't resumed in another project's checkout nobody trusted"(ctx) {
        const path = join(`${ctx.source}.workers`, "fix");
        const other = await create(ctx, "other");
        repository(path);
        const c = viewClient(socket(ctx));
        const key = await stopped(c, path);
        renameSync(path, join(ctx.dir, "away"));
        renameSync(other.path, path);
        await refused(c, "session.resume", { session: key });
        assert.deepEqual([(await entry(c, key)).state, (await entry(c, key)).error], ["stopped", undefined]);
        c.close();
    },

    // An app's answer is for the project that was asked about: with another one's checkout at its source, or one nobody can
    // read, nothing is recorded.
    async "a trust question isn't answered for what took the project's place"(ctx) {
        const { path, swap } = await contested(ctx);
        rmSync(path, { recursive: true });
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), path]);
        const worker = await create(ctx, "w", undefined, path);
        const status = async (cwd) => (await cli(ctx, ["trust", "status", "--json"], cwd)).json;
        const asked = await status(worker.path);
        assert.deepEqual([asked.source, asked.trust.state], [path, "needed"]);
        const c = viewClient(socket(ctx));
        const answer = { workspace: worker.path, about: "repository", source: path, decision: "trusted", repository: asked.repository, grants: asked.trust.grants };
        const config = join(path, ".git/config");
        const text = readFileSync(config, "utf8");
        writeFileSync(config, "[broken\n");
        const unread = await c.reqRaw("trust.decide", answer);
        assert.equal(unread.ok, false, JSON.stringify(unread));
        assert.match(unread.error, /git/i, "refused for what it can't read");
        writeFileSync(config, text);
        assert.equal((await status(worker.path)).trust.state, "needed", "nothing was recorded");
        swap();
        await refused(c, "trust.decide", answer);
        renameSync(path, join(ctx.dir, "theirs"));
        renameSync(join(ctx.dir, "away"), path);
        assert.equal((await status(worker.path)).trust.state, "needed", "nor for the other checkout");
        assert.ok((await c.reqRaw("trust.decide", answer)).ok, "its own project back, it's answered");
        assert.equal((await status(path)).trust.state, "trusted");
        c.close();
    },

    // The clone stays; the project it reads its trust and settings from is another one's worker by now.
    async "a worker's session isn't resumed once another checkout is at its project's source"(ctx) {
        const { path, swap } = await contested(ctx);
        rmSync(path, { recursive: true });
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), path]);
        await trust(ctx, path);
        const c = viewClient(socket(ctx));
        const worker = await create(ctx, "w", undefined, path);
        const key = await stopped(c, path, { worker: "w" });
        swap();
        await refused(c, "session.resume", { session: key });
        assert.equal((await entry(c, key)).state, "stopped", "kept, not archived");
        // Gone altogether, nobody can say whose settings it had.
        rmSync(path, { recursive: true });
        const gone = await c.reqRaw("session.resume", { session: key });
        assert.match(gone.error, /the project of this worker isn't at/);
        assert.ok(worker.path.startsWith(path));
        assert.equal((await entry(c, key)).state, "stopped");
        c.close();
    },

    // pi works in the folder its file names, wherever it's started.
    async "a session isn't resumed on a file that names another folder"(ctx) {
        const c = viewClient(socket(ctx));
        const [mine, theirs] = [join(ctx.dir, "mine"), join(ctx.dir, "theirs")];
        repository(mine);
        repository(theirs);
        const key = await stopped(c, mine);
        const folder = join(ctx.dir, "agent/sessions", `--${mine.slice(1).replaceAll("/", "-")}--`);
        const file = join(folder, readdirSync(folder)[0]);
        const [header, ...rest] = readFileSync(file, "utf8").split("\n");
        // pi skips a blank or broken line before the header.
        const name = (cwd, before) => writeFileSync(file, before + [JSON.stringify({ ...JSON.parse(header), cwd }), ...rest].join("\n"));
        const asked = ["session.resume", "session.retry"];
        for (const before of ["", "\n{broken\n"]) {
            name(theirs, before);
            await c.req(asked[before === "" ? 0 : 1], { session: key });
            await until(async () => /this conversation's file belongs to .*theirs, not to .*mine/.test((await entry(c, key)).message ?? ""), "it isn't refused");
            assert.equal((await entry(c, key)).state, "failed");
        }
        writeFileSync(file, "no header\n");
        await c.req("session.retry", { session: key });
        await until(async () => /can't read which folder/.test((await entry(c, key)).message ?? ""), "an unreadable one isn't refused");
        name(mine, "\n");
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "its own file doesn't resume");
        c.close();
    },

    async "files aren't listed or read from another project's checkout"(ctx) {
        const { path, swap } = await contested(ctx);
        const c = viewClient(socket(ctx));
        const running = await live(c, path);
        const target = { kind: "new_session", project: path, checkout: { kind: "new_worker" }, runtime: "host" };
        const waiting = (await c.req("session.create", { target, text: "x", title: "Work" })).session.key;
        await until(async () => (await entry(c, waiting)).state === "failed", "it didn't fail");
        await c.req("files.list", { session: running });
        swap();
        await refused(c, "files.list", { session: waiting });
        await refused(c, "files.list", { session: running });
        await refused(c, "session.file", { session: running, path: ".gitignore" });
        await refused(c, "session.changes", { session: running });
        c.close();
    },

    // The user moves a folder of projects, to another disk say, and leaves a link so that everything finds them.
    async "a moved project's sessions resume through the link left in its place"(ctx) {
        const c = viewClient(socket(ctx));
        const team = join(ctx.dir, "team");
        const path = join(team, "app");
        mkdirSync(team);
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), path]);
        await trust(ctx, path);
        await create(ctx, "w", undefined, path);
        const keys = [await stopped(c, path), await stopped(c, path, { worker: "w" })];
        // Its worker could not be made, for want of the remote.
        renameSync(join(ctx.dir, "origin.git"), join(ctx.dir, "gone.git"));
        const failing = { kind: "new_session", project: path, checkout: { kind: "new_worker" }, runtime: "host" };
        const late = (await c.req("session.create", { target: failing, text: "x", title: "Late work" })).session.key;
        await until(async () => (await entry(c, late)).state === "failed", "it did not fail");
        renameSync(join(ctx.dir, "gone.git"), join(ctx.dir, "origin.git"));
        const project = await projectID(c, path);
        const { chat } = await c.req("chat.open", { subject: { kind: "project", project } });
        const target = { kind: "new_session", project: path, checkout: { kind: "source" }, runtime: "host", item: { id: "github:o/r#10", title: "Kept" } };
        const kept = (await c.req("draft.save", { draft: "kept", target, text: "typed before", at: 1 })).draft.target;
        // An agent that goes on working while its project is moved, and an item for it to start.
        const agent = await piSession(c, path);
        const item = { id: "github:o/r#9", reference: "#9", title: "Task 9" };
        const started = await agentRequest(agent.relay, agent.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(path, ".piton/.local/tasks/9-t"),
            owner: { kind: "tracked", item },
            shape: { kind: "task", branch: { name: "9-t", start: "main", target: "main" } },
            workflow: { kind: "task" },
        });
        assert.equal(started.type, "relations", JSON.stringify(started));
        // The same project cloned once more isn't it.
        const clones = join(ctx.dir, "clones");
        mkdirSync(clones);
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), join(clones, "app")]);
        renameSync(team, join(ctx.dir, "disk"));
        symlinkSync(clones, team);
        await refused(c, "session.resume", { session: keys[0] });
        await refused(c, "files.list", { chat });
        await refused(c, "session.create", { draft: "kept", expected: kept });
        rmSync(team);
        symlinkSync(join(ctx.dir, "disk"), team);
        const moved = join(ctx.dir, "disk/app");
        // Trust never moves by itself: the new place is asked about.
        await c.req("session.resume", { session: keys[0] });
        await until(async () => (await entry(c, keys[0])).state === "failed", "it isn't asked about");
        assert.equal((await entry(c, keys[0])).error.needed.source, moved);
        await trust(ctx, moved);
        await c.req("session.retry", { session: keys[0] });
        await c.req("session.resume", { session: keys[1] });
        for (const key of keys) await until(async () => (await entry(c, key)).state === "live", "it doesn't resume");
        // So does what else its chat, its agent, and the apps ask for the project.
        await c.req("files.list", { chat });
        await c.req("project.sessions", { project });
        assert.deepEqual((await c.req("project.workers", { project })).workers.map((w) => w.name), ["w"]);
        for (const type of ["models.list", "commands.list"]) {
            // The chat's pi runs in the sandbox, which can't start inside another one: only the place is looked at here.
            const reply = await c.reqRaw(type, { chat });
            assert.doesNotMatch(reply.error ?? "", replaced, type);
        }
        let answer;
        const asking = agentRequest(agent.relay, agent.token, { type: "session_start", work: { kind: "item", item: "#9" } }).then((a) => (answer = a), () => {});
        await until(async () => answer !== undefined || (await entry(c, agent.key)).status === "needs_input", "no question");
        assert.equal(answer, undefined, `it's planned, and the user is asked: ${JSON.stringify(answer)}`);
        const { session } = await c.req("session.create", { draft: "kept", expected: kept });
        await until(async () => (await entry(c, session.key)).state === "live", "the draft isn't sent");
        assert.equal((await entry(c, session.key)).workspace, moved);
        await c.req("session.retry", { session: late });
        await until(async () => (await entry(c, late)).state === "live", "its worker is not made after the move");
        await c.req("session.stop", { session: agent.key });
        await asking;
        c.close();
    },

    // Only the source is moved: its workers stay, laid out for where it was.
    async "moving a source away from its workers loses no unsent prompt"(ctx) {
        await trust(ctx);
        let c = viewClient(socket(ctx));
        await create(ctx, "fix");
        const choice = { model: "nowhere/none", reviewers: [{ kind: "follow" }] };
        const gates = { plan: false, submit: true, ship: true };
        const target = { kind: "new_session", project: ctx.source, checkout: { kind: "worker", name: "fix" }, runtime: "host", choice, gates };
        const { key } = (await c.req("session.create", { target, text: "keep me", title: "fix" })).session;
        await until(async () => (await entry(c, key)).state === "failed", "it didn't fail");
        const moved = join(ctx.dir, "elsewhere");
        renameSync(ctx.source, moved);
        symlinkSync(moved, ctx.source);
        await c.reqRaw("session.retry", { session: key });
        const kept = async (when) => {
            await until(async () => replaced.test((await entry(c, key))?.message ?? "") || (await entry(c, key)) === undefined, `${when}: no answer`);
            const found = await entry(c, key);
            assert.equal(found?.state, "failed", when);
            assert.ok(found.draft, `${when}: its prompt is kept`);
        };
        await kept("a retry");
        c.close();
        await ctx.restart();
        c = viewClient(socket(ctx));
        await kept("a restart");
        c.close();
    },

    async "trust isn't read or given for a worker whose source can't be told"(ctx) {
        await trust(ctx);
        const worker = await create(ctx, "fix");
        assert.equal((await cli(ctx, ["trust", "status", "--json"], worker.path)).json.source, ctx.source);
        const config = join(ctx.source, ".git/config");
        const before = readFileSync(config);
        writeFileSync(config, "[[broken");
        for (const args of [["status"], ["allow", "--grants", "[]", "--repository", "1"]]) {
            const asked = await cli(ctx, ["trust", ...args, "--json"], worker.path);
            assert.notEqual(asked.code, 0, asked.out);
        }
        writeFileSync(config, before);
        assert.equal((await cli(ctx, ["trust", "status", "--json"], worker.path)).json.trust.state, "trusted");
        // Its worker can still be deleted while the source is broken.
        writeFileSync(config, "[[broken");
        const deleted = await cli(ctx, ["worker", "delete", worker.path, "--force", "--json"]);
        writeFileSync(config, before);
        assert.equal(deleted.code, 0, deleted.out);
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
        const { chat } = await c.req("chat.open", { subject: { kind: "project", project } });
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
        await refused(c, "chat.open", { subject: { kind: "project", project } });
        await refused(c, "session.create", { draft: "kept", expected: kept });
        await refused(c, "draft.retarget", { draft: "kept", target: { ...kept, runtime: "sandbox" } });
        await refused(c, "session.create", { target: kept, text: "at once" });
        const late = await c.req("draft.save", { draft: "late", target: kept, text: "typed offline", at: 2 });
        assert.deepEqual(late.draft.target, kept);
        assert.equal(late.draft.project.path, path);
        await c.reqRaw("session.retry", { session: failed });
        await until(async () => replaced.test((await entry(c, failed)).message ?? ""), "the retry doesn't say why");
        assert.ok((await entry(c, failed)).draft, "its prompt is kept");
        assert.deepEqual((await newDrafts(c)).map((d) => [d.project.id, d.project.path]), [[project, path], [project, path]]);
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

    async "search doesn't offer to resume what's outside the project folders"(ctx) {
        const outside = realpathSync(mkdtempSync(join(tmpdir(), "piton-outside-")));
        try {
            const path = join(outside, "app");
            repository(path);
            const c = viewClient(socket(ctx));
            await startSession(piton, ctx, path);
            const folder = join(ctx.dir, "agent/sessions", `--${path.slice(1).replaceAll("/", "-")}--`);
            const [file, at] = [join(folder, "unrecorded.jsonl"), "2026-01-01T00:00:00.000Z"];
            const lines = [
                { type: "session", version: 3, id: "unrecorded", timestamp: at, cwd: path },
                { type: "message", id: "1", parentId: null, timestamp: at, message: { role: "user", timestamp: 1767225600000, content: "The zeppelin decision" } },
            ];
            mkdirSync(folder, { recursive: true });
            writeFileSync(file, lines.map((line) => JSON.stringify(line) + "\n").join(""));
            const found = async () => (await c.req("sessions.search", { query: "zeppelin" })).results;
            await until(async () => (await found()).length === 1, "it isn't found");
            const [result] = await found();
            assert.deepEqual(result.place, { kind: "file", file, resumable: false });
            assert.equal((await c.reqRaw("session.resume", { project: result.project.id, file })).ok, false);
            c.close();
        } finally {
            rmSync(outside, { recursive: true, force: true });
        }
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
        assert.equal((await c.req("draft.save", { draft: "a", target, text: "x", at: 1 })).draft.project.path, ctx.source);
        // A folder inside a checkout, for what takes one.
        const inside = join(written, "sub/folder");
        mkdirSync(inside, { recursive: true });
        assert.equal((await cli(ctx, ["trust", "status", "--json"], inside)).json.source, ctx.source);
        const first = await create(ctx, "fix", "github:o/r#1", inside);
        assert.equal(first.source, ctx.source);
        const listed = await cli(ctx, ["worker", "ls", "--json"], inside);
        assert.equal(listed.code, 0, listed.err);
        // Asked from a worker, it's the worker's source that is cloned.
        assert.equal((await create(ctx, "second", undefined, first.path)).source, ctx.source);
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

    // An item's work folder is found by its project, in the source that is the project's now. Nothing starts work on an item yet,
    // so its rows are put in by hand.
    async "an item's work files are saved over restarts, and not for another project"(ctx) {
        await trust(ctx);
        const c = viewClient(socket(ctx));
        const project = await projectID(c, ctx.source);
        c.close();
        const folder = join(ctx.source, ".piton/.local/work/P-7");
        const plan = join(folder, "plan.md");
        const db = (query) => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]).toString().trim();
        const texts = () => db("SELECT group_concat(text, '|') FROM (SELECT text FROM document_revisions ORDER BY number)");
        await ctx.restart(() => {
            db(`INSERT INTO items (id, project, number, kind, title, state, rank, created_at, updated_at) VALUES (1, ${project}, 7, 'task', 'Fix', 'in_progress', 'n', 1, 1);
                INSERT INTO attempts (item, project, number, stage, started_at) VALUES (1, ${project}, 1, 'planning', 1)`);
            mkdirSync(folder, { recursive: true });
            writeFileSync(plan, "before");
        });
        await until(() => texts() === "before", "a change from before the start isn't saved");
        writeFileSync(plan, "while");
        await until(() => texts() === "before|while", "a change while it runs isn't saved");
        writeFileSync(plan, "last");
        await ctx.restart(undefined, "SIGKILL");
        await until(() => texts() === "before|while|last", "a change right before the daemon ended isn't saved");
        // The project moves, and its documents with it: they're watched at the new place, without a restart.
        const source = join(ctx.dir, "moved");
        const moved = await cli(ctx, ["project", "move", ctx.source, source], ctx.dir);
        assert.equal(moved.code, 0, moved.err);
        const there = join(source, ".piton/.local/work/P-7/plan.md");
        writeFileSync(there, "moved");
        await until(() => texts() === "before|while|last|moved", "a change after a move isn't saved");
        // Past the first look there, only the watch can tell.
        writeFileSync(there, "on");
        await until(() => texts() === "before|while|last|moved|on", "the new place isn't watched");
        // Another project's checkout is at the source: its files aren't the item's.
        await ctx.restart(() => {
            renameSync(source, join(ctx.dir, "away"));
            repository(source);
            // Without a history, nobody could tell it from the project's own.
            git(source, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "theirs");
            mkdirSync(join(there, ".."), { recursive: true });
            writeFileSync(there, "theirs");
        });
        await sleep(1500);
        assert.equal(texts(), "before|while|last|moved|on");
    },
}, runWorker);
