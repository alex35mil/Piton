// End-to-end tests of `piton project move`: a project goes to another folder, by Piton or by hand before Piton is told. What
// comes along, what is asked anew, and what's refused, after which nothing has changed. Real folders, real Git, and a real pi with the faux model.
// Usage (in cli/): cargo build && node tests/e2e/project-moves.mjs, or `mise run cli:test:sockets --suite project-moves`.
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readlinkSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { liveSession, projectNow } from "./config.mjs";
import { cli, git, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const connect = (ctx) => viewClient(join(ctx.dir, "state/piton.sock"));
const database = (ctx) => join(ctx.dir, "state/piton.db");
const sql = (ctx, query) => execFileSync("sqlite3", ["-cmd", ".timeout 5000", database(ctx), query]).toString().trim();
/// Everything that says where a project is or what's its, and what a refused move may not change.
const kept = (ctx) =>
    ["projects", "project_folders", "sessions", "conversations", "trust", "chats", "drafts", "workflow_entities", "merge_queues"]
        .map((table) => `${table}:\n${sql(ctx, `SELECT * FROM ${table}`)}`)
        .join("\n");
/// Where pi keeps the conversations of `cwd`.
const piFolder = (ctx, cwd) => join(ctx.dir, "agent/sessions", `--${cwd.slice(1).replaceAll("/", "-")}--`);
/// A conversation held with pi alone, in `cwd`.
const ownConversation = (ctx, cwd, text) => {
    const file = join(piFolder(ctx, cwd), `${text}.jsonl`);
    mkdirSync(dirname(file), { recursive: true });
    const message = { role: "user", content: [{ type: "text", text }], timestamp: 1767225600000 };
    const lines = [
        { type: "session", version: 3, id: `id-${text}`, timestamp: "2026-01-01T00:00:00.000Z", cwd },
        { type: "message", id: "m1", parentId: null, timestamp: "2026-01-01T00:00:00.000Z", message },
    ];
    writeFileSync(file, lines.map((line) => JSON.stringify(line)).join("\n") + "\n");
    return file;
};
const fileOf = (ctx, key) => sql(ctx, `SELECT c.path FROM sessions s JOIN conversations c ON c.id = s.conversation WHERE s.id = ${key}`);
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};
const trust = async (ctx, cwd) => {
    const { json } = await cli(ctx, ["trust", "status", "--json"], cwd);
    const given = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(json.trust.grants), "--repository", String(json.repository)], cwd);
    assert.equal(given.code, 0, given.err);
};
const trustOf = async (ctx, cwd) => (await cli(ctx, ["trust", "status", "--json"], cwd)).json.trust.state;
const create = async (ctx, name, item) => {
    const made = await cli(ctx, ["worker", "create", name, ...(item ? ["--item-id", item] : []), "--json"]);
    assert.equal(made.code, 0, made.err);
    return made.json.worker;
};
const entry = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
const live = async (c, source, checkout) => {
    const session = await liveSession(c, source, { checkout });
    assert.equal(session.state, "live", JSON.stringify(session));
    await until(async () => (await entry(c, session.key)).status === "idle", "it didn't settle");
    return session.key;
};
const stop = async (c, key) => {
    await c.req("session.stop", { session: key });
    await until(async () => (await entry(c, key)).state === "stopped", "it didn't stop");
};
const stopped = async (c, source, checkout) => {
    const key = await live(c, source, checkout);
    await stop(c, key);
    return key;
};
/// Session `key` goes on in the conversation it had.
const goesOn = async (ctx, c, key) => {
    const file = fileOf(ctx, key);
    const before = readFileSync(file, "utf8");
    assert.ok(before.includes('"role":"assistant"'), "it had a conversation");
    await c.req("session.resume", { session: key });
    await until(async () => ["live", "failed"].includes((await entry(c, key)).state), "it doesn't resume");
    assert.equal((await entry(c, key)).state, "live", (await entry(c, key)).message);
    assert.equal(fileOf(ctx, key), file);
    assert.ok(readFileSync(file, "utf8").startsWith(before.trimEnd()), "pi goes on in the same file");
    await stop(c, key);
};
/// The user moves the project's folder and its workers to `moved/<name>`, as `mv` does.
const moveFolders = (ctx, name = "web") => {
    mkdirSync(join(ctx.dir, "moved"), { recursive: true });
    const to = join(ctx.dir, "moved", name);
    renameSync(ctx.source, to);
    if (existsSync(`${ctx.source}.workers`)) renameSync(`${ctx.source}.workers`, `${to}.workers`);
    return to;
};
const tell = (ctx, to, from = ctx.source) => cli(ctx, ["project", "move", from, to], ctx.dir);
const told = async (ctx, to, from) => {
    const moved = await tell(ctx, to, from);
    assert.equal(moved.code, 0, moved.err);
    return moved.out;
};
const refused = async (ctx, to, why, from) => {
    const places = [ctx.source, `${ctx.source}.workers`, to, `${to}.workers`];
    const now = () => [kept(ctx), ...places.map((path) => `${path} ${existsSync(path)}`)].join("\n");
    const before = now();
    const answer = await tell(ctx, to, from);
    assert.equal(answer.code, 1, answer.out);
    assert.match(answer.err, why);
    assert.equal(now(), before, `changed after: ${answer.err}`);
};
const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
const repository = (path, text) => {
    mkdirSync(path, { recursive: true });
    git(path, "init", "-q", "-b", "main");
    git(path, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", text);
    return path;
};

await runCases({
    async "one command moves the folders and the conversations, there and back"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        await create(ctx, "fix", "github:o/r#1");
        const mine = await projectNow(c, ctx.source);
        const keys = [await stopped(c, ctx.source), await stopped(c, ctx.source, { worker: "fix" })];
        const old = keys.map((key) => fileOf(ctx, key));
        const own = ownConversation(ctx, ctx.source, "alone");
        // A worker that's deleted: its conversation is only to be read.
        await create(ctx, "gone");
        const archived = await stopped(c, ctx.source, { worker: "gone" });
        assert.equal((await cli(ctx, ["worker", "delete", join(`${ctx.source}.workers`, "gone"), "--force", "--json"])).code, 0);
        await until(() => sql(ctx, `SELECT state_detail FROM sessions WHERE id = ${archived}`).includes("true"), "it isn't archived");
        mkdirSync(join(ctx.dir, "moved"));
        const to = join(ctx.dir, "moved/web");
        assert.match(await told(ctx, to), /1 worker came along/);
        for (const path of [ctx.source, `${ctx.source}.workers`, ...old, own, piFolder(ctx, ctx.source)]) assert.ok(!existsSync(path), path);
        assert.ok(existsSync(join(`${to}.workers`, "fix/.git")));
        await trust(ctx, to);
        assert.equal((await projectNow(c, to)).id, mine.id);
        keys.forEach((key, i) => assert.equal(basename(fileOf(ctx, key)), basename(old[i]), "its name, which a memory cites"));
        for (const key of keys) await goesOn(ctx, c, key);
        const history = async () => (await c.req("project.sessions", { project: mine.id })).sessions;
        assert.deepEqual((await history()).filter((one) => one.kind === "file").map((one) => one.title), ["alone"]);
        assert.equal(JSON.parse(readFileSync(fileOf(ctx, archived), "utf8").split("\n")[0]).cwd, join(`${to}.workers`, "gone"));
        // Another repository comes to the old place: nothing of the moved one's is there.
        repository(ctx.source, "theirs");
        const theirs = await projectNow(c, ctx.source);
        assert.notEqual(theirs.id, mine.id);
        assert.deepEqual((await c.req("project.sessions", { project: theirs.id })).sessions, []);
        await refused(ctx, ctx.source, /something is at .* already/, to);
        rmSync(ctx.source, { recursive: true });
        await told(ctx, ctx.source, to);
        await trust(ctx);
        assert.equal((await projectNow(c, ctx.source)).id, mine.id);
        for (const key of keys) await goesOn(ctx, c, key);
        c.close();
    },

    // Piton tries to resume them as it starts, and finds neither the project nor its worker.
    async "sessions that were live when the project was moved by hand go on once Piton is told"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        await create(ctx, "fix");
        const keys = [await live(c, ctx.source), await live(c, ctx.source, { worker: "fix" })];
        c.close();
        let to;
        await ctx.restart(() => (to = moveFolders(ctx)));
        c = connect(ctx);
        for (const key of keys) {
            await until(async () => (await entry(c, key))?.state === "failed", "it isn't kept");
            assert.match((await entry(c, key)).message, /piton project move/);
        }
        await told(ctx, to);
        await trust(ctx, to);
        for (const key of keys) {
            await c.req("session.retry", { session: key });
            await until(async () => (await entry(c, key)).state === "live", "it doesn't go on");
            await stop(c, key);
        }
        c.close();
    },

    async "a project that is itself a project folder isn't moved to where the apps can't follow"(ctx) {
        const file = join(ctx.dir, "config/config.host.toml");
        const text = readFileSync(file, "utf8");
        const only = text.replace(/^folders = .*$/m, `folders = [${JSON.stringify(ctx.source)}]`);
        assert.notEqual(only, text);
        await ctx.restart(() => writeFileSync(file, only));
        await trust(ctx);
        const c = connect(ctx);
        await projectNow(c, ctx.source);
        await refused(ctx, join(ctx.dir, "web"), /projects\.folders/);
        const to = moveFolders(ctx);
        await refused(ctx, to, /projects\.folders/);
        c.close();
    },

    async "a local settings file the user said is theirs is asked about again"(ctx) {
        const local = ".piton/config.local.toml";
        const grants = async (at) => JSON.stringify((await cli(ctx, ["trust", "status", "--json"], at)).json.trust.grants);
        const allowed = async (at) => (await cli(ctx, ["config", "get", "tools"], at)).out.includes("mine *");
        const commit = (message) => git(ctx.source, "commit", "-qm", message);
        writeFileSync(join(ctx.source, local), '[tools.permissions]\nallow = ["bash(mine *)"]\n');
        git(ctx.source, "add", "-f", local);
        commit("settings");
        assert.match(await grants(ctx.source), /config\.local\.toml comes with the repository/);
        git(ctx.source, "rm", "-q", "--cached", local);
        commit("gone");
        const claimed = await cli(ctx, ["trust", "reset", "--local-files"]);
        assert.equal(claimed.code, 0, claimed.err);
        assert.equal(await allowed(ctx.source), true, "it counts as theirs");
        const to = join(ctx.dir, "web");
        await told(ctx, to);
        assert.match(await grants(to), /config\.local\.toml comes with the repository/);
        assert.equal(await allowed(to), false, "the answer ended with the move");
        // And what comes to the old place gets nothing of it either.
        repository(ctx.source, "theirs");
        mkdirSync(join(ctx.source, ".piton"));
        cpSync(join(to, local), join(ctx.source, local));
        assert.equal(await allowed(ctx.source), false);
    },

    // To the Mac's disk, that's the same folder. So is the one where pi keeps its conversations.
    async "a project renamed only in big and small letters goes on, with every conversation listed once"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        await create(ctx, "fix");
        const mine = await projectNow(c, ctx.source);
        const keys = [await stopped(c, ctx.source), await stopped(c, ctx.source, { worker: "fix" })];
        const to = join(ctx.dir, "Repo");
        await refused(ctx, to, /rename the folder in Finder/);
        renameSync(ctx.source, to);
        await told(ctx, to);
        await trust(ctx, to);
        const now = await projectNow(c, to);
        assert.equal(now.id, mine.id);
        const listed = (await c.req("project.sessions", { project: mine.id })).sessions;
        assert.deepEqual(listed.map((one) => one.key).sort(), [...keys].sort(), JSON.stringify(listed));
        for (const key of keys) await goesOn(ctx, c, key);
        assert.equal((await entry(c, keys[1])).workspace, join(`${to}.workers`, "fix"));
        c.close();
    },

    // Killed between the commit and the last old file: what's left is an old file whose new one is there.
    async "what a move cut off at its end left is cleared up by the same command"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const key = await stopped(c, ctx.source);
        const old = fileOf(ctx, key);
        const text = readFileSync(old);
        const to = join(ctx.dir, "web");
        await told(ctx, to);
        mkdirSync(dirname(old), { recursive: true });
        writeFileSync(old, text);
        // One that isn't the project's any more, by the time the place is used again.
        const later = ownConversation(ctx, ctx.source, "later");
        appendFileSync(fileOf(ctx, key), "");
        await told(ctx, to);
        assert.ok(!existsSync(old) && existsSync(later));
        await refused(ctx, to, /nothing of it is left/);
        await trust(ctx, to);
        await goesOn(ctx, c, key);
        c.close();
    },

    // With a start of the daemon in between, which finds nothing where the project was.
    async "a moved project keeps its number, sessions, workers, and unsent text, and is asked about"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        await create(ctx, "fix", "github:o/r#1");
        const mine = await projectNow(c, ctx.source);
        const keys = [await stopped(c, ctx.source), await stopped(c, ctx.source, { worker: "fix" })];
        const target = { kind: "new_session", project: mine, checkout: { kind: "source" }, runtime: "host", item: { id: "github:o/r#2", title: "Kept" } };
        await c.req("draft.save", { draft: "kept", target, text: "typed before", at: 1 });
        await c.req("project.favorite", { project: ctx.source, favorite: true });
        const { chat } = await c.req("chat.open", { subject: { kind: "project", project: mine.id } });
        c.close();
        let to;
        await ctx.restart(() => (to = moveFolders(ctx)));
        c = connect(ctx);
        for (const key of keys) assert.equal((await entry(c, key)).state, "stopped", "kept until Piton is told");
        const gone = (await c.req("projects.list")).favorites.find((one) => one.path === ctx.source);
        assert.match(gone.reason, /piton project move/);
        // The command names the old folder through a link in its path, as `/tmp` is one.
        const alias = join(ctx.dir, "alias");
        symlinkSync(ctx.dir, alias);
        assert.match(await told(ctx, join(alias, "moved/web"), join(alias, "repo")), /web is at .*moved\/web now\n1 worker came along/);
        assert.equal(await trustOf(ctx, to), "needed", "its own yes stayed at the old place");
        assert.equal((await c.req("project.open", { project: to })).state, "trust_needed");
        await trust(ctx, to);
        const now = (await c.req("project.open", { project: to })).project;
        assert.deepEqual([now.id, now.name, now.path, now.first_open], [mine.id, "web", to, false]);
        for (const key of keys) assert.equal((await entry(c, key)).project.path, to);
        assert.equal((await entry(c, keys[1])).workspace, join(`${to}.workers`, "fix"));
        const [worker] = (await c.req("project.workers", { project: mine.id })).workers;
        assert.deepEqual([worker.name, worker.item_id, worker.base.kind], ["fix", "github:o/r#1", "recorded"]);
        assert.equal(readlinkSync(join(worker.path, ".piton/.local")), join(to, ".piton/.local"));
        assert.deepEqual((await c.req("projects.list")).favorites.map((one) => [one.path, one.state]), [[to, "available"]]);
        assert.equal((await c.req("chat.open", { subject: { kind: "project", project: mine.id } })).chat, chat);
        // An app that was away saves for the first time what was typed before.
        await c.req("draft.save", { draft: "late", target, text: "typed offline", at: 2 });
        const pictured = await c.req("draft.attach", { draft: "late", image: "i1", target, mime_type: "image/png", data: png, at: 3 });
        assert.equal(pictured.draft.images.length, 1);
        const { drafts } = await c.req("drafts.list");
        assert.deepEqual(drafts.map((draft) => [draft.key, draft.project.id]).sort(), [["kept", mine.id], ["late", mine.id]]);
        const { session } = await c.req("session.create", { draft: "kept", expected: drafts.find((draft) => draft.key === "kept").target });
        await until(async () => (await entry(c, session.key)).state === "live", "the kept text isn't sent");
        assert.equal((await entry(c, session.key)).workspace, to);
        // And a new worker is made beside it.
        const made = await cli(ctx, ["worker", "create", "next", "--json"], to);
        assert.equal(made.json.worker.path, join(`${to}.workers`, "next"), made.err);
        c.close();
    },

    async "nothing is moved while it runs, and after a refusal everything is as it was"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        await create(ctx, "fix");
        const key = await live(c, ctx.source, { worker: "fix" });
        await refused(ctx, join(ctx.dir, "web"), new RegExp(`session ${key} runs`));
        await stop(c, key);
        // Something is at the new place, if only an empty folder, or its workers' one has something else.
        mkdirSync(join(ctx.dir, "web"));
        await refused(ctx, join(ctx.dir, "web"), /something is at/);
        rmSync(join(ctx.dir, "web"), { recursive: true });
        mkdirSync(join(ctx.dir, "web.workers/other"), { recursive: true });
        await refused(ctx, join(ctx.dir, "web"), /its workers are in .*repo\.workers, and .*web\.workers is there already/);
        rmSync(join(ctx.dir, "web.workers"), { recursive: true });
        await refused(ctx, join(ctx.dir, "nowhere/web"), /not a directory/);
        await refused(ctx, join(ctx.dir, "web"), /knows no project at/, join(ctx.dir, "nothing"));
        // By hand, and another repository has the worker's name.
        const to = moveFolders(ctx);
        const worker = join(`${to}.workers`, "fix");
        renameSync(worker, join(ctx.dir, "aside"));
        cpSync(join(ctx.dir, "aside"), worker, { recursive: true });
        await refused(ctx, to, /isn't the worker Piton made/);
        assert.equal(git(worker, "config", "agent.source"), ctx.source);
        rmSync(worker, { recursive: true });
        renameSync(join(ctx.dir, "aside"), worker);
        await told(ctx, to);
        c.close();
    },

    async "only the very repository is the moved project"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const key = await stopped(c, ctx.source);
        const copy = join(ctx.dir, "copy");
        cpSync(ctx.source, copy, { recursive: true });
        await refused(ctx, copy, /one is a copy/);
        const clone = join(ctx.dir, "clone");
        execFileSync("git", ["clone", "-q", ctx.source, clone]);
        const to = moveFolders(ctx);
        await refused(ctx, clone, /isn't one Piton knows/);
        await refused(ctx, repository(join(ctx.dir, "other"), "other"), /isn't one Piton knows/);
        await refused(ctx, join(ctx.dir, "nowhere"), /knows no project at/);
        // Another one is at the old place by now, opened there, with the same configuration.
        repository(ctx.source, "theirs");
        mkdirSync(join(ctx.source, ".piton"));
        cpSync(join(to, ".piton/config.toml"), join(ctx.source, ".piton/config.toml"));
        await trust(ctx);
        const theirs = await projectNow(c, ctx.source);
        // Held with pi alone: by now it may be either's, so it stays.
        const own = ownConversation(ctx, ctx.source, "whose");
        await told(ctx, to);
        assert.ok(existsSync(own));
        assert.ok(fileOf(ctx, key).startsWith(piFolder(ctx, to)), "a session's own goes along");
        assert.equal(await trustOf(ctx, ctx.source), "trusted", "its own answer stays");
        assert.equal(await trustOf(ctx, to), "needed");
        assert.equal((await projectNow(c, ctx.source)).id, theirs.id);
        assert.notEqual((await cli(ctx, ["trust", "status", "--json"], to)).json.repository, undefined);
        c.close();
    },

    async "a new place the apps can't use is refused, and so is one in use"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const mine = await projectNow(c, ctx.source);
        await stopped(c, ctx.source);
        const outside = realpathSync(mkdtempSync(join(tmpdir(), "piton-outside-")));
        try {
            await refused(ctx, join(outside, "web"), /projects\.folders/);
        } finally {
            rmSync(outside, { recursive: true, force: true });
        }
        const to = moveFolders(ctx);
        // Opened and trusted there before Piton is told, and worked in.
        await trust(ctx, to);
        const opened = await projectNow(c, to);
        assert.notEqual(opened.id, mine.id);
        const made = await cli(ctx, ["worker", "create", "there", "--item-id", "github:o/r#5", "--json"], to);
        assert.equal(made.code, 0, made.err);
        await refused(ctx, to, /it has workers that were made there/);
        assert.equal((await cli(ctx, ["worker", "delete", made.json.worker.path, "--force", "--json"], to)).code, 0);
        await until(() => !existsSync(join(`${to}.workers`, ".deleted")) || !sql(ctx, "SELECT folder FROM clone_deletions"), "its files aren't gone");
        const key = await stopped(c, to);
        await refused(ctx, to, /was opened in Piton already, and it has sessions/);
        await c.req("session.delete", { session: key });
        await told(ctx, to);
        assert.equal(await trustOf(ctx, to), "needed", "the yes of before doesn't count");
        await trust(ctx, to);
        assert.equal((await projectNow(c, to)).id, mine.id);
        assert.equal(sql(ctx, `SELECT count(*) FROM projects WHERE id = ${opened.id}`), "0");
        c.close();
    },

    // Everything else is done by then: the folders are moved, the workers changed, the conversations written.
    async "a move that can't be saved puts everything back"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const worker = await create(ctx, "fix");
        const key = await stopped(c, ctx.source, { worker: "fix" });
        const file = fileOf(ctx, key);
        const to = join(ctx.dir, "web");
        const holder = spawn("sqlite3", [database(ctx)], { stdio: ["pipe", "pipe", "inherit"] });
        const holds = new Promise((resolve) => holder.stdout.once("data", resolve));
        holder.stdin.write("BEGIN IMMEDIATE; SELECT 'held';\n");
        await holds;
        await refused(ctx, to, /locked/);
        assert.equal(git(worker.path, "config", "agent.source"), ctx.source);
        assert.equal(readlinkSync(join(worker.path, ".piton/.local")), join(ctx.source, ".piton/.local"));
        assert.ok(existsSync(file) && !existsSync(piFolder(ctx, join(`${to}.workers`, "fix"))));
        holder.stdin.end("ROLLBACK;\n");
        await new Promise((resolve) => holder.once("exit", resolve));
        await goesOn(ctx, c, key);
        await told(ctx, to);
        c.close();
    },

    // It waits at the worker's conversation, where this test put a pipe: the folders are moved by then, and nothing else.
    async "a move that's cut off isn't one, and the same command makes it"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        const worker = await create(ctx, "fix");
        const mine = await projectNow(c, ctx.source);
        const first = await stopped(c, ctx.source);
        const key = await stopped(c, ctx.source, { worker: "fix" });
        c.close();
        const to = join(ctx.dir, "web");
        const moved = join(`${to}.workers`, "fix");
        const pipe = fileOf(ctx, key);
        renameSync(pipe, `${pipe}.aside`);
        execFileSync("mkfifo", [pipe]);
        const cut = tell(ctx, to);
        await until(() => existsSync(moved), "it isn't under way");
        ctx.daemon.kill("SIGKILL");
        await ctx.daemon.exited;
        assert.notEqual((await cut).code, 0);
        rmSync(pipe);
        renameSync(`${pipe}.aside`, pipe);
        await ctx.restart();
        c = connect(ctx);
        assert.equal((await entry(c, key)).project.path, ctx.source, "it wasn't moved");
        assert.equal((await entry(c, key)).state, "stopped");
        // Opened meanwhile, the new place is a project of its own where nobody did anything.
        await trust(ctx, to);
        const there = await projectNow(c, to);
        assert.notEqual(there.id, mine.id);
        assert.ok(existsSync(fileOf(ctx, key)), "its conversation is where it was, too");
        await told(ctx, to);
        await trust(ctx, to);
        assert.equal((await projectNow(c, to)).id, mine.id);
        assert.equal((await entry(c, key)).workspace, moved);
        assert.equal((await c.req("project.workers", { project: mine.id })).workers[0].base.kind, "recorded");
        for (const one of [first, key]) await goesOn(ctx, c, one);
        assert.ok(!existsSync(worker.path));
        c.close();
    },

    async "a moved project talks to the remote it had"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        await projectNow(c, ctx.source);
        const to = moveFolders(ctx);
        const origin = git(to, "remote", "get-url", "origin");
        const other = join(ctx.dir, "other.git");
        execFileSync("git", ["clone", "-q", "--bare", origin, other]);
        git(to, "remote", "set-url", "origin", other);
        await told(ctx, to);
        await trust(ctx, to);
        const made = await cli(ctx, ["worker", "create", "fix", "--json"], to);
        assert.notEqual(made.code, 0);
        assert.match(made.out + made.err, /other addresses than Piton remembered/);
        git(to, "remote", "set-url", "origin", origin);
        const again = await cli(ctx, ["worker", "create", "fix", "--json"], to);
        assert.equal(again.code, 0, again.out + again.err);
        c.close();
    },

    // Left so that other programs still find it. Piton followed it before, too.
    async "a project is moved for good although a link is in its old place"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const mine = await projectNow(c, ctx.source);
        await create(ctx, "fix");
        const key = await stopped(c, ctx.source, { worker: "fix" });
        const to = moveFolders(ctx);
        symlinkSync(to, ctx.source);
        symlinkSync(`${to}.workers`, `${ctx.source}.workers`);
        await told(ctx, to);
        await trust(ctx, to);
        assert.equal((await projectNow(c, to)).id, mine.id);
        assert.equal((await entry(c, key)).workspace, join(`${to}.workers`, "fix"));
        c.close();
    },
}, runWorker);
