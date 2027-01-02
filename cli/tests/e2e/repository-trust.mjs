// End-to-end tests of whose trust counts (`crate::trust`, `project/repository.rs`): an answer is for one project's very
// repository. Each repository here has an extension for pi that leaves a file when it runs, so what pi really loaded shows.
// Usage (in cli/): cargo build && node tests/e2e/repository-trust.mjs, or `mise run cli:test:sockets`.
import { execFileSync } from "node:child_process";
import { appendFileSync, chmodSync, copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { configHome, liveSession, newSession, piton, projectNow, startSession } from "./config.mjs";
import { agentRequest, cli, git, pausedCheckout, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const fakeFnox = resolve(import.meta.dirname, "../fixtures/fake-fnox.sh");
const client = (ctx) => viewClient(join(ctx.dir, "state/piton.sock"));
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};
const entry = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
const status = async (ctx, path) => {
    const asked = await cli(ctx, ["trust", "status", "--json"], path);
    assert.equal(asked.code, 0, asked.err);
    return asked.json;
};
const state = async (ctx, path) => {
    const { trust } = await status(ctx, path);
    return trust.state === "not_covered" ? trust.why.kind : trust.state;
};
const allow = async (ctx, path) => {
    const allowed = await cli(ctx, ["trust", "allow"], path);
    assert.equal(allowed.code, 0, allowed.err);
};
const commit = (path, message) =>
    git(path, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message);
const ran = (ctx, who) => existsSync(join(ctx.dir, `ran-${who}`));
const forget = (ctx, who) => rmSync(join(ctx.dir, `ran-${who}`), { force: true });
/// What `who`'s files let in: a committed grant, and an extension that says it ran.
const fill = (ctx, path, who) => {
    mkdirSync(join(path, ".pi/extensions"), { recursive: true });
    mkdirSync(join(path, ".piton"), { recursive: true });
    writeFileSync(join(path, ".piton/config.toml"), '[sandbox]\npresets = ["rust"]\n');
    const left = JSON.stringify(join(ctx.dir, `ran-${who}`));
    writeFileSync(join(path, ".pi/extensions/says.ts"), `import { writeFileSync } from "node:fs";\nwriteFileSync(${left}, "x");\nexport default () => {};\n`);
};
/// A repository with a history of its own.
const repository = (ctx, name, who = name) => {
    const path = join(ctx.dir, name);
    mkdirSync(path, { recursive: true });
    git(path, "init", "-q", "-b", "main");
    fill(ctx, path, who);
    git(path, "add", ".");
    commit(path, who);
    return path;
};
/// `mine`, trusted, with a stopped session, and `theirs`.
const contested = async (ctx, c) => {
    const app = repository(ctx, "app", "mine");
    repository(ctx, "theirs");
    await allow(ctx, app);
    return { app, key: await stopped(c, app) };
};
const live = async (c, project, more) => {
    const session = await liveSession(c, project, { prompt: "hi", ...more });
    assert.equal(session.state, "live", JSON.stringify(session));
    await until(async () => (await entry(c, session.key)).status === "idle", "it didn't settle");
    return session.key;
};
const stopped = async (c, project, more) => {
    const key = await live(c, project, more);
    await c.req("session.stop", { session: key });
    await until(async () => (await entry(c, key)).state === "stopped", "it didn't stop");
    return key;
};
/// Puts `from` in `app`'s place, which goes to `away`.
const put = (ctx, app, from, away) => {
    renameSync(app, join(ctx.dir, away));
    renameSync(join(ctx.dir, from), app);
};
const elsewhere = /another project's repository is at/;
/// What the command line says to an answer given through a worker Piton didn't make.
const notTheirs = /isn't a worker Piton made|no answer can be kept, so nothing was recorded/;
const asks = async (c, app, why) => {
    const tried = await liveSession(c, app);
    assert.equal(tried.trust_needed?.asked, why, JSON.stringify(tried));
    return tried.trust_needed;
};
/// The daemon again, with pi behind a fnox that reads its secrets for as long as `ctx.hold()` says.
const behindFnox = async (ctx) => {
    const file = join(configHome(ctx.dir), "config.host.toml");
    const held = join(ctx.dir, "fake-fnox-stuck");
    ctx.hold = () => writeFileSync(held, "");
    ctx.letGo = () => rmSync(held);
    ctx.env.FAKE_FNOX_DIR = ctx.dir;
    await ctx.restart(() => {
        const text = readFileSync(file, "utf8");
        const on = text.replace(/(\[integrations\.fnox\]\n)enabled = false/, `$1enabled = true\ncommand = ${JSON.stringify([fakeFnox])}`);
        assert.notEqual(on, text);
        writeFileSync(file, on);
    });
};
/// How often fnox was started, and a wait until it was `n` times.
const starts = (ctx) => {
    const file = join(ctx.dir, "fake-fnox-starts");
    return existsSync(file) ? readFileSync(file, "utf8").trim().split("\n").length : 0;
};
const started = (ctx, n) => until(() => starts(ctx) >= n, "fnox didn't start");
/// A bare `origin` for the repository at `path`.
const withRemote = (ctx, path) => {
    const origin = `${path}-origin.git`;
    execFileSync("git", ["clone", "-q", "--bare", path, origin]);
    git(path, "remote", "add", "origin", origin);
    git(path, "fetch", "-q");
    git(path, "remote", "set-head", "origin", "main");
};
const held = (checkout) => until(checkout.reached, "no worker is at its checkout");
/// The addresses Piton remembers for the project with this number.
const remembered = (ctx, project) => {
    const file = join(ctx.dir, "state/git", String(project), "address.json");
    return existsSync(file) ? readFileSync(file, "utf8") : undefined;
};
const makes = async (ctx, app, name) => {
    const made = await cli(ctx, ["worker", "create", name, "--json"], app);
    assert.equal(made.code, 0, made.out + made.err);
    return made.json.worker.path;
};
/// An app's answer to `needed`, in `workspace`.
const answer = (workspace, needed, decision = "trusted") => ({
    workspace,
    about: needed.about,
    source: needed.source,
    decision,
    repository: needed.repository,
    grants: needed.grants,
});
/// The agent channel of session `key`'s pi, which was prompted with `env`.
const channel = async (c, key) => {
    await c.req("session.watch", { session: key });
    let tool;
    await until(async () => {
        const { items } = await c.req("conversation.history", { session: key, before: Number.MAX_SAFE_INTEGER, limit: 50 });
        return (tool = items.findLast((item) => item.type === "tool" && item.status === "done"));
    }, "its pi said nothing");
    const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
    return { token, relay };
};
const failed = async (c, key) => {
    await until(async () => (await entry(c, key)).state === "failed", "it didn't fail");
    return entry(c, key);
};

await runCases({
    async "work in a trusted repository never asks again"(ctx) {
        let c = client(ctx);
        const app = repository(ctx, "app", "mine");
        await allow(ctx, app);
        const key = await stopped(c, app);
        assert.ok(ran(ctx, "mine"));
        commit(app, "two");
        git(app, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--amend", "--allow-empty", "-m", "rewritten");
        git(app, "checkout", "-q", "-b", "other");
        git(app, "gc", "-q", "--prune=now");
        assert.equal(await state(ctx, app), "trusted");
        renameSync(app, join(ctx.dir, "away"));
        renameSync(join(ctx.dir, "away"), app);
        c.close();
        await ctx.restart();
        c = client(ctx);
        await c.req("session.resume", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't resume");
        await live(c, app);
        const worker = await cli(ctx, ["worker", "create", "fix", "--json"], app);
        // Without a remote, no worker can be made: the project's own answers are what's shown here.
        assert.notEqual(worker.code, 0);
        c.close();
    },

    async "another repository is asked about, and is another project"(ctx) {
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        const mine = (await c.req("project.open", { project: app })).project.id;
        forget(ctx, "mine");
        put(ctx, app, "theirs", "mine");
        const refused = await c.reqRaw("session.resume", { session: key });
        assert.match(refused.error, elsewhere);
        assert.equal((await entry(c, key)).state, "stopped");
        for (const type of ["models.list", "commands.list", "files.list"]) {
            assert.match((await c.reqRaw(type, { session: key })).error, elsewhere, type);
        }
        const needed = await asks(c, app, "another_repository");
        assert.equal((await cli(ctx, ["config", "check"], app)).out.match(/trust: .*/)[0].includes("not decided"), true);
        assert.match((await c.reqRaw("project.sessions", { project: mine })).error, elsewhere);
        await c.req("trust.decide", answer(app, needed, "declined"));
        const theirs = await live(c, app);
        assert.ok(!ran(ctx, "theirs"), "declined: pi loads none of its files");
        const shown = await c.req("sessions.list");
        const of = (session) => shown.sessions.find((s) => s.key === session).project.id;
        assert.deepEqual([of(key), of(theirs) === mine], [mine, false], "each under its own project");
        const history = await c.req("project.sessions", { project: of(theirs) });
        assert.ok(!history.sessions.some((s) => s.key === key), "nor in its History");
        // The first one back: its session, and its trust.
        await c.req("session.stop", { session: theirs });
        await until(async () => (await entry(c, theirs)).state === "stopped", "it didn't stop");
        put(ctx, app, "mine", "theirs");
        await c.req("session.resume", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't resume at home");
        assert.ok(ran(ctx, "mine"));
        assert.match((await c.reqRaw("session.resume", { session: theirs })).error, elsewhere);
        c.close();
    },

    async "a fresh clone and a copy are asked about once, and stay the project"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        await allow(ctx, app);
        const key = await stopped(c, app);
        execFileSync("git", ["clone", "-q", app, join(ctx.dir, "clone")]);
        execFileSync("cp", ["-R", app, join(ctx.dir, "copy")]);
        let away = 0;
        for (const from of ["clone", "copy"]) {
            forget(ctx, "mine");
            put(ctx, app, from, `away-${++away}`);
            await c.req("session.resume", { session: key });
            const { error } = await failed(c, key);
            assert.equal(error.needed.asked, "another_repository");
            assert.ok(!ran(ctx, "mine"), from);
            await c.req("trust.decide", answer(app, error.needed));
            await c.req("session.retry", { session: key });
            await until(async () => (await entry(c, key)).state === "live", "it doesn't go on");
            assert.ok(ran(ctx, "mine"));
            await c.req("session.stop", { session: key });
            await until(async () => (await entry(c, key)).state === "stopped", "it didn't stop");
        }
        c.close();
    },

    async "a shallow clone stays the project, and a Git folder made anew is another one"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        // So that a clone of one commit leaves something out.
        commit(app, "two");
        await allow(ctx, app);
        const key = await stopped(c, app);
        const first = (await entry(c, key)).project.id;
        execFileSync("git", ["clone", "-q", "--depth", "1", `file://${app}`, join(ctx.dir, "shallow")]);
        assert.equal(git(join(ctx.dir, "shallow"), "rev-parse", "--is-shallow-repository").toString().trim(), "true");
        forget(ctx, "mine");
        put(ctx, app, "shallow", "away");
        await c.req("session.resume", { session: key });
        const { error } = await failed(c, key);
        assert.equal(error.needed.asked, "another_repository");
        assert.ok(!ran(ctx, "mine"), "asked before pi loads its files");
        await c.req("trust.decide", answer(app, error.needed));
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't go on");
        assert.equal((await entry(c, key)).project.id, first);
        await c.req("session.stop", { session: key });

        const other = repository(ctx, "other", "others");
        await allow(ctx, other);
        const old = await stopped(c, other);
        const was = (await entry(c, old)).project.id;
        forget(ctx, "others");
        rmSync(join(other, ".git"), { recursive: true });
        git(other, "init", "-q", "-b", "main");
        git(other, "add", ".");
        commit(other, "begun anew");
        assert.match((await c.reqRaw("session.resume", { session: old })).error, elsewhere);
        const needed = await asks(c, other, "another_repository");
        assert.ok(!ran(ctx, "others"), "asked before pi loads its files");
        await c.req("trust.decide", answer(other, needed));
        const anew = await live(c, other);
        assert.notEqual((await entry(c, anew)).project.id, was);
        assert.equal((await entry(c, old)).project.id, was);
        c.close();
    },

    async "through a link, and a linked folder above, nothing else gets the trust"(ctx) {
        const c = client(ctx);
        mkdirSync(join(ctx.dir, "team"));
        mkdirSync(join(ctx.dir, "place"));
        const app = repository(ctx, "team/app", "mine");
        const other = repository(ctx, "place/app", "theirs");
        await allow(ctx, app);
        const key = await stopped(c, app);
        renameSync(app, join(ctx.dir, "mine"));
        symlinkSync(other, app);
        const tried = async () => {
            assert.equal((await c.reqRaw("session.resume", { session: key })).ok, false);
            // A session asked for by the folder alone is the known project's, which isn't there.
            const made = await c.reqRaw("session.create", { target: newSession(app), text: "x", title: "Linked" });
            assert.match(made.error, /is a checkout of/);
            // Opened by its path, it's what is there now.
            const { needed } = await c.req("project.open", { project: app });
            assert.equal(needed?.source, other);
        };
        await tried();
        rmSync(app);
        renameSync(join(ctx.dir, "mine"), app);
        renameSync(join(ctx.dir, "team"), join(ctx.dir, "away"));
        symlinkSync(join(ctx.dir, "place"), join(ctx.dir, "team"));
        await tried();
        assert.ok(!ran(ctx, "theirs"));
        c.close();
    },

    async "files copied into the same folders are asked about, by a resume and by the daemon's start"(ctx) {
        let c = client(ctx);
        const { app, key } = await contested(ctx, c);
        await c.req("session.resume", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't resume");
        const log = join(app, ".git/logs/HEAD");
        const kept = readFileSync(log);
        const copy = () => {
            fill(ctx, app, "theirs");
            copyFileSync(join(ctx.dir, "theirs/.git/logs/HEAD"), log);
        };
        c.close();
        await ctx.restart(copy);
        c = client(ctx);
        assert.equal((await failed(c, key)).error.kind, "trust_needed");
        await c.req("session.retry", { session: key });
        assert.equal((await failed(c, key)).error.kind, "trust_needed", "asked, whoever tries");
        assert.ok(!ran(ctx, "theirs"));
        // Its own files and log are back.
        git(app, "checkout", "-q", "--", ".");
        writeFileSync(log, kept);
        assert.equal(await state(ctx, app), "trusted");
        c.close();
    },

    async "an answer is for the repository that was shown"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        const { needed } = await c.req("project.open", { project: app });
        // Asked at its path, answered for what's there by then.
        const decide = (path, shown) => c.reqRaw("trust.decide", { ...answer(path, shown), source: realpathSync(path) });
        const given = async (path) => cli(ctx, ["trust", "allow", "--grants", JSON.stringify(needed.grants), "--repository", String(needed.repository)], path);
        const refused = async (path) => {
            const tried = await decide(path, needed);
            assert.equal(tried.ok, false);
            assert.match(tried.error, /changed since you were asked/);
            const cli = await given(path);
            assert.equal(cli.code, 4, cli.err);
            assert.notEqual(await state(ctx, path), "trusted");
        };
        // Another one, with the same grants.
        repository(ctx, "theirs");
        put(ctx, app, "theirs", "mine");
        await refused(app);
        put(ctx, app, "mine", "theirs");
        // Its files, copied into the same folders.
        const log = join(app, ".git/logs/HEAD");
        const kept = readFileSync(log);
        copyFileSync(join(ctx.dir, "theirs/.git/logs/HEAD"), log);
        await refused(app);
        writeFileSync(log, kept);
        // The same one, moved, with a link in its place.
        const moved = join(ctx.dir, "moved");
        renameSync(app, moved);
        symlinkSync(moved, app);
        await refused(app);
        rmSync(app);
        renameSync(moved, app);
        // Work in it changes nothing.
        commit(app, "meanwhile");
        assert.equal((await decide(app, needed)).ok, true);
        assert.equal(await state(ctx, app), "trusted");
        const alone = await cli(ctx, ["trust", "allow", "--grants", "[]"], app);
        assert.match(alone.err, /--repository/);
        c.close();
    },

    async "a session that waits for its worker stays its project's"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        repository(ctx, "theirs");
        await allow(ctx, app);
        // Without a remote, no worker can be made.
        const target = newSession(app, "new_worker");
        const key = (await c.req("session.create", { target, text: "only for mine", title: "Work" })).session.key;
        await failed(c, key);
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        await c.req("session.retry", { session: key });
        await until(async () => elsewhere.test((await entry(c, key)).message ?? ""), "it doesn't say why");
        assert.ok((await entry(c, key)).draft, "its prompt is kept");
        // A new one of the project that's there now gets as far as it would anywhere.
        const other = { ...target, project: await projectNow(c, app) };
        const theirs = (await c.req("session.create", { target: other, text: "x", title: "Other" })).session.key;
        assert.doesNotMatch((await failed(c, theirs)).message, elsewhere);
        c.close();
    },

    async "a failed session's question is asked anew for what's there now"(ctx) {
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        for (const name of ["first", "second"]) execFileSync("git", ["clone", "-q", app, join(ctx.dir, name)]);
        forget(ctx, "mine");
        put(ctx, app, "first", "away");
        await c.req("session.resume", { session: key });
        const first = (await failed(c, key)).error.needed;
        put(ctx, app, "second", "first");
        const refused = await c.reqRaw("trust.decide", answer(app, first));
        assert.match(refused.error, /changed since you were asked/);
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).error?.needed?.repository !== first.repository, "it isn't asked anew");
        const second = (await failed(c, key)).error.needed;
        assert.deepEqual([second.asked, ran(ctx, "mine")], ["another_repository", false]);
        await c.req("trust.decide", answer(app, second));
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't go on");
        c.close();
    },

    async "a worker made of another repository has only that one's trust"(ctx) {
        const c = client(ctx);
        const { app } = await contested(ctx, c);
        withRemote(ctx, join(ctx.dir, "theirs"));
        put(ctx, app, "theirs", "mine");
        const made = await cli(ctx, ["worker", "create", "fix", "--json"], app);
        assert.equal(made.code, 0, made.err);
        put(ctx, app, "mine", "theirs");
        assert.equal(await state(ctx, app), "trusted");
        assert.equal(await state(ctx, made.json.worker.path), "unknown_clone");
        const tried = await liveSession(c, app, { checkout: { worker: "fix" } });
        assert.match(tried.error, /isn't the worker Piton made there/);
        assert.ok(!ran(ctx, "theirs"));
        c.close();
    },

    async "a creation that waited goes on only for the repository it was asked for"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        withRemote(ctx, app);
        repository(ctx, "theirs");
        await allow(ctx, app);
        const { project } = await c.req("project.open", { project: app });
        const checkout = pausedCheckout(ctx, app);
        const create = async (title) => (await c.req("session.create", { target: newSession(app, "new_worker"), text: title, title })).session.key;
        const one = await create("One");
        await held(checkout);
        const two = await create("Two");
        await until(async () => (await entry(c, two)).step === "worker", "it isn't at its worker");
        put(ctx, app, "theirs", "mine");
        checkout.release();
        for (const key of [one, two]) {
            const { message, draft } = await failed(c, key);
            assert.match(message, /another (repository|folder|project's repository)/);
            assert.ok(draft, "its prompt is kept");
        }
        assert.deepEqual(["one", "two"].map((name) => existsSync(join(`${app}.workers`, name))), [false, false]);
        put(ctx, app, "mine", "theirs");
        assert.equal((await entry(c, two)).project.id, project.id, "its project is still its own");
        await c.req("session.retry", { session: two });
        await until(async () => (await entry(c, two)).state === "live", "it doesn't go on at home");
        assert.equal(await state(ctx, join(`${app}.workers`, "two")), "trusted");
        c.close();
    },

    async "what took a clone's place while it was made is neither recorded nor removed"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        withRemote(ctx, app);
        await allow(ctx, app);
        const other = join(ctx.dir, "other");
        // Another folder at its path, and another repository in the very folder.
        const replace = {
            folder: (path) => {
                renameSync(path, join(ctx.dir, "made"));
                renameSync(other, path);
            },
            inside: (path) => {
                for (const name of readdirSync(path)) rmSync(join(path, name), { recursive: true });
                for (const name of readdirSync(other)) renameSync(join(other, name), join(path, name));
                rmSync(other, { recursive: true });
            },
        };
        for (const [name, put] of Object.entries(replace)) {
            execFileSync("git", ["clone", "-q", app, other]);
            git(other, "config", "agent.source", app);
            writeFileSync(join(other, "own"), "x");
            const checkout = pausedCheckout(ctx, app);
            const making = cli(ctx, ["worker", "create", name, "--json"], app);
            await held(checkout);
            const path = join(`${app}.workers`, name);
            put(path);
            checkout.release();
            assert.notEqual((await making).code, 0, name);
            assert.ok(existsSync(join(path, "own")), `${name}: it stays`);
            assert.equal(await state(ctx, path), "unknown_clone", name);
        }
        c.close();
    },

    async "the Assistant's folder is asked about for the repository that's in it"(ctx) {
        const c = client(ctx);
        const { chat } = await c.req("chat.open", { subject: { kind: "app" } });
        await c.reqRaw("chat.send", { chat, message_id: "a", text: "hi" });
        const folder = join(ctx.dir, "chat");
        await until(() => existsSync(join(folder, ".git")), "it has no folder");
        fill(ctx, folder, "mine");
        const shown = await status(ctx, folder);
        const other = join(ctx.dir, "other");
        mkdirSync(other);
        git(other, "init", "-q");
        fill(ctx, other, "theirs");
        put(ctx, folder, "other", "first");
        const given = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(shown.trust.grants), "--repository", String(shown.repository)], folder);
        assert.equal(given.code, 4, given.err);
        assert.equal(await state(ctx, folder), "needed");
        c.close();
    },

    async "a worker shares the trust only as Piton made it"(ctx) {
        const c = client(ctx);
        fill(ctx, ctx.source, "mine");
        appendFileSync(join(ctx.source, ".piton/config.toml"), '[sandbox.filesystem]\n"/source-grant" = "write"\n');
        const sandbox = async (path) => {
            const resolved = await cli(ctx, ["config", "get", "sandbox"], path);
            assert.equal(resolved.code, 0, resolved.err);
            return resolved.out;
        };
        git(ctx.source, "add", ".");
        git(ctx.source, "commit", "-q", "-m", "files for pi");
        git(ctx.source, "push", "-q");
        await allow(ctx, ctx.source);
        const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
        const { path } = made.json.worker;
        const key = await stopped(c, ctx.source, { checkout: { worker: "fix" } });
        assert.ok(ran(ctx, "mine"), "a worker Piton made has it");
        assert.equal(await state(ctx, path), "trusted");
        assert.match(await sandbox(path), /source-grant/);
        // Another checkout in its place that names the same source.
        const imitate = (name) => {
            const at = join(`${ctx.source}.workers`, name);
            execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), at]);
            git(at, "config", "agent.source", ctx.source);
            fill(ctx, at, "theirs");
            return at;
        };
        renameSync(path, join(ctx.dir, "away"));
        imitate("fix");
        const refused = await c.reqRaw("session.resume", { session: key });
        assert.match(refused.error, /isn't the worker Piton made there/);
        assert.match((await liveSession(c, ctx.source, { checkout: { worker: "fix" } })).error, /isn't the worker Piton made there/);
        assert.equal(await state(ctx, path), "unknown_clone");
        // One Piton never made runs with the restrictions alone.
        const own = imitate("mine");
        assert.equal(await state(ctx, own), "unknown_clone");
        assert.doesNotMatch(await sandbox(own), /source-grant/);
        assert.match((await cli(ctx, ["config", "check"], own)).out, /Piton didn't make this worker/);
        await live(c, ctx.source, { checkout: { worker: "mine" } });
        assert.ok(!ran(ctx, "theirs"), "pi loads none of its files");
        // Nor has it a say about its source: no answer, no reset, no claim is taken there, also with the source's number.
        const shown = await status(ctx, ctx.source);
        assert.equal((await status(ctx, own)).repository, null);
        const given = ["--grants", JSON.stringify(shown.trust.grants), "--repository", String(shown.repository)];
        for (const asked of [["allow"], ["deny"], ["deny", ...given], ["reset"], ["reset", "--local-files"]]) {
            const tried = await cli(ctx, ["trust", ...asked], own);
            assert.notEqual(tried.code, 0, asked.join(" "));
            assert.match(tried.err, notTheirs, asked.join(" "));
        }
        assert.deepEqual(await status(ctx, ctx.source), shown);
        c.close();
    },

    // Which repository it is can't be told then. Its deletion is for the folder.
    async "a worker whose Git log can't be read can still be deleted"(ctx) {
        const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
        assert.equal(made.code, 0, made.err);
        const { path } = made.json.worker;
        chmodSync(join(path, ".git/logs/HEAD"), 0o000);
        const deleted = await cli(ctx, ["worker", "delete", path, "--force", "--json"]);
        assert.equal(deleted.code, 0, deleted.err || deleted.out);
        assert.ok(!existsSync(path));
    },

    async "another project's repository doesn't take over the workers beside it"(ctx) {
        const c = client(ctx);
        await allow(ctx, ctx.source);
        await cli(ctx, ["worker", "create", "fix", "--json"]);
        await stopped(c, ctx.source, { checkout: { worker: "fix" } });
        repository(ctx, "theirs");
        put(ctx, ctx.source, "theirs", "mine");
        await allow(ctx, ctx.source);
        const taken = await liveSession(c, ctx.source, { checkout: { worker: "fix" } });
        assert.match(taken.error, /isn't the worker Piton made there/);
        assert.equal(await state(ctx, join(`${ctx.source}.workers`, "fix")), "unknown_clone");
        c.close();
    },

    async "each project's workers stay its own at a shared path, also when one is deleted with its children's"(ctx) {
        const c = client(ctx);
        const app = ctx.source;
        await allow(ctx, app);
        const worker = async (name, item) => {
            const made = await cli(ctx, ["worker", "create", name, "--item-id", `github:o/r#${item}`, "--json"]);
            assert.equal(made.code, 0, made.err);
            return made.json.worker.path;
        };
        const [parent, child] = [await worker("parent", 10), await worker("child", 11)];
        const { key: recorder, token, relay } = await piSession(c, app);
        const record = async (request) => {
            const answer = await agentRequest(relay, token, request);
            assert.equal(answer.type, "relations", JSON.stringify(answer));
        };
        await record({
            type: "workflow_entity_started",
            start: "new",
            directory: join(app, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: { id: "github:o/r#10", reference: "#10", title: "Ten" } },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        await record({ type: "children_planned", parent: "github:o/r#10", children: [{ id: "github:o/r#11", reference: "#11", title: "Eleven" }] });
        await c.req("session.stop", { session: recorder });
        const session = await stopped(c, app, { checkout: { worker: "child" } });
        await c.req("draft.save", { draft: "kept", target: newSession(app, { worker: "child" }), text: "for the child", at: 1 });
        const listed = async () => {
            const { json } = await cli(ctx, ["worker", "ls", "--json"]);
            return json.workers.map((worker) => [worker.path, worker.item_id]).sort();
        };
        const mine = [[child, "github:o/r#11"], [parent, "github:o/r#10"]];
        assert.deepEqual(await listed(), mine);
        withRemote(ctx, repository(ctx, "theirs"));
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        assert.deepEqual(await listed(), [], "none of them is its");
        const taken = await cli(ctx, ["worker", "create", "child", "--json"]);
        assert.notEqual(taken.code, 0, "the folder is there");
        // Its own worker for the same item, and before the other by name.
        const theirs = await worker("another", 11);
        assert.deepEqual(await listed(), [[theirs, "github:o/r#11"]]);
        // Nor does anything asked from a worker of the first one start in the other, or show what's its.
        const before = (await c.req("sessions.list")).sessions.length;
        for (const args of [
            ["start", "--source", "--host", "--title", "x", "--prompt", "hi"],
            ["worker", "create", "more", "--json"],
            ["worker", "ls", "--json"],
        ]) {
            const refused = await cli(ctx, args, child);
            assert.notEqual(refused.code, 0, args.join(" "));
            assert.match(refused.err + refused.out, /isn't the worker Piton made there/, args.join(" "));
        }
        assert.equal((await c.req("sessions.list")).sessions.length, before, "nothing was started");
        assert.ok(!existsSync(join(`${app}.workers`, "more")));
        const check = async () => {
            const asked = await c.req("worker.delete_check", { path: parent });
            assert.deepEqual(asked.children?.map((c) => c.worker.path), [child], JSON.stringify(asked));
            return asked.seen;
        };
        await check();
        put(ctx, app, "mine", "theirs");
        await allow(ctx, app);
        assert.deepEqual(await listed(), mine, "they're there again");
        assert.equal((await entry(c, session)).state, "stopped");
        assert.ok((await c.req("sessions.list")).drafts.some((draft) => draft.key === "kept"), "its draft is kept");
        await check();
        put(ctx, app, "theirs", "mine");
        assert.deepEqual(await c.req("worker.delete", { path: parent, seen: await check() }), { state: "deleting" });
        await until(() => !existsSync(parent) && !existsSync(child), "they aren't deleted");
        assert.ok(existsSync(theirs), "the other project's stays");
        assert.deepEqual(await listed(), [[theirs, "github:o/r#11"]]);
        c.close();
    },

    async "a folder without Git is trusted and asked about like a repository"(ctx) {
        const c = client(ctx);
        const plain = (name) => {
            mkdirSync(join(ctx.dir, name));
            fill(ctx, join(ctx.dir, name), name);
            return join(ctx.dir, name);
        };
        const app = plain("app");
        plain("theirs");
        // The apps open repositories only; `piton start` takes any folder.
        const start = () => cli(ctx, ["start", app, "--source", "--host", "--title", "x", "--prompt", "hi"]);
        assert.match((await start()).err, /needs your trust before a launch:/);
        await allow(ctx, app);
        const key = await startSession(piton, ctx, app);
        await c.req("session.stop", { session: key });
        assert.ok(ran(ctx, "app"));
        writeFileSync(join(app, "work"), "x");
        assert.equal(await state(ctx, app), "trusted");
        put(ctx, app, "theirs", "mine");
        assert.match((await start()).err, /it isn't the repository you answered for before/);
        assert.ok(!ran(ctx, "theirs"));
        put(ctx, app, "mine", "theirs");
        assert.equal(await state(ctx, app), "trusted");
        git(app, "init", "-q", "-b", "main");
        assert.notEqual(await state(ctx, app), "trusted", "a repository now");
        c.close();
    },

    async "an agent reaches only its own project's agents"(ctx) {
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        const { key: own, token, relay } = await piSession(c, app);
        const ask = (request) => agentRequest(relay, token, request);
        const agent = { kind: "session", session: key };
        for (const op of [{ kind: "read", agent }, { kind: "search", agent, query: "hi" }]) {
            const answer = await ask({ type: "agent_conversation", op });
            assert.equal(answer.type, "conversation_refused", JSON.stringify(answer));
            assert.equal(answer.refusal.kind, "other_project", JSON.stringify(answer));
        }
        const sent = await ask({ type: "message_send", kind: "send", to: { kind: "agent", agent }, text: "hello" });
        assert.match(JSON.stringify(sent), /other_project/);
        // One of its own project is listed and reached.
        const another = await stopped(c, app);
        const listed = await ask({ type: "message_send", kind: "list_agents" });
        assert.equal(listed.type, "agents", JSON.stringify(listed));
        const sessions = listed.agents.map((agent) => agent.address.session).filter(Boolean);
        assert.deepEqual(sessions, [another], JSON.stringify(listed));
        const read = await ask({ type: "agent_conversation", op: { kind: "read", agent: { kind: "session", session: another } } });
        assert.equal(read.type, "conversation_page", JSON.stringify(read));
        await c.req("session.stop", { session: own });
        c.close();
    },

    async "a parent's messages and its child's stay in their project at a shared path"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        repository(ctx, "theirs");
        await allow(ctx, app);
        const item = (n) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title: `Item ${n}` });
        const send = (pi, to) => agentRequest(pi.relay, pi.token, { type: "message_send", kind: "send", to, text: "hello" });
        // An Epic's chat, from a session that it started: the chat's session runs on the host, as the project's setting says.
        writeFileSync(join(app, ".piton/config.local.toml"), '[sessions.defaults]\nruntime = "host"\n');
        withRemote(ctx, app);
        const recorder = await piSession(c, app);
        const record = async (request) => {
            const answer = await agentRequest(recorder.relay, recorder.token, request);
            assert.equal(answer.type, "relations", JSON.stringify(answer));
        };
        await record({
            type: "workflow_entity_started",
            start: "new",
            directory: join(app, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: item(10) },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        await record({ type: "children_planned", parent: item(10).id, children: [item(11)] });
        const working = async (n, project = app) => {
            const session = await liveSession(c, project, { prompt: "env", item: item(n) });
            assert.equal(session.state, "live", JSON.stringify(session));
            return { key: session.key, ...(await channel(c, session.key)) };
        };
        const mine = await working(11);
        const subject = { kind: "parent", project: (await c.req("project.open", { project: app })).project.id, item: item(10) };
        const { chat } = await c.req("chat.open", { subject });
        await c.req("chat.send", { chat, message_id: "env", text: "env" });
        let running;
        await until(async () => (running = (await c.req("chat.open", { subject })).session)?.state === "live" && running.status === "idle", "the chat doesn't run");
        const parent = await channel(c, running.key);
        assert.equal((await send(mine, { kind: "parent" })).type, "message_sent");
        /// The session that message `sent` is for.
        const got = async (sent) => {
            assert.equal(sent.type, "message_sent", JSON.stringify(sent));
            const query = `SELECT json_extract(recipient, '$.session') FROM messages WHERE id = ${sent.id}`;
            return Number(execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]));
        };
        assert.equal(await got(await send(parent, { kind: "child", child: { kind: "item", item: "#11" } })), mine.key);
        // Another project, in another folder, works on the same item: its newer session isn't this chat's child.
        const other = repository(ctx, "other");
        await allow(ctx, other);
        const elsewhere = await working(11, other);
        const refused = await send(parent, { kind: "child", child: { kind: "session", session: elsewhere.key } });
        assert.equal(refused.type, "message_refused", JSON.stringify(refused));
        assert.equal(await got(await send(parent, { kind: "child", child: { kind: "item", item: "#11" } })), mine.key);
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        const theirs = await working(11);
        // The newest session for the item is the other project's now, and the relations are the path's.
        const up = await send(theirs, { kind: "parent" });
        assert.equal(up.refusal?.kind, "other_project", JSON.stringify(up));
        const direct = await send(parent, { kind: "child", child: { kind: "session", session: theirs.key } });
        assert.equal(direct.type, "message_refused", JSON.stringify(direct));
        const down = await send(parent, { kind: "child", child: { kind: "item", item: "#11" } });
        assert.equal(await got(down), mine.key, "its own child");
        c.close();
    },

    async "a repository first seen empty is known by its history later, also without a log"(ctx) {
        const c = client(ctx);
        const app = join(ctx.dir, "app");
        mkdirSync(app);
        git(app, "init", "-q", "-b", "main");
        git(app, "config", "core.logAllRefUpdates", "false");
        fill(ctx, app, "mine");
        await allow(ctx, app);
        const key = await stopped(c, app);
        const mine = (await c.req("project.open", { project: app })).project.id;
        git(app, "add", ".");
        commit(app, "mine");
        assert.ok(!existsSync(join(app, ".git/logs/HEAD")), "it keeps no log");
        await c.req("project.open", { project: app });
        const known = () => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), `SELECT first_commits IS NOT NULL FROM project_folders WHERE project = ${mine} AND kind = 'source'`]).toString().trim();
        await until(() => known() === "1", "its first commits aren't read");
        repository(ctx, "theirs");
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        const opened = (await c.req("project.open", { project: app })).project;
        assert.notEqual(opened.id, mine, "another project");
        assert.equal(opened.first_open, true, "never worked in: the app begins at its chat, which is its own");
        assert.match((await c.reqRaw("session.resume", { session: key })).error, elsewhere);
        c.close();
    },

    async "a history that's read while another repository comes to its path isn't kept for the first one"(ctx) {
        // Git waits there while it's held.
        const [held, asked, bin] = ["held", "asked", "bin"].map((name) => join(ctx.dir, name));
        const real = execFileSync("/bin/sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
        mkdirSync(bin);
        writeFileSync(
            join(bin, "git"),
            `#!/bin/sh\ncase "$*" in *--max-parents=0*) if [ -e ${held} ]; then touch ${asked}; while [ -e ${held} ]; do sleep 0.1; done; fi ;; esac\nexec ${real} "$@"\n`,
            { mode: 0o755 },
        );
        ctx.env.PATH = `${bin}:${ctx.env.PATH}`;
        await ctx.restart();
        const c = client(ctx);
        const app = join(ctx.dir, "app");
        mkdirSync(app);
        git(app, "init", "-q", "-b", "main");
        git(app, "config", "core.logAllRefUpdates", "false");
        fill(ctx, app, "mine");
        await allow(ctx, app);
        const mine = (await c.req("project.open", { project: app })).project.id;
        git(app, "add", ".");
        commit(app, "mine");
        const first = git(app, "rev-parse", "HEAD");
        repository(ctx, "theirs");
        writeFileSync(held, "");
        await c.req("project.open", { project: app });
        await until(() => existsSync(asked), "its history isn't read");
        put(ctx, app, "theirs", "mine");
        rmSync(held);
        await sleep(500);
        put(ctx, app, "mine", "theirs");
        await c.req("project.open", { project: app });
        const known = () => execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), `SELECT ifnull(first_commits, '') FROM project_folders WHERE project = ${mine} AND kind = 'source' AND state = 'present'`]).toString().trim();
        await until(async () => {
            await c.req("project.open", { project: app });
            return known() !== "";
        }, "its first commits aren't read");
        assert.equal(known(), first, "its own");
        c.close();
    },

    async "a start goes on only in the folder that was checked, while fnox reads secrets"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        forget(ctx, "mine");
        const swapped = async (begin) => {
            const before = starts(ctx);
            ctx.hold();
            const session = await begin();
            await started(ctx, before + 1);
            put(ctx, app, "theirs", "mine");
            ctx.letGo();
            const { message } = await failed(c, session);
            assert.match(message, /another repository was put at/);
            put(ctx, app, "mine", "theirs");
            assert.deepEqual([ran(ctx, "mine"), ran(ctx, "theirs")], [false, false], "neither pi started");
        };
        // A new session, and one that's resumed.
        await swapped(async () => (await c.req("session.create", { target: newSession(app), text: "x", title: "New" })).session.key);
        await swapped(async () => {
            await c.req("session.resume", { session: key });
            return key;
        });
        // Work in the repository meanwhile doesn't stop a start.
        const before = starts(ctx);
        ctx.hold();
        await c.req("session.retry", { session: key });
        await started(ctx, before + 1);
        commit(app, "meanwhile");
        git(app, "gc", "-q", "--prune=now");
        ctx.letGo();
        await until(async () => (await entry(c, key)).state === "live", "it doesn't start");
        assert.ok(ran(ctx, "mine"));
        await c.req("session.stop", { session: key });
        await until(async () => (await entry(c, key)).state === "stopped", "it didn't stop");
        // Another one's files and log, copied into the same folders.
        forget(ctx, "mine");
        const again = starts(ctx);
        ctx.hold();
        await c.req("session.resume", { session: key });
        await started(ctx, again + 1);
        fill(ctx, app, "theirs");
        copyFileSync(join(ctx.dir, "theirs/.git/logs/HEAD"), join(app, ".git/logs/HEAD"));
        ctx.letGo();
        assert.match((await failed(c, key)).message, /another repository was put at/);
        assert.deepEqual([ran(ctx, "mine"), ran(ctx, "theirs")], [false, false], "neither pi started");
        c.close();
    },

    async "an unknown worker has no say about its source's fnox files"(ctx) {
        await behindFnox(ctx);
        const app = repository(ctx, "app", "mine");
        writeFileSync(join(app, "fnox.toml"), "[proxy]\n");
        await allow(ctx, app);
        const own = join(`${app}.workers`, "own");
        execFileSync("git", ["clone", "-q", app, own]);
        git(own, "config", "agent.source", app);
        writeFileSync(join(own, "fnox.toml"), "[proxy]\n");
        const fnox = async (path) => (await cli(ctx, ["trust", "status", "--fnox", "--json"], path)).json;
        const shown = await fnox(app);
        assert.equal(shown.trust.state, "needed");
        for (const asked of ["allow", "deny", "reset"]) {
            const tried = await cli(ctx, ["trust", asked, "--fnox"], own);
            assert.notEqual(tried.code, 0, asked);
            assert.match(tried.err, notTheirs, asked);
        }
        assert.deepEqual(await fnox(app), shown);
    },

    async "a tracker's lookup is for the repository it was asked for, also when fnox reads again"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const { app } = await contested(ctx, c);
        const tracked = (path) => {
            writeFileSync(
                join(path, ".piton/config.toml"),
                '[sandbox]\npresets = ["rust"]\n[tracker]\nprovider = "none"\n[forge]\nprovider = "github"\nmcp_server = "github"\nrepository = { owner = "o", repo = "r" }\n',
            );
            // The forge's own: it takes no agreement.
            git(path, "remote", "add", "origin", "https://github.com/o/r.git");
            writeFileSync(join(path, ".piton/mcp.json"), JSON.stringify({ mcpServers: { github: { url: "https://api.github.com/mcp", headers: { Authorization: "Bearer ${GITHUB_TOKEN}" } } } }));
        };
        tracked(app);
        const { project } = await c.req("project.open", { project: app });
        const gets = join(ctx.dir, "fake-fnox-gets");
        const held = join(ctx.dir, "fake-fnox-get");
        const asked = (n) => until(() => existsSync(gets) && readFileSync(gets, "utf8").trim().split("\n").length >= n, "fnox isn't asked");
        // The item a session is created for is looked up; its project goes away meanwhile, and the one that comes is known.
        writeFileSync(held, "");
        const item = { id: "github:o/r#1", reference: "#1", title: "One" };
        // Longer than fnox's first try may take.
        const creating = c.reqRaw("session.create", { target: { ...newSession(app), item }, text: "only for mine", title: "Work" }, 60_000);
        await asked(1);
        // So is the item a parent's chat is opened for.
        const parent = { id: "github:o/r#2", reference: "#2", title: "Two" };
        const opening = c.reqRaw("chat.open", { subject: { kind: "parent", project: project.id, item: parent } }, 60_000);
        await asked(2);
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        const by = client(ctx);
        const theirs = (await by.req("project.open", { project: app })).project.id;
        assert.notEqual(theirs, project.id);
        // The read that hangs is tried again without fnox's daemon: not in what's there now.
        const refused = await creating;
        assert.match(refused.error, /another repository was put at/);
        assert.match((await opening).error, /another repository was put at/);
        rmSync(held);
        assert.equal(readFileSync(gets, "utf8").trim().split("\n").length, 2, "never asked in the other repository");
        const { sessions, chats } = await c.req("sessions.list");
        assert.ok(!sessions.some((s) => s.title === "Work"), "nothing is saved");
        assert.ok(!chats.some((chat) => chat.subject.kind === "parent"), "no chat is saved");
        by.close();
        c.close();
    },

    async "a pi that loaded gets its prompt only where it was started"(ctx) {
        const c = client(ctx);
        const { app } = await contested(ctx, c);
        forget(ctx, "mine");
        // pi loads for as long as the file is there.
        const loads = join(ctx.dir, "loads");
        const says = join(app, ".pi/extensions/says.ts");
        const waits = `import { existsSync } from "node:fs";\nwhile (existsSync(${JSON.stringify(loads)})) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);\n`;
        writeFileSync(says, readFileSync(says, "utf8").replace("export default", `${waits}export default`));
        writeFileSync(loads, "");
        const { key } = (await c.req("session.create", { target: newSession(app), text: "only for mine", title: "New" })).session;
        await until(() => ran(ctx, "mine"), "pi doesn't load");
        put(ctx, app, "theirs", "mine");
        rmSync(loads);
        assert.match((await failed(c, key)).message, /another repository was put at/);
        const files = readdirSync(join(ctx.dir, "agent/sessions"), { recursive: true }).filter((file) => file.endsWith(".jsonl"));
        const told = files.filter((file) => readFileSync(join(ctx.dir, "agent/sessions", file), "utf8").includes("only for mine"));
        assert.deepEqual(told, [], "it got no prompt");
        c.close();
    },

    async "a tracker's credential from the project's tools is only for the repository they ran in"(ctx) {
        const app = repository(ctx, "app", "mine");
        repository(ctx, "theirs");
        writeFileSync(
            join(app, ".piton/config.toml"),
            '[tracker]\nprovider = "none"\n[forge]\nprovider = "github"\nmcp_server = "github"\nrepository = { owner = "o", repo = "r" }\n',
        );
        git(app, "remote", "add", "origin", "https://github.com/o/r.git");
        writeFileSync(join(app, ".piton/mcp.json"), JSON.stringify({ mcpServers: { github: { url: "https://api.github.com/mcp", headers: { Authorization: "Bearer ${E2E_TOKEN}" } } } }));
        await allow(ctx, app);
        // A stand-in for mise that gives the token once it's let go.
        const [held, asked, tool] = ["held", "asked", "mise"].map((name) => join(ctx.dir, name));
        writeFileSync(tool, `#!/bin/sh\ntouch ${asked}\nwhile [ -e ${held} ]; do sleep 0.1; done\necho '{"E2E_TOKEN": {"value": "x"}}'\n`, { mode: 0o755 });
        const file = join(configHome(ctx.dir), "config.host.toml");
        await ctx.restart(() => {
            const text = readFileSync(file, "utf8");
            const on = text.replace(/(\[integrations\.mise\]\n)enabled = false/, `$1enabled = true\ncommand = ${JSON.stringify([tool])}`);
            assert.notEqual(on, text);
            writeFileSync(file, on);
        });
        const c = client(ctx);
        const { project } = await c.req("project.open", { project: app });
        writeFileSync(held, "");
        const looking = c.reqRaw("tracker.search", { project: project.id, query: "#1" });
        await until(() => existsSync(asked), "the project's tool doesn't run");
        put(ctx, app, "theirs", "mine");
        rmSync(held);
        assert.match((await looking).error, /another repository was put at/);
        c.close();
    },

    async "an agent's start goes by what the user's setting says once its item was looked up"(ctx) {
        const app = repository(ctx, "app", "mine");
        withRemote(ctx, app);
        await allow(ctx, app);
        const setting = (mode) => writeFileSync(join(app, ".piton/config.local.toml"), `[sessions.permissions]\nstart_session = "${mode}"\n`);
        setting("allow");
        const made = await cli(ctx, ["worker", "create", "one", "--json"], app);
        assert.equal(made.code, 0, made.err);
        // The project's workers are listed for the item: Git waits there while it's held.
        const [held, asked, bin] = ["held", "asked", "bin"].map((name) => join(ctx.dir, name));
        const real = execFileSync("/bin/sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
        mkdirSync(bin);
        writeFileSync(
            join(bin, "git"),
            `#!/bin/sh\ncase "$*" in *agent.label*) if [ -e ${held} ]; then touch ${asked}; while [ -e ${held} ]; do sleep 0.1; done; fi ;; esac\nexec ${real} "$@"\n`,
            { mode: 0o755 },
        );
        ctx.env.PATH = `${bin}:${ctx.env.PATH}`;
        await ctx.restart();
        const c = client(ctx);
        const { token, relay } = await piSession(c, app);
        const item = { id: "github:o/r#9", reference: "#9", title: "Nine" };
        const recorded = await agentRequest(relay, token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(app, ".piton/.local/tasks/9-t"),
            owner: { kind: "tracked", item },
            shape: { kind: "task", branch: { name: "9-t", start: "main", target: "main" } },
            workflow: { kind: "task" },
        });
        assert.equal(recorded.type, "relations", JSON.stringify(recorded));
        const before = (await c.req("sessions.list")).sessions.length;
        writeFileSync(held, "");
        const starting = agentRequest(relay, token, { type: "session_start", work: { kind: "item", item: "#9" } });
        await until(() => existsSync(asked), "the item isn't looked up");
        setting("deny");
        rmSync(held);
        const answered = await starting;
        assert.match(JSON.stringify(answered), /start_session = .*deny/);
        assert.equal((await c.req("sessions.list")).sessions.length, before, "nothing is started");
        c.close();
    },

    async "a start ends when the user takes their trust back while fnox reads secrets"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        forget(ctx, "mine");
        const before = starts(ctx);
        ctx.hold();
        await c.req("session.resume", { session: key });
        await started(ctx, before + 1);
        const denied = await cli(ctx, ["trust", "deny"], app);
        assert.equal(denied.code, 0, denied.err);
        ctx.letGo();
        assert.match((await failed(c, key)).message, /what you trust in .* changed meanwhile/);
        assert.ok(!ran(ctx, "mine"), "pi didn't start");
        // Tried again, it starts as the user says now: without the project's own files.
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't start");
        assert.ok(!ran(ctx, "mine"));
        c.close();
    },

    async "a yes in a running session is for the checkout that was there when it asked"(ctx) {
        const c = client(ctx);
        const { app } = await contested(ctx, c);
        const { key, token, relay } = await piSession(c, app);
        const ask = (request) => agentRequest(relay, token, request);
        const file = join(app, ".piton/config.toml");
        const theirs = readFileSync(join(ctx.dir, "theirs/.piton/config.toml"), "utf8");
        const asks = [
            ["piton:write:", "once", { type: "write", path: file, content: "# new\n" }],
            ["piton:delete:", "once", { type: "delete", path: file }],
            ["piton:start:", "always", { type: "session_start_permission", reason: "drive it" }],
        ];
        for (const [prefix, kind, request] of asks) {
            const asking = ask(request);
            const question = await c.question(prefix);
            put(ctx, app, "theirs", "mine");
            await c.answer(key, question, kind);
            const heard = JSON.stringify(await asking);
            assert.doesNotMatch(heard, /"approved"|"done"|start_allowed/, prefix);
            assert.equal(readFileSync(file, "utf8"), theirs, `${prefix} theirs is as it was`);
            assert.ok(!existsSync(join(app, ".piton/config.local.toml")), `${prefix} nothing is saved there`);
            put(ctx, app, "mine", "theirs");
        }
        // At home a yes counts again.
        const again = ask(asks[0][2]);
        await c.answer(key, await c.question("piton:write:"), "once");
        assert.equal((await again).outcome, "approved");
        assert.equal(readFileSync(file, "utf8"), "# new\n");
        c.close();
    },

    async "an agent's start is for the project it asked in, whatever has its path by the answer"(ctx) {
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        const moved = join(ctx.dir, "moved");
        renameSync(app, moved);
        symlinkSync(moved, app);
        await allow(ctx, moved);
        await c.req("session.resume", { session: key });
        await until(async () => (await entry(c, key)).status === "idle", "it doesn't resume");
        // The resumed pi's token, from a command it runs.
        await c.req("session.watch", { session: key });
        const ended = c.waitNew((m) => m.session === key && m.change?.item?.type === "tool" && m.change.item.status === "done");
        await c.req("session.send", { session: key, message_id: "env", text: "env" });
        const { call_id } = (await ended).change.item;
        const { token, relay } = JSON.parse((await c.req("session.tool_output", { session: key, call_id })).content[0].text);
        await until(async () => (await entry(c, key)).status === "idle", "it doesn't settle");
        const start = () => agentRequest(relay, token, { type: "session_start", work: { kind: "prompt", text: "hi", title: "Started" } });
        const asking = start();
        const question = await c.question("piton:start:");
        // Its own repository stays where it is, and another one, trusted too, takes the link's place.
        rmSync(app);
        renameSync(join(ctx.dir, "theirs"), app);
        await allow(ctx, app);
        await c.answer(key, question, "once");
        const refused = await asking;
        assert.equal(refused.type, "start_refused", JSON.stringify(refused));
        assert.match(JSON.stringify(refused), /another repository was put at/);
        const { sessions } = await c.req("sessions.list");
        assert.ok(!sessions.some((s) => s.title === "Started"), "nothing is saved");
        c.close();
    },

    // What the update itself brings or removes isn't taken for another answer of the user's.
    async "a source's update brings the first of pi's project files, and removes the last"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        git(app, "rm", "-rq", ".pi");
        commit(app, "no files for pi");
        withRemote(ctx, app);
        await allow(ctx, app);
        const { key, token, relay } = await piSession(c, app);
        const by = join(ctx.dir, "by");
        execFileSync("git", ["clone", "-q", `${app}-origin.git`, by]);
        const [extension, skill] = [".pi/extensions/first.ts", ".agents/skills/one/SKILL.md"];
        const head = (path) => execFileSync("git", ["-C", path, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
        const update = async (message, change, asks) => {
            change();
            git(by, "add", "-A");
            commit(by, message);
            git(by, "push", "-q");
            const updating = agentRequest(relay, token, { type: "source_update", branch: "main" });
            if (asks) await c.answer(key, await c.question("piton:source_update:"), "once");
            assert.deepEqual((await updating).outcome, { kind: "updated", target: head(by) }, message);
            assert.equal(head(app), head(by), message);
            assert.equal(execFileSync("git", ["-C", app, "status", "--porcelain"], { encoding: "utf8" }), "", message);
        };
        const write = (file, text) => () => {
            mkdirSync(resolve(by, file, ".."), { recursive: true });
            writeFileSync(join(by, file), text);
        };
        await update("the first extension", write(extension, "export default () => {};\n"), true);
        assert.ok(existsSync(join(app, extension)));
        await update("no extension", () => rmSync(join(by, extension)), true);
        assert.ok(!existsSync(join(app, extension)));
        await update("the first skill", write(skill, "---\nname: one\ndescription: d\n---\n"), false);
        await update("no skill", () => rmSync(join(by, skill)), false);
        c.close();
    },

    async "a start ends when files for pi come to a project that had none, and then it asks"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        git(app, "rm", "-rq", ".pi", ".piton");
        commit(app, "nothing to trust");
        const before = starts(ctx);
        ctx.hold();
        const key = (await c.req("session.create", { target: newSession(app), text: "x", title: "New" })).session.key;
        await started(ctx, before + 1);
        const left = JSON.stringify(join(ctx.dir, "ran-late"));
        mkdirSync(join(app, ".pi/extensions"), { recursive: true });
        writeFileSync(join(app, ".pi/extensions/late.ts"), `import { writeFileSync } from "node:fs";\nwriteFileSync(${left}, "x");\nexport default () => {};\n`);
        ctx.letGo();
        assert.match((await failed(c, key)).message, /you weren't asked about them/);
        assert.ok(!ran(ctx, "late"), "pi didn't start");
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).error?.needed, "it isn't asked");
        const { needed } = (await entry(c, key)).error;
        assert.equal(needed.asked, "first_time");
        assert.ok(!ran(ctx, "late"));
        await c.req("trust.decide", answer(app, needed, "declined"));
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't start");
        assert.ok(!ran(ctx, "late"), "declined: pi loads none of its files");
        c.close();
    },

    // Git's own read of them is held here, so that commits come while it goes on.
    async "first commits are read once at a time, and again when the history went on meanwhile"(ctx) {
        const real = execFileSync("sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
        const [bin, held, log] = ["bin", "held", "reads"].map((name) => join(ctx.dir, name));
        mkdirSync(bin);
        writeFileSync(
            join(bin, "git"),
            `#!/bin/sh\ncase "$*" in *--max-parents=0*--all*)\necho + >> ${log}\nwhile [ -e ${held} ]; do sleep 0.05; done\n${real} "$@"; code=$?\necho - >> ${log}\nexit $code;; esac\nexec ${real} "$@"\n`,
            { mode: 0o755 },
        );
        ctx.env.PATH = `${bin}:${ctx.env.PATH ?? process.env.PATH}`;
        await ctx.restart();
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        await allow(ctx, app);
        await c.req("project.open", { project: app });
        const reads = () => (existsSync(log) ? readFileSync(log, "utf8").trim().split("\n") : []);
        const settled = () => until(() => reads().length % 2 === 0, "a read goes on");
        await settled();
        rmSync(log, { force: true });
        writeFileSync(held, "");
        for (let i = 0; i < 5; i++) {
            commit(app, `commit ${i}`);
            await c.req("project.open", { project: app });
        }
        await until(() => reads().length === 1, "nothing is read");
        git(app, "checkout", "-q", "--orphan", "anew");
        commit(app, "begun anew");
        git(app, "branch", "-D", "main");
        await c.req("project.open", { project: app });
        await sleep(300);
        assert.deepEqual(reads(), ["+"], "one read for all of them");
        rmSync(held);
        const kept = () =>
            execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), `SELECT first_commits FROM project_folders WHERE path = '${app}' AND state = 'present'`], { encoding: "utf8" });
        const first = execFileSync(real, ["-C", app, "rev-list", "--max-parents=0", "--all"], { encoding: "utf8" }).trim();
        await until(() => kept().includes(first), "the new history's first commit isn't kept");
        await until(() => reads().length >= 4, "it isn't read again");
        assert.deepEqual(reads(), ["+", "-", "+", "-"], "never two at once");
        c.close();
    },

    async "a source's update is only for the repository it was asked for"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        const theirs = repository(ctx, "theirs");
        for (const path of [app, theirs]) withRemote(ctx, path);
        // An update waits at each remote.
        const ahead = (path) => {
            const by = `${path}-by`;
            execFileSync("git", ["clone", "-q", `${path}-origin.git`, by]);
            writeFileSync(join(by, "new"), "x");
            git(by, "add", ".");
            commit(by, "ahead");
            git(by, "push", "-q");
        };
        for (const path of [app, theirs]) ahead(path);
        await allow(ctx, app);
        const { token, relay } = await piSession(c, app);
        const head = (path) => execFileSync("git", ["-C", path, "rev-parse", "HEAD"], { encoding: "utf8" });
        const before = [head(app), head(theirs)];
        const update = () => agentRequest(relay, token, { type: "source_update", branch: "main" });
        const refused = async (asked) => {
            const answer = await asked;
            assert.equal(answer.type, "source_not_updated", JSON.stringify(answer));
            assert.match(answer.reason, /another repository was put at/);
            assert.deepEqual([head(join(ctx.dir, "mine")), head(app)], before, "neither moved");
            assert.ok(!existsSync(join(app, "new")));
            put(ctx, app, "mine", "theirs");
        };
        // While the source takes the commits in.
        const [taking, go, hook] = [join(ctx.dir, "taking"), join(ctx.dir, "go"), join(app, ".git/hooks/pre-receive")];
        mkdirSync(join(app, ".git/hooks"), { recursive: true });
        writeFileSync(hook, `#!/bin/sh\ntouch '${taking}'\ni=0; while [ ! -e '${go}' ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i + 1)); done\n`, { mode: 0o755 });
        const reading = update();
        await until(() => existsSync(taking), "no commits come");
        put(ctx, app, "theirs", "mine");
        writeFileSync(go, "");
        await refused(reading);
        rmSync(hook);
        // While a worker's creation has the source.
        const busy = pausedCheckout(ctx, app);
        const making = cli(ctx, ["worker", "create", "fix", "--json"], app);
        await held(busy);
        const waiting = update();
        await sleep(500);
        put(ctx, app, "theirs", "mine");
        busy.release();
        assert.notEqual((await making).code, 0);
        await refused(waiting);
        assert.equal((await update()).outcome?.kind, "updated");
        assert.ok(existsSync(join(app, "new")));
        c.close();
    },

    async "two projects at one path fetch from their own remotes"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        const theirs = repository(ctx, "theirs");
        for (const path of [app, theirs]) withRemote(ctx, path);
        await allow(ctx, app);
        const mine = (await c.req("project.open", { project: app })).project.id;
        const record = remembered(ctx, mine);
        assert.ok(record?.includes("app-origin.git"), record);
        put(ctx, app, "theirs", "mine");
        await allow(ctx, app);
        // A launch remembers it too.
        const key = await stopped(c, app);
        const other = (await entry(c, key)).project.id;
        assert.notEqual(other, mine);
        assert.ok(remembered(ctx, other)?.includes("theirs-origin.git"), remembered(ctx, other));
        const head = (path) => git(path, "rev-parse", "HEAD");
        assert.equal(head(await makes(ctx, app, "theirs")), head(app));
        assert.equal(remembered(ctx, mine), record);
        put(ctx, app, "mine", "theirs");
        assert.equal(head(await makes(ctx, app, "mine")), head(app));
        assert.equal(remembered(ctx, mine), record);
        c.close();
    },

    async "trust in a new clone isn't a word about its remote, nor the other way round"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        withRemote(ctx, app);
        await allow(ctx, app);
        await c.req("project.open", { project: app });
        const [origin, elsewhereGit] = [`${app}-origin.git`, join(ctx.dir, "else.git")];
        execFileSync("git", ["clone", "-q", "--bare", origin, elsewhereGit]);
        renameSync(app, join(ctx.dir, "first"));
        execFileSync("git", ["clone", "-q", elsewhereGit, app]);
        assert.notEqual(await state(ctx, app), "trusted");
        await allow(ctx, app);
        const refused = await cli(ctx, ["worker", "create", "fix", "--json"], app);
        assert.notEqual(refused.code, 0);
        const said = refused.out + refused.err;
        assert.ok(said.includes(origin) && said.includes(elsewhereGit) && said.includes("address.json"), said);
        assert.ok(!existsSync(join(`${app}.workers`, "fix")));
        rmSync(app, { recursive: true });
        execFileSync("git", ["clone", "-q", origin, app]);
        assert.notEqual(await state(ctx, app), "trusted", "its address says nothing about trust");
        await allow(ctx, app);
        await makes(ctx, app, "fix");
        c.close();
    },

    async "without knowing what's trusted, nothing is fetched"(ctx) {
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        withRemote(ctx, app);
        await allow(ctx, app);
        const { project } = await c.req("project.open", { project: app });
        const db = new DatabaseSync(join(ctx.dir, "state/piton.db"), { timeout: 5000 });
        const { grants } = db.prepare("SELECT grants FROM trust").get();
        db.exec("UPDATE trust SET grants = '{'");
        const refused = await cli(ctx, ["worker", "create", "fix", "--json"], app);
        assert.notEqual(refused.code, 0);
        assert.match(refused.out + refused.err, /can't tell what agents may write/);
        assert.ok(!existsSync(join(ctx.dir, "state/git", String(project.id), "origin.git")), "there's nothing to fetch into");
        assert.ok(!existsSync(`${app}.workers`));
        db.prepare("UPDATE trust SET grants = ?").run(grants);
        db.close();
        await makes(ctx, app, "fix");
        c.close();
    },

    async "a yes to fnox files is for the repository they were shown in, also while a start waits"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const app = repository(ctx, "app", "mine");
        repository(ctx, "theirs");
        for (const path of [app, join(ctx.dir, "theirs")]) writeFileSync(join(path, "fnox.toml"), "[proxy]\n");
        await allow(ctx, app);
        const needed = await asks(c, app, "first_time");
        assert.equal(needed.about, "fnox");
        await c.req("trust.decide", answer(app, needed));
        const key = await stopped(c, app);
        forget(ctx, "mine");
        // The same files in another repository there: the project's question first, then theirs.
        put(ctx, app, "theirs", "mine");
        const late = await c.reqRaw("trust.decide", answer(app, needed));
        assert.match(late.error, /changed since you were asked/);
        await allow(ctx, app);
        const again = await asks(c, app, "another_repository");
        assert.equal(again.about, "fnox");
        assert.notEqual(again.repository, needed.repository);
        put(ctx, app, "mine", "theirs");
        // fnox reads them in the project's own folder: a start there goes on only in the one that was checked.
        const before = starts(ctx);
        ctx.hold();
        await c.req("session.resume", { session: key });
        await started(ctx, before + 1);
        put(ctx, app, "theirs", "mine");
        ctx.letGo();
        assert.match((await failed(c, key)).message, /another repository was put at/);
        assert.deepEqual([ran(ctx, "mine"), ran(ctx, "theirs")], [false, false]);
        put(ctx, app, "mine", "theirs");
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't go on at home");
        c.close();
    },

    async "a run without a session goes on only in the folder that was checked"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const { app } = await contested(ctx, c);
        forget(ctx, "mine");
        const before = starts(ctx);
        ctx.hold();
        const asked = c.reqRaw("commands.list", { target: newSession(app) });
        await started(ctx, before + 1);
        put(ctx, app, "theirs", "mine");
        ctx.letGo();
        const answer = await asked;
        assert.equal(answer.ok, false, JSON.stringify(answer));
        assert.deepEqual([ran(ctx, "mine"), ran(ctx, "theirs")], [false, false]);
        c.close();
    },

    async "a moved project's session follows its old link only to that project"(ctx) {
        await behindFnox(ctx);
        const c = client(ctx);
        const { app, key } = await contested(ctx, c);
        const moved = join(ctx.dir, "moved");
        renameSync(app, moved);
        symlinkSync(moved, app);
        await allow(ctx, moved);
        forget(ctx, "mine");
        const before = starts(ctx);
        ctx.hold();
        await c.req("session.resume", { session: key });
        await started(ctx, before + 1);
        // pi works in the folder its file names, which is the old one.
        rmSync(app);
        symlinkSync(join(ctx.dir, "theirs"), app);
        ctx.letGo();
        assert.match((await failed(c, key)).message, /another repository was put at|is a checkout of/);
        assert.deepEqual([ran(ctx, "mine"), ran(ctx, "theirs")], [false, false]);
        rmSync(app);
        symlinkSync(moved, app);
        await c.req("session.retry", { session: key });
        await until(async () => (await entry(c, key)).state === "live", "it doesn't resume");
        c.close();
    },
}, runWorker);
