// End-to-end tests of `piton worker` and worker-aware sandbox resolution, through the daemon.
// Usage (in cli/): cargo build && node tests/e2e/worker.mjs, or `mise run cli:test:sockets`.
//
// The sandboxed launch is checked here through `piton sandbox show|why`, the daemon's own resolver. Launching it, and
// what runs in the source's sandbox, need the host: worker-host.mjs.
import { execFileSync, spawn } from "node:child_process";
import {
    chmodSync,
    writeFileSync,
    readFileSync,
    readdirSync,
    renameSync,
    rmSync,
    existsSync,
    lstatSync,
    mkdirSync,
    symlinkSync,
    unlinkSync,
} from "node:fs";
import { basename, dirname, join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { projectID } from "./config.mjs";
import { newDrafts, newSession, piton, pitonArgs, startOf } from "./config.mjs";
import { said } from "./questions.mjs";
import { agentRequest, cli, git, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

/// A folder as a saved deletion names it.
const onDisk = (path) => {
    const { ino, birthtimeNs } = lstatSync(path, { bigint: true });
    return `${ino}-${birthtimeNs}`;
};
const sql = (ctx, text) => execFileSync("sqlite3", [join(ctx.dir, "state/piton.db"), text]).toString().trim();
/// A session as a confirmation lists it, with the conversation it's on.
const onFile = (ctx, key) => ({ key, conversation: fileOfSession(ctx, key) });
/// Saves a deletion of the worker at `path` as a daemon that stopped left it: of the folder `clone`, moved to `aside`. Its row
/// has the state that goes with it.
const saveDeletion = (ctx, path, clone, { aside, state = "deleting", ...more }) => {
    const folder = sql(ctx, `SELECT id FROM project_folders WHERE path = '${path}' AND kind = 'clone' ORDER BY id DESC LIMIT 1`);
    const deletion = {
        clone,
        asked: Number(folder),
        position: 0,
        agreed: { loses: "whatever" },
        sessions: "archive",
        listed: [],
        state: { state },
        ...more,
    };
    const marked = state === "deleting" ? "state = 'deleting'" : "state = 'deleted', deleted_at = 1";
    sql(ctx, `UPDATE project_folders SET ${marked} WHERE id = ${folder}; INSERT INTO clone_deletions VALUES (${folder}, '${aside}', '${JSON.stringify(deletion)}')`);
};
const trust = async (ctx) => {
    const status = await cli(ctx, ["trust", "status", "--json"]);
    const { trust, repository } = status.json;
    const allowed = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trust.grants), "--repository", String(repository)]);
    assert.equal(allowed.code, 0, allowed.err);
};
const eventually = async (check, what) => {
    for (let i = 0; i < 200; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};
/// Waits that find the moment two things happen at, however fast the machine is: longer after the one that's waited with came
/// too `early`, shorter after it came too late.
const homing = (wait) => ({
    next: () => sleep(wait),
    came: (early) => (wait = early ? wait * 1.5 + 10 : wait * 0.7),
});
const makeWorker = async (ctx, name, ...more) => {
    const made = await cli(ctx, ["worker", "create", name, ...more, "--json"]);
    assert.equal(made.code, 0, made.err + made.out);
    return made.json.worker.path;
};
const listedSession = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
const archivedSessions = async (c, ctx) =>
    (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.filter((s) => s.kind === "archived").map((s) => s.key);
const fileOfSession = (ctx, key) => sql(ctx, `SELECT c.path FROM sessions s JOIN conversations c ON c.id = s.conversation WHERE s.id = ${key}`);

await runCases({
    async "create, resolve its sandbox from the source's settings, delete"(ctx) {
        // The source's committed grant applies only once the user trusts the source; its workers share the decision.
        const needsTrust = await cli(ctx, ["start", ctx.source, "--prompt", "hi"]);
        assert.equal(needsTrust.code, 1);
        assert.match(needsTrust.err, /needs your trust before a launch/);
        const untrusted = JSON.parse((await cli(ctx, ["sandbox", "show"])).out);
        assert.ok(untrusted.untrusted.some((g) => g.includes("/source-grant")), "left out until trusted");
        // A decision for grants other than the repository's now is refused, naming the change (exit 4).
        const stale = await cli(ctx, ["trust", "allow", "--grants", "[]", "--repository", String((await cli(ctx, ["trust", "status", "--json"])).json.repository)]);
        assert.equal(stale.code, 4, stale.err);
        assert.match(stale.err, /changed since they were shown/);
        const status = await cli(ctx, ["trust", "status", "--json"]);
        assert.equal(status.json.trust.state, "needed");
        const allowed = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants), "--repository", String(status.json.repository)]);
        assert.equal(allowed.code, 0, allowed.err);
        assert.match(allowed.out, /trusted/);
        const created = await cli(ctx, ["worker", "create", "Fix X", "--item-id", "KID-5", "--json"]);
        assert.equal(created.code, 0, created.err);
        assert.equal(created.json.type, "worker");
        const worker = created.json.worker.path;
        assert.equal(worker, join(ctx.dir, "repo.workers", "fix-x"));
        assert.equal(created.json.worker.item_id, "KID-5");
        assert.ok(lstatSync(join(worker, ".piton/.local")).isSymbolicLink());
        assert.ok(!existsSync(join(worker, "apps/.build/index-build")), "skip list honored");
        // An agent edits its worker's grants to widen its sandbox: ignored.
        writeFileSync(join(worker, ".piton/config.toml"), '[sandbox.filesystem]\n"/" = "write"\n');

        // The worker's sandbox, as the daemon resolves it: the global and source grants and the source's artifacts,
        // never the worker's edit; the worker's checkout is the protected `.pi/` root.
        const shown = await cli(ctx, ["sandbox", "show", "--workspace", worker]);
        assert.equal(shown.code, 0, shown.err);
        const rules = JSON.parse(shown.out).policy.rules;
        const writes = rules.filter((r) => r.effect === "allow" && r.access.includes("write")).map((r) => r.target.path);
        for (const path of ["/global-grant", "/source-grant", join(ctx.source, ".piton/.local"), worker]) {
            assert.ok(writes.includes(path), `${path} is writable`);
        }
        assert.ok(rules.some((r) => r.source.kind === "preset" && r.source.preset === "rust"), "the global preset");
        assert.ok(!writes.includes("/"), "the worker's own grants are ignored");
        const protectedRule = rules.find((r) => r.target.kind === "protected");
        assert.deepEqual(protectedRule.target, { kind: "protected", source: ctx.source, checkout: worker });
        const why = await cli(ctx, ["sandbox", "why", "--workspace", worker, "--write", join(worker, ".pi/settings.json")]);
        assert.equal(why.code, 4, why.out);
        assert.match(why.out, /protected file/);

        const listed = await cli(ctx, ["worker", "ls", "--json"]);
        assert.equal(listed.json.workers.length, 1);
        assert.deepEqual(listed.json.workers[0].sessions, []);

        // Leftovers (the worker's own config.toml edit) refuse a delete; --force deletes it.
        const refused = await cli(ctx, ["worker", "delete", worker, "--json"]);
        assert.equal(refused.code, 4);
        assert.equal(refused.json.refusal.kind, "leftovers");
        const deleted = await cli(ctx, ["worker", "delete", worker, "--force", "--json"]);
        assert.equal(deleted.code, 0, deleted.err);
        assert.equal(deleted.json.stopped, 0);
        assert.ok(!existsSync(worker));
        // Deleted already (from another client, say): done, not a refusal. Any other missing path still refuses.
        const again = await cli(ctx, ["worker", "delete", worker, "--json"]);
        assert.deepEqual([again.code, again.json], [0, { type: "worker_deleted", stopped: 0 }], again.err);
        const wrong = await cli(ctx, ["worker", "delete", join(ctx.dir, "nowhere"), "--json"]);
        assert.equal(wrong.json.refusal.kind, "not_a_worker");
        assert.ok(existsSync(join(ctx.source, ".piton/.local")), "source's artifacts survive");
        const after = await cli(ctx, ["ls", "--json"]);
        assert.equal(after.json.length, 0);
    },

    async "workers get no pi.nvim descriptor (a spawned one would bypass piton)"(ctx) {
        const created = await cli(ctx, ["worker", "create", "plain", "--json"]);
        assert.equal(created.code, 0, created.err);
        const worker = created.json.worker.path;
        assert.ok(!existsSync(join(worker, ".agents/pi.nvim.json")));
        assert.equal(git(worker, "status", "--porcelain"), "", "a fresh worker is clean");
        const old = await cli(ctx, ["worker", "create", "old", "--descriptor", ".agents/pi.nvim.json", "--json"]);
        assert.notEqual(old.code, 0, "--descriptor is gone");
    },

    async "refusals: existing name, not a worker; a busy source still gives a clean worker"(ctx) {
        await cli(ctx, ["worker", "create", "one", "--json"]);
        const exists = await cli(ctx, ["worker", "create", "one", "--json"]);
        assert.equal(exists.code, 4);
        assert.equal(exists.json.refusal.kind, "exists");
        const notWorker = await cli(ctx, ["worker", "delete", ctx.source, "--json"]);
        assert.equal(notWorker.json.refusal.kind, "not_a_worker");

        // Uncommitted work on another branch: cloned as it is, the clone reset to the default branch.
        git(ctx.source, "checkout", "-q", "-b", "feature");
        writeFileSync(join(ctx.source, "dirty"), "x");
        const status = git(ctx.source, "status", "--porcelain");
        const busy = await cli(ctx, ["worker", "create", "two", "--json"]);
        assert.equal(busy.code, 0, busy.err);
        const worker = busy.json.worker.path;
        assert.equal(git(worker, "branch", "--show-current"), "main");
        assert.equal(git(worker, "status", "--porcelain"), "");
        assert.equal(git(ctx.source, "branch", "--show-current"), "feature", "the source keeps its branch");
        assert.equal(git(ctx.source, "status", "--porcelain"), status, "and its changes");
    },

    // A new worker's reset and the source's update after shipping run in sandboxes that can't write protected files: an
    // update that changes them waits for the user's approval of that exact commit, before anything changes.
    async "an update that changes protected files asks first, and deleting never updates the source"(ctx) {
        const upstream = join(ctx.dir, "upstream");
        execFileSync("git", ["clone", "-q", join(ctx.dir, "origin.git"), upstream]);
        git(upstream, "config", "user.email", "t@t");
        git(upstream, "config", "user.name", "t");
        const push = (file, content) => {
            git(upstream, "pull", "-q", "origin", "main");
            mkdirSync(dirname(join(upstream, file)), { recursive: true });
            writeFileSync(join(upstream, file), content);
            git(upstream, "add", ".");
            git(upstream, "commit", "-q", "-m", file);
            git(upstream, "push", "-q", "origin", "HEAD:main");
            return git(upstream, "rev-parse", "HEAD");
        };
        const head = () => git(ctx.source, "rev-parse", "HEAD");

        // An ordinary update: the new worker gets it without asking; the source stays where it was.
        const before = head();
        const ordinary = push("README", "hello");
        const one = await cli(ctx, ["worker", "create", "one", "--json"]);
        assert.equal(one.code, 0, one.err);
        assert.equal(git(one.json.worker.path, "rev-parse", "HEAD"), ordinary);
        assert.equal(head(), before, "creating never updates the source");

        // The new worker's protected files would differ from the source's: asked first, nothing left behind.
        const target = push(".pi/settings.json", "{}\n");
        const refused = await cli(ctx, ["worker", "create", "two", "--json"]);
        assert.equal(refused.code, 4, refused.err);
        assert.equal(refused.json.refusal.kind, "protected_files_update");
        assert.equal(refused.json.refusal.target, target);
        assert.equal(refused.json.refusal.into.kind, "new_worker");
        assert.deepEqual(refused.json.refusal.files, [".pi/settings.json"]);
        assert.ok(!existsSync(join(ctx.dir, "repo.workers", "two")));
        const human = await cli(ctx, ["worker", "create", "two"]);
        assert.match(human.err, new RegExp(`--approve-protected-files ${target}`));
        assert.match(human.err, /runs in the sandbox/);
        assert.doesNotMatch(human.err, /outside the sandbox/);

        // Approved: the daemon writes the approved file itself. That the checkout's hooks can't write a protected file
        // needs the worker's sandbox: worker-host.mjs.
        const approved = await cli(ctx, ["worker", "create", "two", "--approve-protected-files", target, "--json"]);
        assert.equal(approved.code, 0, approved.err);
        assert.equal(readFileSync(join(approved.json.worker.path, ".pi/settings.json"), "utf8"), "{}\n");
        assert.equal(head(), before, "the source still hasn't moved");

        // Deleting asks nothing about the source and leaves it where it is.
        for (const worker of [one.json.worker.path, approved.json.worker.path]) {
            const deleted = await cli(ctx, ["worker", "delete", worker, "--json"]);
            assert.equal(deleted.code, 0, deleted.err);
            assert.ok(!existsSync(worker));
        }
        assert.equal(head(), before);

        // Shipping updates it, from a session: a branch no record names is left alone, and protected files are asked
        // about in that session. (Git runs in the source's sandbox: worker-host.mjs has the update itself.)
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const update = (branch) => agentRequest(relay, token, { type: "source_update", branch });
        assert.deepEqual(await update("release/1.x"), { type: "source_update", outcome: { kind: "not_tracked" } });
        assert.equal(head(), before);
        c.close();
    },

    // A session's agent asks the daemon over its channel; the daemon decides from `[sessions.permissions]` and asks the
    // user, and only a client answers.
    async "a session lists and deletes workers after the user approves"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source);
        const ask = (request, onSent) => agentRequest(relay, token, request, onSent);
        const at = (name) => join(ctx.dir, "repo.workers", name);
        const remove = (name, onSent) => ask({ type: "worker_delete", path: at(name) }, onSent);

        // Listing never asks. An agent can't create one: a new worker comes with a session.
        assert.deepEqual(await ask({ type: "worker_list" }), { type: "workers", workers: [] });
        assert.notEqual((await ask({ type: "worker_create", name: "one" })).type, "worker_created");
        for (const name of ["one", "two", "three", "four", "five"]) {
            const made = await cli(ctx, ["worker", "create", name, "--source", ctx.source, "--item-id", "github:7", "--json"]);
            assert.equal(made.code, 0, made.err);
        }
        // The item is the worker's `workers` row, not its Git config: `piton worker info` reads it without the daemon.
        assert.throws(() => git(at("one"), "config", "--local", "agent.itemId"));
        const info = await cli(ctx, ["worker", "info", at("one"), "--json"]);
        assert.equal(info.json.worker.item_id, "github:7", info.err);

        // Asked: denied, then allowed once. A second request while the first question is open waits for it, and is
        // asked once it's answered.
        const denied = remove("one");
        const first = await c.question();
        assert.equal(first.title, "Delete this worker?");
        assert.match(said(first), /repo\.workers\/one/);
        const waiting = remove("two");
        await c.wait((m) => m.change?.op === "state" && m.change.state.question?.id === first.id && m.change.state.question.waiting === 1);
        // The user's reason reaches the agent.
        await c.answer(key, first, "deny", { reason: "I still use it" });
        const refused = await denied;
        assert.equal(refused.type, "not_done");
        assert.match(refused.reason, /denied it.*I still use it/);
        const second = await c.question();
        assert.notEqual(second.id, first.id);
        await c.answer(key, second, "once");
        assert.equal((await waiting).type, "worker_deleted");
        assert.ok(existsSync(at("one")) && !existsSync(at("two")));

        // A call that stops waiting after the user approved still gets its worker deleted.
        const abandoned = remove("four", (sock) => (c.abandon = sock));
        await c.answer(key, await c.question(), "session");
        c.abandon.destroy();
        await abandoned;
        for (let i = 0; i < 100 && existsSync(at("four")); i++) await sleep(100);
        assert.ok(!existsSync(at("four")), "deleted after the call left");
        // For this session: no more questions for deleting.
        assert.equal((await remove("five")).type, "worker_deleted");

        // Gone already: done, without asking.
        assert.deepEqual(await remove("five"), { type: "worker_deleted", stopped: 0 });
        // Outside the project: refused without asking.
        const outside = await ask({ type: "worker_delete", path: ctx.source });
        assert.equal(outside.type, "worker_refused");
        assert.equal(outside.refusal.kind, "not_a_worker");

        // Leftovers ask every time, "Delete anyway" or not, even when deletes are allowed.
        writeFileSync(join(at("three"), "wip"), "x");
        const deleting = remove("three");
        const leftovers = await c.question();
        assert.match(said(leftovers), /isn't pushed/);
        assert.equal(leftovers.answers[0].loses_work, true);
        await c.answer(key, leftovers, "once");
        assert.equal((await deleting).type, "worker_deleted");
        assert.ok(!existsSync(at("three")));

        // A setting decides first: deny refuses, allow runs without asking.
        writeFileSync(join(ctx.source, ".git/info/exclude"), "/.piton/*.local.*\n");
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.permissions]\ndelete_worker = "deny"\n');
        const off = await ask({ type: "worker_delete", path: at("one") });
        assert.equal(off.type, "not_done");
        assert.match(off.reason, /delete_worker/);
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.permissions]\ndelete_worker = "allow"\n');
        assert.equal((await ask({ type: "worker_delete", path: at("one") })).type, "worker_deleted");
        c.close();
    },

    // Any session starts work the user asked for, as the project's chat does; what it starts has no parent.
    async "a session in a worker starts a session, allowed for this session"(ctx) {
        const created = await cli(ctx, ["worker", "create", "task", "--json"]);
        const worker = created.json.worker.path;
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source, { worker: basename(worker) });
        const start = () => agentRequest(relay, token, { type: "session_start", work: { kind: "prompt", text: "env", title: "Started" } });

        const asking = start();
        const question = await c.question("piton:start:");
        assert.match(said(question), /Prompt: env/);
        assert.equal(question.answers.find((a) => a.answer === "session").label, "Allow for this session");
        await c.answer(key, question, "session");
        const started = await asking;
        assert.equal(started.type, "session_started", JSON.stringify(started));
        assert.deepEqual(started.started.session.started_by, { kind: "session", session: key });
        // The answer holds for this session: the next start doesn't ask.
        const again = await start();
        assert.equal(again.type, "session_started", JSON.stringify(again));
        c.close();
    },

    async "a session deletes the worker it runs in"(ctx) {
        const created = await cli(ctx, ["worker", "create", "self", "--json"]);
        const worker = created.json.worker.path;
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const draft = await cli(ctx, ["start", worker, "--draft", "--prompt", "here"]);
        assert.equal(draft.code, 0, draft.err);
        const saved = (await c.req("drafts.list")).drafts[0];
        assert.deepEqual(saved.target.checkout, { kind: "worker", name: basename(worker) });
        await c.req("draft.save", { draft: saved.key, target: saved.target, text: "", at: Date.now() + 1000 });
        const { key, token, relay } = await piSession(c, ctx.source, { worker: basename(worker) });
        const deleting = agentRequest(relay, token, { type: "worker_delete", path: worker });
        const question = await c.question();
        assert.match(said(question), /This session runs in it/);
        await c.answer(key, question, "once");
        // pi stops, so the agent may hear nothing; the worker goes anyway.
        await deleting.catch(() => null);
        for (let i = 0; i < 100 && existsSync(worker); i++) await sleep(100);
        assert.ok(!existsSync(worker), "deleted though the requester ended");
        c.close();
    },

    // The apps' deletion (#526): accepted at once, shown in the list, safe to repeat, and no network anywhere in it.
    async "the apps delete a worker in the background; a failure keeps it whole, a restart goes on"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const socket = join(ctx.dir, "state/piton.sock");
        const container = join(ctx.dir, "repo.workers");
        let c = viewClient(socket);
        const worker = async (name) => {
            const made = await cli(ctx, ["worker", "create", name, "--json"]);
            assert.equal(made.code, 0, made.err);
            const path = made.json.worker.path;
            return { path, key: (await piSession(c, ctx.source, { worker: basename(path) })).key };
        };
        const entry = async (key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        const until = async (check, what) => {
            for (let i = 0; i < 200; i++) {
                if (await check()) return;
                await sleep(50);
            }
            assert.fail(what);
        };
        const remove = async (path) => {
            const check = await c.req("worker.delete_check", { path });
            assert.equal(check.state, "ready", JSON.stringify(check));
            return c.req("worker.delete", { path, seen: check.seen });
        };
        const [one, two, three] = [await worker("one"), await worker("two"), await worker("three")];
        // A remote that can't be reached doesn't matter.
        git(ctx.source, "remote", "set-url", "origin", "/nonexistent/origin.git");

        const check = await c.req("worker.delete_check", { path: one.path });
        const request = { path: one.path, seen: check.seen };
        assert.deepEqual(await c.req("worker.delete", request), { state: "deleting" });
        // Asked again, it joins the same deletion or finds the worker gone; nothing starts there meanwhile.
        assert.ok(["deleting", "gone"].includes((await c.req("worker.delete", request)).state));
        assert.equal((await c.reqRaw("session.resume", { session: one.key })).ok, false);
        await until(async () => (await entry(one.key)) === undefined, "the session is still listed");
        assert.ok(!existsSync(one.path));
        assert.deepEqual(await c.req("worker.delete", request), { state: "gone" });
        assert.deepEqual(await c.req("worker.delete_check", { path: one.path }), { state: "gone" });
        await until(() => !existsSync(join(container, ".deleted")), "its files are still there");

        // Its folder can't be moved: the worker is whole, its session says why and is unread.
        chmodSync(container, 0o555);
        assert.deepEqual(await remove(two.path), { state: "deleting" });
        await until(async () => (await entry(two.key)).state === "delete_failed", "no failure");
        const failed = await entry(two.key);
        assert.match(failed.message, /Permission denied/);
        assert.equal(failed.unread, true);
        assert.ok(existsSync(join(two.path, ".gitignore")) && lstatSync(join(two.path, ".piton/.local")).isSymbolicLink());
        // Kept over a restart, until the user keeps the worker: its session is there, stopped.
        c.close();
        await ctx.restart();
        c = viewClient(socket);
        assert.equal((await entry(two.key)).state, "delete_failed");
        await c.req("worker.keep", { path: two.path });
        assert.equal((await entry(two.key)).state, "stopped");
        // Deleted again once it can be.
        chmodSync(container, 0o755);
        assert.deepEqual(await remove(two.path), { state: "deleting" });
        await until(async () => (await entry(two.key)) === undefined, "the retry didn't delete it");

        // The daemon stopped after accepting one: the next start finishes it, and doesn't resume its session.
        c.close();
        const logged = readFileSync(ctx.log, "utf8").length;
        await ctx.restart(() => saveDeletion(ctx, three.path, onDisk(three.path), { aside: join(container, ".deleted/three-1") }));
        c = viewClient(socket);
        await until(async () => (await entry(three.key)) === undefined, "the deletion didn't go on");
        await until(() => !existsSync(container), "the folder of the last worker is still there");
        assert.ok(!readFileSync(ctx.log, "utf8").slice(logged).includes(`session ${three.key}: resuming`));
        c.close();
    },

    // A deletion is over once the clone's files are gone (#962): until then its sessions are listed as deleting, and what
    // can't be removed is said, kept over a restart, and tried again.
    async "a deleted worker's sessions are listed until its files are gone"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const socket = join(ctx.dir, "state/piton.sock");
        const container = join(ctx.dir, "repo.workers");
        const deleted = join(container, ".deleted");
        let c = viewClient(socket);
        const create = async (name) => {
            const made = await cli(ctx, ["worker", "create", name, "--json"]);
            assert.equal(made.code, 0, made.err);
            return made.json.worker.path;
        };
        const worker = async (name) => {
            const path = await create(name);
            return { path, key: (await piSession(c, ctx.source, { worker: name })).key };
        };
        // A folder whose files can't be removed.
        const stick = (root) => {
            const stuck = join(root, "apps/.build/stuck");
            mkdirSync(stuck, { recursive: true });
            writeFileSync(join(stuck, "file"), "x");
            chmodSync(stuck, 0o555);
        };
        const unstick = (name) => {
            const aside = readdirSync(deleted).find((d) => d.startsWith(`${name}-`));
            chmodSync(join(deleted, aside, "apps/.build/stuck"), 0o755);
        };
        const entry = async (key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        const until = async (check, what) => {
            for (let i = 0; i < 200; i++) {
                if (await check()) return;
                await sleep(50);
            }
            assert.fail(what);
        };
        const remove = async (path) => {
            const check = await c.req("worker.delete_check", { path });
            assert.equal(check.state, "ready", JSON.stringify(check));
            assert.deepEqual(await c.req("worker.delete", { path, seen: check.seen }), { state: "deleting" });
        };
        const archived = async (key) =>
            (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.some((s) => s.key === key && s.kind === "archived");

        // Every list an app is sent: live, then deleting, then gone, and it goes only once the files have.
        const one = await worker("one");
        for (let d = 0; d < 20; d++) {
            const folder = join(one.path, `apps/.build/d${d}`);
            mkdirSync(folder, { recursive: true });
            for (let f = 0; f < 200; f++) writeFileSync(join(folder, `f${f}`), "x");
        }
        const app = viewClient(socket);
        const states = [];
        let filesAtTheEnd;
        const push = app.lines.push.bind(app.lines);
        app.lines.push = (line) => {
            if (line.type === "sessions") {
                const state = line.sessions.find((s) => s.key === one.key)?.state ?? "gone";
                if (state === "gone" && filesAtTheEnd === undefined) filesAtTheEnd = existsSync(deleted) && readdirSync(deleted).length > 0 && existsSync(join(deleted, readdirSync(deleted)[0]));
                if (states.at(-1) !== state) states.push(state);
            }
            return push(line);
        };
        await app.req("sessions.subscribe");
        await until(() => states.length > 0, "no list");
        await remove(one.path);
        await until(() => states.at(-1) === "gone", `not gone: ${states}`);
        assert.deepEqual(states, ["live", "deleting", "gone"]);
        assert.equal(filesAtTheEnd, false, "it left the list while its files were there");
        assert.ok(await archived(one.key));
        app.close();

        // What can't be removed: said in its session, with nothing to run there, and its name taken.
        const two = await worker("two");
        stick(two.path);
        await remove(two.path);
        await until(async () => (await entry(two.key)).state === "clear_failed", "no failure");
        const failed = await entry(two.key);
        assert.match(failed.message, /\.deleted\/two-\d+: Permission denied/);
        assert.equal(failed.unread, true, "told like a failed deletion");
        assert.deepEqual(await c.req("worker.delete_check", { path: two.path }), { state: "deleting" });
        assert.ok(!existsSync(two.path));
        assert.equal((await c.reqRaw("session.resume", { session: two.key })).ok, false);
        await c.req("worker.keep", { path: two.path });
        assert.equal((await entry(two.key)).state, "clear_failed", "there's no worker to keep");
        const again = await cli(ctx, ["worker", "create", "two", "--json"]);
        assert.equal(again.json.refusal.kind, "not_cleared", again.out);
        // The next start tries it again, and still can't: its session stays.
        c.close();
        await ctx.restart();
        c = viewClient(socket);
        await until(async () => (await entry(two.key))?.state === "clear_failed", "lost over the restart");
        unstick("two");
        assert.deepEqual(await c.req("worker.clear", { path: two.path }), {});
        await until(async () => (await entry(two.key)) === undefined, "the retry didn't remove them");
        assert.ok(await archived(two.key));

        // A worker nobody opened: the terminal says it, and deletes what's left.
        const three = await create("three");
        stick(three);
        assert.equal((await cli(ctx, ["worker", "delete", three, "--force"])).code, 0);
        const listed = async () => (await cli(ctx, ["worker", "ls", "--json"])).json.not_removed;
        await until(async () => (await listed()).length === 1, "not in the list");
        const [left] = await listed();
        assert.equal(left.path, three);
        assert.match(left.message, /Permission denied/);
        assert.match((await cli(ctx, ["worker", "ls"])).out, /three  deleted, but not all of its files: /);
        const still = await cli(ctx, ["worker", "delete", three, "--json"]);
        assert.equal(still.json.refusal?.kind, "not_cleared", still.out);
        unstick("three");
        assert.equal((await cli(ctx, ["worker", "delete", three])).code, 0);
        assert.deepEqual(await listed(), []);
        await create("three");

        // The daemon stopped while files were being removed: its session is still the deletion's, and goes with it.
        const four = await worker("four");
        stick(four.path);
        const aside = join(deleted, "four-1");
        c.close();
        await ctx.restart(() => {
            mkdirSync(deleted, { recursive: true });
            renameSync(four.path, aside);
            saveDeletion(ctx, four.path, onDisk(aside), { aside, state: "clearing" });
        });
        c = viewClient(socket);
        await until(async () => (await entry(four.key))?.state === "clear_failed", "its session was archived at the start");
        unstick("four");
        c.close();
        // Tried again by the start alone.
        await ctx.restart();
        c = viewClient(socket);
        await until(async () => (await entry(four.key)) === undefined, "the start didn't remove them");
        assert.ok(await archived(four.key));
        assert.ok(!existsSync(aside));
        c.close();
    },

    // What a confirmation lists is what goes: conversations of other workers stay, also one of the same name.
    async "a deletion takes the sessions its confirmation lists"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const socket = join(ctx.dir, "state/piton.sock");
        let c = viewClient(socket);
        const until = async (check, what) => {
            for (let i = 0; i < 200; i++) {
                if (await check()) return;
                await sleep(50);
            }
            assert.fail(what);
        };
        const db = (sql) => execFileSync("sqlite3", [join(ctx.dir, "state/piton.db"), sql]).toString().trim();
        const fileOf = (key) => db(`SELECT c.path FROM sessions s JOIN conversations c ON c.id = s.conversation WHERE s.id = ${key}`);
        const path = join(ctx.dir, "repo.workers/fix");
        // The worker `fix`, new each time, with a session.
        const worker = async () => {
            const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
            assert.equal(made.code, 0, made.err);
            const { key } = await piSession(c, ctx.source, { worker: "fix" });
            return { key, file: fileOf(key) };
        };
        const remove = async (session, delete_sessions) => {
            const check = await c.req("worker.delete_check", { path });
            assert.deepEqual(check.sessions.map((s) => s.key), [session.key], "the confirmation lists its session");
            assert.deepEqual(await c.req("worker.delete", { path, seen: check.seen, delete_sessions }), { state: "deleting" });
            await until(async () => !(await c.req("sessions.list")).sessions.some((s) => s.key === session.key), "it's still listed");
            await until(() => !existsSync(join(ctx.dir, "repo.workers")), "its files are still there");
        };
        const history = async () =>
            (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.filter((s) => s.kind === "archived").map((s) => s.key).sort();

        const first = await worker();
        const target = newSession(ctx.source, { worker: "fix" });
        const draft = (await c.req("draft.save", { draft: "kept", target, text: "not sent yet", at: 1 })).draft;
        await remove(first, false);
        // A prompt for a worker that's gone isn't sent, and stays a draft.
        const sent = await c.reqRaw("session.create", { draft: "kept", expected: draft.target });
        assert.equal(sent.ok, false, JSON.stringify(sent));
        assert.match(sent.error, /repo\.workers\/fix is not a directory/);
        assert.ok((await newDrafts(c)).some((d) => d.key === "kept"));
        const second = await worker();
        await remove(second, false);
        assert.deepEqual(await history(), [first.key, second.key]);
        const third = await worker();
        await remove(third, true);
        assert.ok(!existsSync(third.file), "the listed one is deleted");
        assert.deepEqual(await history(), [first.key, second.key]);
        assert.ok(existsSync(first.file) && existsSync(second.file));

        // A conversation another session has too stays with that one.
        const fourth = await worker();
        c.close();
        // With the time of its newest message, which pi would say once it runs.
        const of = (column) => `${column} = (SELECT ${column} FROM sessions WHERE id = ${first.key})`;
        await ctx.restart(() => db(`UPDATE sessions SET ${of("conversation")}, ${of("message_at")} WHERE id = ${fourth.key}`));
        c = viewClient(socket);
        assert.equal(fileOf(fourth.key), first.file);
        await remove(fourth, true);
        assert.deepEqual(await history(), [first.key, second.key]);
        assert.ok(existsSync(first.file));
        c.close();
    },

    // A deletion is for the folder the user was asked about, not for whatever is at its path later.
    async "a deletion is for the folder it was confirmed for"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const socket = join(ctx.dir, "state/piton.sock");
        let c = viewClient(socket);
        const path = join(ctx.dir, "repo.workers/fix");
        const create = async () => {
            const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
            assert.equal(made.code, 0, made.err);
        };
        const until = async (check, what) => {
            for (let i = 0; i < 200; i++) {
                if (await check()) return;
                await sleep(50);
            }
            assert.fail(what);
        };
        const again = async () => {
            assert.equal((await cli(ctx, ["worker", "delete", path])).code, 0);
            await until(() => !existsSync(join(ctx.dir, "repo.workers")), "its files are still there");
            await create();
        };

        // Made again while the user is asked: the app asks again, and an agent hears that it changed.
        await create();
        const check = await c.req("worker.delete_check", { path });
        await again();
        assert.equal((await c.req("worker.delete", { path, seen: check.seen })).refused?.kind, "changed");
        const agent = await piSession(c, ctx.source);
        const deleting = agentRequest(agent.relay, agent.token, { type: "worker_delete", path });
        const question = await c.question();
        await again();
        await c.answer(agent.key, question, "once");
        const answer = await deleting;
        assert.equal(answer.refusal?.kind, "changed", JSON.stringify(answer));
        assert.ok(existsSync(join(path, ".git")));

        // One that goes on after a restart, not forced: what's at the path by then stays, whatever is in it, and the
        // session says why until the user keeps the worker.
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        const entry = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        const aside = join(ctx.dir, "repo.workers/.deleted/fix-1");
        const clone = onDisk(path);
        const left = { aside, agreed: { loses: "nothing" }, sessions: "delete", listed: [onFile(ctx, key)] };
        const elsewhere = join(ctx.dir, "elsewhere");
        const mine = join(ctx.dir, "mine");
        c.close();
        await ctx.restart(() => {
            renameSync(path, elsewhere);
            mkdirSync(mine);
            git(mine, "init", "-q");
            writeFileSync(join(mine, "file"), "x");
            symlinkSync(mine, path);
            saveDeletion(ctx, path, clone, left);
        });
        c = viewClient(socket);
        await until(async () => (await entry())?.state === "delete_failed", "no failure");
        assert.match((await entry()).message, /another folder/);
        assert.ok(existsSync(join(path, "file")) && existsSync(join(elsewhere, ".git")));
        await c.req("worker.keep", { path });
        assert.equal((await entry()).state, "stopped");

        // The same for the place its files are removed from.
        c.close();
        await ctx.restart(() => {
            unlinkSync(path);
            mkdirSync(aside, { recursive: true });
            writeFileSync(join(aside, "file"), "x");
            saveDeletion(ctx, path, clone, { ...left, state: "clearing" });
        });
        c = viewClient(socket);
        await until(async () => (await entry())?.state === "clear_failed", "no failure");
        assert.match((await entry()).message, /another folder/);
        assert.ok(existsSync(join(aside, "file")));
        c.close();
    },

    // Going on after a restart, the clone is where it was or where Piton moves it. Anywhere else, nobody can say what would
    // be deleted.
    async "a deletion that goes on finds its clone or deletes nothing"(ctx) {
        await trust(ctx);
        const container = join(ctx.dir, "repo.workers");
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const going = async (name, signal, change) => {
            const path = await makeWorker(ctx, name);
            const { key } = await piSession(c, ctx.source, { worker: name });
            const aside = join(container, `.deleted/${name}-1`);
            const file = fileOfSession(ctx, key);
            c.close();
            await ctx.restart(() => {
                mkdirSync(dirname(aside), { recursive: true });
                saveDeletion(ctx, path, onDisk(path), { aside, sessions: "delete", listed: [onFile(ctx, key)] });
                change(path, aside);
            }, signal);
            c = viewClient(join(ctx.dir, "state/piton.sock"));
            return { path, key, file, aside };
        };
        // The user moved it away: it's whole, and so is its conversation.
        const away = await going("away", "SIGTERM", (path) => renameSync(path, join(ctx.dir, "elsewhere")));
        await eventually(async () => (await listedSession(c, away.key))?.state === "delete_failed", "no failure");
        assert.match((await listedSession(c, away.key)).message, /isn't at .*away any more/);
        assert.ok(existsSync(join(ctx.dir, "elsewhere/.git")) && existsSync(away.file));
        // A worker made there again starts with nothing of it.
        await makeWorker(ctx, "away");
        assert.equal(sql(ctx, "SELECT count(*) FROM clone_deletions"), "0");
        assert.notEqual((await listedSession(c, away.key))?.state, "delete_failed");

        // Killed right after the move: it's done, and what's at the worker's place by then stays.
        const moved = await going("moved", "SIGKILL", (path, aside) => {
            renameSync(path, aside);
            mkdirSync(path);
            writeFileSync(join(path, "file"), "x");
        });
        await eventually(() => !existsSync(moved.aside), "its files are still there");
        await eventually(async () => !(await listedSession(c, moved.key)), "its session is still listed");
        assert.ok(!existsSync(moved.file));
        assert.ok(existsSync(join(moved.path, "file")));

        // Killed with some files removed: the rest go.
        const partly = await going("partly", "SIGKILL", (path, aside) => {
            renameSync(path, aside);
            unlinkSync(join(aside, ".gitignore"));
            sql(ctx, "UPDATE clone_deletions SET deletion = json_set(deletion, '$.state.state', 'clearing') WHERE aside LIKE '%partly%'");
        });
        await eventually(async () => !existsSync(partly.aside) && !(await listedSession(c, partly.key)), "it isn't over");
        assert.equal(sql(ctx, "SELECT count(*) FROM clone_deletions"), "0");
        c.close();
    },

    // The work is compared once the sessions ended, right before the clone is moved.
    async "work that wasn't confirmed refuses the deletion, however late it appears"(ctx) {
        await trust(ctx);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix");
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        writeFileSync(join(path, "notes"), "one");
        mkdirSync(join(path, "drafts"));
        writeFileSync(join(path, "drafts/a"), "a");
        const check = async () => (await c.req("worker.delete_check", { path })).seen;
        const remove = (seen) => c.req("worker.delete", { path, seen });
        // While the confirmation is open: a listed file written again, a file in a listed folder, a stash, a commit on no
        // branch.
        for (const work of [
            () => writeFileSync(join(path, "notes"), "two"),
            () => writeFileSync(join(path, "drafts/b"), "b"),
            () => (writeFileSync(join(path, ".gitignore"), "x"), git(path, "stash", "-q")),
            () => git(path, "commit", "-q", "--allow-empty", "-m", "on main"),
            () => (git(path, "checkout", "-q", "--detach"), git(path, "commit", "-q", "--allow-empty", "-m", "on no branch")),
        ]) {
            const seen = await check();
            work();
            assert.equal((await remove(seen)).refused?.kind, "changed", String(work));
        }
        const shown = await c.req("worker.delete_check", { path });
        const subjects = shown.leftovers.commits.first.map((commit) => commit.subject);
        assert.ok(subjects.includes("on no branch") && subjects.some((s) => s.startsWith("stash: ")), subjects.join());

        // Accepted, then the daemon stopped, and the user went on in the worker.
        const { leftovers, edits, working } = shown.seen;
        c.close();
        await ctx.restart(() => {
            saveDeletion(ctx, path, onDisk(path), {
                aside: join(ctx.dir, "repo.workers/.deleted/fix-1"),
                agreed: { loses: "shown", leftovers, edits, working },
                sessions: "delete",
                listed: [onFile(ctx, key)],
            });
            writeFileSync(join(path, "notes"), "hours later");
        });
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => (await listedSession(c, key))?.state === "delete_failed", "no failure");
        assert.match((await listedSession(c, key)).message, /work in it that you weren't shown.*can be resumed/);
        assert.equal(readFileSync(join(path, "notes"), "utf8"), "hours later");
        await c.req("session.resume", { session: key });
        await eventually(async () => (await listedSession(c, key)).state === "live", "it can't be resumed");
        // Confirmed as it is now, it goes.
        assert.deepEqual(await remove(await check()), { state: "deleting" });
        await eventually(() => !existsSync(path), "it's still there");

        // What a session leaves as it stops, from a worker with nothing to lose until then.
        const late = await makeWorker(ctx, "late");
        const last = (await piSession(c, ctx.source, { worker: "late" })).key;
        // A server of its own process group, which cleans up when it's told to end. Its shell runs long enough for the daemon to
        // see what it started.
        const job = `perl -e 'setpgrp(0, 0); $SIG{TERM} = sub { open(my $f, ">", "left"); close $f; exit }; sleep 60'`;
        await c.req("session.send", { session: last, message_id: "job", text: `bash (${job} >/dev/null 2>&1 &); sleep 2.5; touch .git/seen` });
        await eventually(() => existsSync(join(late, ".git/seen")), "no job");
        await eventually(async () => (await listedSession(c, last)).status === "idle", "it didn't settle");
        const refusal = (await cli(ctx, ["worker", "delete", late, "--json"])).json.refusal;
        assert.ok(existsSync(join(late, "left")), `nothing was left: ${JSON.stringify(refusal)}`);
        assert.match(refusal.message, /work in it that you weren't shown/);
        assert.equal((await listedSession(c, last)).state, "delete_failed");
        c.close();
    },

    // The user is told that the agent is still working: its further edits to the files they saw go too, nothing else does.
    async "deleting a worker whose agent works takes its further edits, and nothing new"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const works = async (name, command) => {
            const path = await makeWorker(ctx, name);
            const { key } = await piSession(c, ctx.source, { worker: name });
            writeFileSync(join(path, "notes"), "");
            mkdirSync(join(path, "drafts"));
            writeFileSync(join(path, "drafts/a"), "a");
            await c.req("session.send", { session: key, message_id: name, text: `bash ${command}` });
            await eventually(() => readFileSync(join(path, "notes"), "utf8").length > 0, "it doesn't write");
            const check = await c.req("worker.delete_check", { path });
            assert.deepEqual([check.sessions[0].now, check.seen.working], ["working", true]);
            const written = readFileSync(join(path, "notes"), "utf8").length;
            await eventually(() => readFileSync(join(path, "notes"), "utf8").length > written, "it stopped writing");
            return { path, key, check };
        };
        const edits = await works("edits", "for i in $(seq 1 400); do echo $i >> notes; sleep 0.05; done");
        // The terminal and an agent's question say it in words.
        const refusal = (await cli(ctx, ["worker", "delete", edits.path, "--json"])).json.refusal;
        assert.match(refusal.lines.at(-1), /still working in it: its further edits to these files are lost too/);
        assert.deepEqual(await c.req("worker.delete", { path: edits.path, seen: edits.check.seen }), { state: "deleting" });
        await eventually(() => !existsSync(edits.path), "it's still there");

        const more = await works("more", "for i in $(seq 1 400); do echo $i >> notes; sleep 0.05; [ $i = 20 ] && touch drafts/b; done");
        // In a folder that was listed by its name only.
        await eventually(() => existsSync(join(more.path, "drafts/b")), "no new file");
        assert.equal((await c.req("worker.delete", { path: more.path, seen: more.check.seen })).refused?.kind, "changed");
        // Shown without an agent at work, an edit asks again, also when one works by now.
        const quiet = { ...(await c.req("worker.delete_check", { path: more.path })).seen, working: false };
        await sleep(200);
        assert.equal((await c.req("worker.delete", { path: more.path, seen: quiet })).refused?.kind, "changed");
        assert.ok(existsSync(more.path));
        c.close();
    },

    // A process of the worker's sessions that won't end may write there at any time.
    async "a worker with a process that can't be ended isn't deleted"(ctx) {
        await trust(ctx);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix");
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        c.close();
        // launchd runs as root, so the daemon's kill is refused, as a hung `sudo` command's would be.
        await ctx.restart(() =>
            sql(ctx, `INSERT INTO surviving_processes (machine, pid, started, session, name) SELECT id, 1, ${startOf(1)}, ${key}, 'launchd' FROM machines WHERE role = 'host'`),
        );
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { seen } = await c.req("worker.delete_check", { path });
        await c.req("worker.delete", { path, seen });
        await eventually(async () => (await listedSession(c, key)).state === "delete_failed", "no failure");
        assert.match((await listedSession(c, key)).message, /launchd \(pid 1\).*still running.*Nothing was deleted/);
        assert.ok(existsSync(join(path, ".git")));
        // By hand, whatever is there.
        assert.equal((await cli(ctx, ["worker", "delete", path, "--force"])).code, 0);
        assert.ok(!existsSync(path));
        c.close();
    },

    // An answer is for what its question showed. What came since is asked about again.
    async "an agent's deletion covers only what its questions showed"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.defaults]\nruntime = "host"\n');
        const agent = await piSession(c, ctx.source);
        const epic = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        const children = [11, 12].map((n) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title: `Task ${n}` }));
        await agentRequest(agent.relay, agent.token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: epic },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        await agentRequest(agent.relay, agent.token, { type: "children_planned", parent: epic.id, children });
        const path = await makeWorker(ctx, "epic", "--item-id", epic.id);
        // The parent's chat starts there while the app's confirmation is open, and is done by the time of the yes.
        const { seen: confirmed } = await c.req("worker.delete_check", { path });
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: epic };
        const { chat } = await c.req("chat.open", { subject });
        await c.req("chat.send", { chat, message_id: "hello", text: "hello" });
        await eventually(async () => (await c.req("chat.open", { subject })).session?.status === "idle", "the chat never settled");
        assert.equal((await c.req("worker.delete", { path, seen: confirmed })).refused?.kind, "changed", "its parent's chat");
        const first = await makeWorker(ctx, "first", "--item-id", children[0].id);
        writeFileSync(join(path, "notes"), "one");
        const plain = await makeWorker(ctx, "plain");
        /// Asks for a worker's deletion and says yes to each question, after `meanwhile` at the one titled so.
        const remove = async (worker, at, meanwhile) => {
            const answer = agentRequest(agent.relay, agent.token, { type: "worker_delete", path: worker });
            let over = false;
            answer.then(() => (over = true));
            const asked = [];
            while (!over) {
                const question = await Promise.race([c.question(), answer.then(() => null)]);
                if (!question) break;
                asked.push(question.title);
                if (at?.test(question.title)) await meanwhile();
                await c.answer(agent.key, question, "once");
            }
            return { asked, answer: await answer };
        };
        const refused = async (worker, at, meanwhile, what) => {
            const { asked, answer } = await remove(worker, at, meanwhile);
            assert.match(asked.at(-1), at, what);
            assert.equal(answer.refusal?.kind, "changed", `${what}: ${JSON.stringify(answer)}`);
            assert.ok([plain, path, first].every((worker) => existsSync(join(worker, ".git"))), what);
        };
        let key;
        await refused(plain, /^Delete this worker\?/, async () => ({ key } = await piSession(c, ctx.source, { worker: "plain" })), "a session in it");
        writeFileSync(join(plain, "notes"), "one");
        await refused(plain, /lose its work/, () => c.req("session.flag", { session: key, kind: "on_hold" }), "a flag");
        let second;
        await refused(path, /and its children's/, async () => (second = await makeWorker(ctx, "second", "--item-id", children[1].id)), "a child's worker");
        await refused(path, /lose its work/, () => writeFileSync(join(path, "notes"), "two"), "an edit");
        await refused(path, /lose its work/, () => writeFileSync(join(second, "new"), ""), "a file in a child's worker");

        // A flag set while the parent's and the children's workers are still looked at: nobody was asked about it.
        for (const worker of [path, first, second]) git(worker, "clean", "-qfd");
        const inFirst = (await piSession(c, ctx.source, { worker: "first" })).key;
        let met = 0;
        // One that's accepted before the flag fails at the move, so the workers stay for the next round.
        chmodSync(dirname(path), 0o555);
        for (const wait of [0, 40, 80, 120, 160, 200]) {
            const asking = cli(ctx, ["worker", "delete", path, "--with-children", "--json"]);
            await sleep(wait);
            await c.req("session.flag", { session: inFirst, kind: "on_hold" });
            const { json } = await asking;
            // Before the look it's named, after it it's a change.
            assert.ok(["leftovers", "changed", "failed"].includes(json.refusal?.kind), `${wait} ms: ${JSON.stringify(json)}`);
            met += json.refusal.kind === "changed" ? 1 : 0;
            await c.req("session.clear_flag", { session: inFirst });
            await c.req("worker.keep", { path });
        }
        chmodSync(dirname(path), 0o755);
        console.log(`     flagged between the look and the yes: ${met} of 6`);
        writeFileSync(join(path, "notes"), "two");

        // The terminal the same, when the refusal is sent back; a flag by itself answers for whatever is there.
        const asked = ["worker", "delete", path, "--with-children", "--json"];
        const { seen } = (await cli(ctx, asked)).json.refusal;
        writeFileSync(join(path, "notes"), "three");
        assert.equal((await cli(ctx, [...asked, "--force", "--seen", seen])).json.refusal?.kind, "changed");
        assert.equal((await cli(ctx, [...asked, "--force", "--seen", "{}"])).code, 1);
        assert.ok(existsSync(path));

        // Nothing would be lost when it's accepted. Then a session's program leaves something as it ends, and a new child's
        // worker is made: everything stays, the new one too.
        for (const worker of [path, first, second]) git(worker, "clean", "-qfd");
        await cli(ctx, ["worker", "delete", second, "--force"]);
        await eventually(() => !existsSync(second), "it's still there");
        const late = (await piSession(c, ctx.source, { worker: "first" })).key;
        const job = `perl -e 'setpgrp(0, 0); $SIG{TERM} = sub { open(my $f, ">", "left"); close $f; exit }; sleep 60'`;
        await c.req("session.send", { session: late, message_id: "job", text: `bash (${job} >/dev/null 2>&1 &); sleep 2.5; touch .git/seen` });
        await eventually(() => existsSync(join(first, ".git/seen")), "no job");
        await eventually(async () => (await listedSession(c, late)).status === "idle", "it didn't settle");
        const [stays] = await Promise.all([cli(ctx, asked), makeWorker(ctx, "second", "--item-id", children[1].id)]);
        assert.match(stays.json.refusal?.message ?? "", /child worker first wasn't deleted: there's work in it that you weren't shown/, stays.out);
        assert.ok([path, first, second].every((worker) => existsSync(join(worker, ".git"))));

        // With nothing in between, yes to all deletes them all.
        const { asked: titles, answer } = await remove(path);
        assert.equal(titles.length, 3, titles.join());
        assert.equal(answer.type, "worker_deleted", JSON.stringify(answer));
        assert.ok(![path, first, second].some(existsSync));
        c.close();
    },

    // A worker's sessions are the ones that ran in its clone, not whatever has its name.
    async "a deletion leaves the sessions of another clone of the same name alone"(ctx) {
        await trust(ctx);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix");
        const earlier = (await piSession(c, ctx.source, { worker: "fix" })).key;
        // Removed by hand, and made again, while it runs: nobody is told of it, so it isn't stopped either.
        rmSync(path, { recursive: true });
        await makeWorker(ctx, "fix");
        const unlisted = await c.req("worker.delete_check", { path });
        assert.deepEqual(unlisted.sessions, []);
        const refused = await c.req("worker.delete", { path, seen: unlisted.seen });
        assert.match(refused.message, new RegExp(`session ${earlier} runs in .*from an earlier one.*Stop it`));
        assert.ok(existsSync(path) && (await listedSession(c, earlier)).state === "live");
        await c.req("session.stop", { session: earlier });
        await eventually(async () => (await listedSession(c, earlier)).state === "stopped", "it didn't stop");
        const own = (await piSession(c, ctx.source, { worker: "fix" })).key;
        const files = { earlier: fileOfSession(ctx, earlier), own: fileOfSession(ctx, own) };
        const check = await c.req("worker.delete_check", { path });
        assert.deepEqual(check.sessions.map((s) => s.key), [own]);
        // While its files are being removed, the user puts a clone there and goes on with the earlier session in it.
        const stuck = join(path, "apps/.build/stuck");
        mkdirSync(stuck, { recursive: true });
        writeFileSync(join(stuck, "file"), "x");
        chmodSync(stuck, 0o555);
        assert.deepEqual(await c.req("worker.delete", { path, seen: check.seen, delete_sessions: true }), { state: "deleting" });
        await eventually(async () => (await listedSession(c, own)).state === "clear_failed", "no failure");
        assert.equal((await listedSession(c, earlier)).state, "stopped", "it says nothing of a deletion it isn't in");
        const aside = join(ctx.dir, "repo.workers/.deleted", readdirSync(join(ctx.dir, "repo.workers/.deleted"))[0]);
        execFileSync("cp", ["-R", ctx.source, path]);
        git(path, "config", "agent.source", ctx.source);
        await c.req("session.resume", { session: earlier });
        await eventually(async () => (await listedSession(c, earlier)).state === "live", "it can't be resumed there");
        chmodSync(join(aside, "apps/.build/stuck"), 0o755);
        // Tried again by the next start alone.
        c.close();
        await ctx.restart();
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => !(await listedSession(c, own)), "its own session stayed");
        assert.ok(!existsSync(files.own) && existsSync(files.earlier));
        await eventually(async () => (await listedSession(c, earlier))?.state === "live", "the other one went too");
        assert.ok(existsSync(join(path, ".git")) && !existsSync(aside));
        c.close();
    },

    // The user removes or replaces a worker's folder by hand while a session is being created in it.
    async "a prompt for a worker that's gone meanwhile is kept"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const source = ctx.source;
        const states = () => sql(ctx, "SELECT key || ' ' || (session IS NULL) FROM drafts ORDER BY key").split("\n").filter(Boolean);
        const create = async (name) => {
            const target = { ...newSession(source, { worker: name }), item: { id: "github:o/r#7", title: "Fix login" } };
            const { draft } = await c.req("draft.save", { draft: name, target, text: `keep ${name}`, at: Date.now() });
            return () => c.reqRaw("session.create", { draft: name, expected: draft.target });
        };
        // What the item starts is looked up between the check of the worker and the session's record: that takes long here.
        const slow = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 8000000) SELECT count(*) AS c FROM n";
        const replace = (path) => {
            renameSync(path, join(ctx.dir, "elsewhere"));
            execFileSync("cp", ["-R", source, path]);
            git(path, "config", "agent.source", source);
        };
        for (const [name, change] of [["gone", (path) => rmSync(path, { recursive: true })], ["replaced", replace]]) {
            const path = await makeWorker(ctx, name);
            const submit = await create(name);
            sql(ctx, `ALTER TABLE workflow_entities RENAME TO entities_kept; CREATE VIEW workflow_entities AS SELECT k.* FROM (${slow}) CROSS JOIN entities_kept k WHERE c > 0`);
            const answer = submit();
            await sleep(500);
            change(path);
            const { ok, error } = await answer;
            sql(ctx, "DROP VIEW workflow_entities; ALTER TABLE entities_kept RENAME TO workflow_entities");
            assert.equal(ok, false, `${name}: a session was made`);
            assert.match(error, /is gone|is not a directory/, name);
            assert.ok(states().includes(`${name} 1`), `${name}: the draft is still a new session's: ${states()}`);
        }

        // Removed once the session is there, before pi started: the launch finds that, and the prompt stays with the session.
        const path = await makeWorker(ctx, "late");
        // A provider pi doesn't have fails the first launch.
        const item = { id: "github:o/r#8", title: "Fix login" };
        const target = { ...newSession(source, { worker: "late" }), item, choice: { model: { provider: "gone", id: "model" } } };
        const saved = await c.req("draft.save", { draft: "late", target, text: "keep late", at: Date.now() });
        const { session } = await c.req("session.create", { draft: "late", expected: saved.draft.target });
        const failed = async (why) => {
            await eventually(async () => {
                const entry = await listedSession(c, session.key);
                assert.ok(entry, `it's removed, and its prompt: ${states()}`);
                return entry.state === "failed" && why.test(entry.message);
            }, `it isn't listed as failed: ${why}`);
            assert.ok(states().includes("late 0"), `its prompt is lost: ${states()}`);
        };
        await failed(/./);
        rmSync(path, { recursive: true });
        await c.req("session.retry", { session: session.key });
        await failed(/worker is gone. The prompt is kept/);
        c.close();
    },

    // pi.nvim's `:PiNewSession`: the same session, on another file.
    async "a conversation begun since the confirmation isn't deleted with its session"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix");
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        const old = fileOfSession(ctx, key);
        const begin = async () => {
            const before = (await listedSession(c, key)).pi_file;
            const nvim = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: path, env: ctx.env, stdio: ["pipe", "pipe", "pipe"] });
            let out = "";
            nvim.stdout.on("data", (bytes) => (out += bytes));
            nvim.stdin.write(JSON.stringify({ id: "n", type: "new_session" }) + "\n");
            await eventually(() => out.includes('"id":"n"'), `no answer: ${out}`);
            nvim.stdin.end();
            await eventually(async () => (await listedSession(c, key)).pi_file !== before, "the same file");
            await c.req("session.send", { session: key, message_id: `hi-${before}`, text: "hi" });
            const file = (await listedSession(c, key)).pi_file;
            await eventually(async () => existsSync(file) && (await listedSession(c, key)).status === "idle", "it has no conversation");
            return file;
        };
        const { seen } = await c.req("worker.delete_check", { path });
        const second = await begin();
        const confirm = (seen) => c.req("worker.delete", { path, seen, delete_sessions: true });
        assert.equal((await confirm(seen)).refused?.kind, "changed");
        assert.ok([path, old, second].every((file) => existsSync(file)));

        // The same conversation, which went on from another device.
        const quiet = (await c.req("worker.delete_check", { path })).seen;
        await c.req("session.send", { session: key, message_id: "more", text: "more" });
        await eventually(async () => readFileSync(second, "utf8").includes('"more"') && (await listedSession(c, key)).status === "idle", "it didn't go on");
        assert.equal((await confirm(quiet)).refused?.kind, "changed", "its new messages go unasked");

        // One begun after the yes stays too: it's archived. The listed session's row says which one was agreed to.
        const agreed = (await c.req("worker.delete_check", { path })).seen;
        const third = await begin();
        c.close();
        const aside = join(ctx.dir, "repo.workers/.deleted/fix-1");
        await ctx.restart(() => saveDeletion(ctx, path, onDisk(path), { aside, sessions: "delete", listed: agreed.sessions }));
        const again = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => !existsSync(path) && !(await listedSession(again, key)), "it isn't deleted");
        assert.ok([old, second, third].every((file) => existsSync(file)), "a conversation is gone");
        assert.ok((await archivedSessions(again, ctx)).includes(key));
        again.close();
    },

    // The daemon stopped after it moved a child's worker and before it saved that. The parent isn't deleted then.
    async "a child's worker that was moved already is cleared, whatever becomes of its parent's"(ctx) {
        await trust(ctx);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const [child, parent] = [await makeWorker(ctx, "child"), await makeWorker(ctx, "parent")];
        const { key } = await piSession(c, ctx.source, { worker: "child" });
        const aside = (name) => join(ctx.dir, `repo.workers/.deleted/${name}-1`);
        const asked = Number(sql(ctx, `SELECT id FROM project_folders WHERE path = '${parent}'`));
        const nothing = { asked, agreed: { loses: "nothing" } };
        c.close();
        await ctx.restart(() => {
            saveDeletion(ctx, child, onDisk(child), { ...nothing, aside: aside("child") });
            saveDeletion(ctx, parent, onDisk(parent), { ...nothing, position: 1, aside: aside("parent") });
            mkdirSync(dirname(aside("child")), { recursive: true });
            renameSync(child, aside("child"));
            writeFileSync(join(parent, "new work"), "x");
        });
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(() => sql(ctx, "SELECT deletion FROM clone_deletions").includes('"failed"'), "the parent's goes on");
        assert.ok(existsSync(join(parent, "new work")));
        assert.match(sql(ctx, "SELECT group_concat(deletion) FROM clone_deletions"), /weren't shown.*Deleted already: child\. Kept: parent/);
        await eventually(() => !existsSync(aside("child")), "the child's files are left, with no record of them");
        await eventually(async () => !(await listedSession(c, key)), "its session is still listed");
        assert.deepEqual(await archivedSessions(c, ctx), [key]);
        assert.equal(sql(ctx, `SELECT state FROM project_folders WHERE path = '${child}'`), "deleted");
        c.close();
    },

    // A parent's workers are all looked at before the first is moved. The second one here takes long.
    async "work saved in a child's worker while the next one is looked at stays"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const names = ["first", "slow", "parent"];
        const paths = [];
        for (const name of names) paths.push(await makeWorker(ctx, name));
        const [first, slow, parent] = paths;
        execFileSync("sh", ["-c", "mkdir many && cd many && seq 1 60000 | xargs touch"], { cwd: slow });
        const folder = (path) => Number(sql(ctx, `SELECT id FROM project_folders WHERE path = '${path}'`));
        const check = async (path) => (await c.req("worker.delete_check", { path })).seen;
        const from = Date.now();
        const { leftovers, edits } = await check(slow);
        const took = Date.now() - from;
        c.close();
        // Accepted, as the daemon goes on with them from its start.
        await ctx.restart(() => {
            const asked = folder(parent);
            paths.forEach((path, position) => {
                const agreed = path === slow ? { loses: "shown", leftovers, edits, working: false } : { loses: "nothing" };
                saveDeletion(ctx, path, onDisk(path), { asked, position, agreed, aside: join(ctx.dir, `repo.workers/.deleted/${names[position]}-1`) });
            });
        });
        await sleep(took / 2);
        assert.ok(existsSync(first), "moved before the second was looked at");
        writeFileSync(join(first, "saved meanwhile"), "x");
        await eventually(() => sql(ctx, "SELECT deletion FROM clone_deletions").includes('"failed"') || !existsSync(first), "nothing comes of it");
        assert.ok(existsSync(join(first, "saved meanwhile")), `lost, ${took} ms for one look`);
        assert.ok(paths.every(existsSync));
        assert.match(sql(ctx, "SELECT deletion FROM clone_deletions"), /child worker first wasn't deleted: there's work in it that you weren't shown/);
        console.log(`     one look at the large one: ${took} ms`);
    },

    // Its `.piton` is a link to another worker's.
    async "a deletion leaves another worker's link to the shared files alone"(ctx) {
        await trust(ctx);
        const [fix, other] = [await makeWorker(ctx, "fix"), await makeWorker(ctx, "other")];
        const shared = lstatSync(join(other, ".piton/.local"));
        assert.ok(shared.isSymbolicLink());
        rmSync(join(fix, ".piton"), { recursive: true });
        symlinkSync(join(other, ".piton"), join(fix, ".piton"));
        assert.equal((await cli(ctx, ["worker", "delete", fix, "--json", "--force"])).json.type, "worker_deleted");
        await eventually(() => !existsSync(join(ctx.dir, "repo.workers/.deleted")), "its files are left");
        assert.ok(lstatSync(join(other, ".piton/.local"), { throwIfNoEntry: false })?.isSymbolicLink(), "the other worker's link is gone");
    },

    // The clone's Git folder has the only copy of what's staged there.
    async "work staged in a linked worktree elsewhere is shown before its clone is deleted"(ctx) {
        await trust(ctx);
        const other = await makeWorker(ctx, "other");
        const elsewhere = join(ctx.dir, "elsewhere");
        git(other, "worktree", "add", "-q", "--detach", elsewhere);
        writeFileSync(join(elsewhere, "README.md"), "staged");
        git(elsewhere, "add", "README.md");
        unlinkSync(join(elsewhere, "README.md"));
        const staged = (await cli(ctx, ["worker", "delete", other, "--json"])).json;
        assert.equal(staged.refusal?.kind, "leftovers", JSON.stringify(staged));
        assert.match(staged.refusal.lines.join("\n"), /staged in worktree .*elsewhere: README.md/);
        assert.ok(existsSync(other));
    },

    async "a prompt that was never sent is shown before its session goes"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const box = await makeWorker(ctx, "box");
        const { key } = await piSession(c, ctx.source, { worker: "box" });
        const before = (await c.req("worker.delete_check", { path: box })).seen;
        await c.req("draft.save", { draft: "typed", target: { kind: "session", session: key }, text: "not sent yet", at: Date.now() });
        const typed = (await cli(ctx, ["worker", "delete", box, "--json"])).json;
        assert.match(typed.refusal?.lines?.join("\n") ?? "", /never sent, in the boxes of:\ne2e session/, JSON.stringify(typed));
        assert.equal((await c.req("worker.delete", { path: box, seen: before })).refused?.kind, "changed");
        const check = await c.req("worker.delete_check", { path: box });
        assert.deepEqual(check.sessions.map((s) => s.unsent), [true]);
        // Another text in the same box, as from another device. What was typed is in no confirmation.
        await c.req("draft.save", { draft: "typed", target: { kind: "session", session: key }, text: "something else", at: Date.now() + 1 });
        assert.equal((await c.req("worker.delete", { path: box, seen: check.seen })).refused?.kind, "changed", "the new text goes unasked");
        const now = await c.req("worker.delete_check", { path: box });
        assert.doesNotMatch(JSON.stringify([check, now]), /not sent yet|something else/);
        assert.deepEqual(await c.req("worker.delete", { path: box, seen: now.seen }), { state: "deleting" });
        await eventually(() => !existsSync(box), "it's still there");
        // The archived session keeps its draft, and no app gets what it has no box for.
        assert.ok((await archivedSessions(c, ctx)).includes(key));
        assert.equal(sql(ctx, "SELECT key FROM drafts"), "typed");
        assert.deepEqual((await c.req("drafts.list")).drafts, []);
        c.close();
    },

    // The database's own word for it: when the deletion is saved, no session in the worker is flagged.
    async "no deletion is accepted with a flag set in the middle of accepting it"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix", "--item-id", "github:o/r#1");
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        // Every look at the chats takes long, also between the last look at the flags and the save.
        const slow = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400000) SELECT count(*) AS c FROM n";
        sql(ctx, `ALTER TABLE chats RENAME TO chats_kept; CREATE VIEW chats AS SELECT k.* FROM (${slow}) CROSS JOIN chats_kept k WHERE c > 0`);
        sql(ctx, "CREATE TRIGGER late BEFORE INSERT ON clone_deletions WHEN EXISTS (SELECT 1 FROM session_flags) BEGIN SELECT RAISE (ABORT, 'flagged before it was accepted'); END");
        // One that's accepted before the flag fails at the move, so the worker stays for the next round.
        chmodSync(dirname(path), 0o555);
        const met = {};
        const moment = homing(200);
        const both = () => met.failed > 0 && (met.leftovers ?? 0) + (met.changed ?? 0) > 0;
        try {
            for (let round = 0; round < 24 || (round < 60 && !both()); round++) {
                const asking = cli(ctx, ["worker", "delete", path, "--json"]);
                await moment.next();
                await c.req("session.flag", { session: key, kind: "on_hold" });
                const { json, out } = await asking;
                assert.doesNotMatch(out, /flagged before it was accepted/, `round ${round}`);
                met[json.refusal?.kind] = (met[json.refusal?.kind] ?? 0) + 1;
                moment.came(json.refusal?.kind !== "failed");
                await c.req("session.clear_flag", { session: key });
                await c.req("worker.keep", { path });
            }
        } finally {
            chmodSync(dirname(path), 0o755);
        }
        console.log(`     ${JSON.stringify(met)}`);
        assert.ok(both(), "no flag came before and after");
        sql(ctx, "DROP TRIGGER late; DROP VIEW chats; ALTER TABLE chats_kept RENAME TO chats");
        c.close();
    },

    // The user puts a clone back where one was deleted whose files are still going, and deletes that too.
    async "a clone put back during a deletion is its own, also when it's deleted again"(ctx) {
        await trust(ctx);
        const container = join(ctx.dir, "repo.workers");
        const full = (when) => sql(ctx, `CREATE TRIGGER full BEFORE ${when} BEGIN SELECT RAISE (ABORT, 'full'); END`);
        const free = () => sql(ctx, "DROP TRIGGER IF EXISTS full");
        for (const unsaved of [false, true]) {
            for (const restarted of [false, true]) {
                const what = `${unsaved ? "the move isn't saved" : "the move is saved"}${restarted ? ", over a restart" : ""}`;
                const name = `fix-${unsaved ? "unsaved" : "saved"}-${restarted ? "restarted" : "running"}`;
                let c = viewClient(join(ctx.dir, "state/piton.sock"));
                const path = await makeWorker(ctx, name);
                const old = (await piSession(c, ctx.source, { worker: name })).key;
                const state = async (key) => (await listedSession(c, key))?.state;
                const check = async () => (await c.req("worker.delete_check", { path })).seen;
                const stuck = join(path, "apps/.build/stuck");
                mkdirSync(stuck, { recursive: true });
                writeFileSync(join(stuck, "file"), "x");
                chmodSync(stuck, 0o555);
                if (unsaved) full("UPDATE ON clone_deletions");
                // The old one's conversations are deleted with it: taken for its own, the new one's would be lost.
                const files = { old: fileOfSession(ctx, old) };
                assert.ok(existsSync(files.old), what);
                await c.req("worker.delete", { path, seen: await check(), delete_sessions: true });
                await eventually(async () => (await state(old)) === "clear_failed", `no failure: ${what}`);
                const asides = () => readdirSync(join(container, ".deleted")).filter((entry) => entry.startsWith(name));
                assert.equal(asides().length, 1, what);
                const aside = join(container, ".deleted", asides()[0]);

                execFileSync("cp", ["-R", ctx.source, path]);
                git(path, "config", "agent.source", ctx.source);
                if (unsaved) {
                    // Nothing of the new clone may be taken for the old one's: nothing goes on until it can be told.
                    assert.equal((await c.reqRaw("worker.delete_check", { path })).ok, false, what);
                    assert.equal((await c.req("worker.delete", { path, seen: {} }).catch(() => ({ refused: {} }))).state, undefined, what);
                    free();
                }
                const fresh = (await piSession(c, ctx.source, { worker: name })).key;
                await c.req("session.send", { session: fresh, message_id: `hi-${name}`, text: "hi" });
                await eventually(async () => existsSync((files.fresh = fileOfSession(ctx, fresh))), `no conversation: ${what}`);
                const restart = async () => {
                    c.close();
                    await ctx.restart();
                    c = viewClient(join(ctx.dir, "state/piton.sock"));
                };
                const firstOver = async (again) => {
                    chmodSync(join(aside, "apps/.build/stuck"), 0o755);
                    await again();
                    await eventually(async () => (await state(old)) === undefined && !existsSync(aside), `it isn't over: ${what}`);
                    assert.ok(!existsSync(files.old) && existsSync(files.fresh), `only the old conversation goes: ${what}`);
                    assert.ok(!(await archivedSessions(c, ctx)).includes(old), what);
                };
                // Its deletion fails, as the container can't be changed, and is asked for again.
                chmodSync(container, 0o555);
                await c.req("worker.delete", { path, seen: await check() });
                await eventually(async () => (await state(fresh)) === "delete_failed", `no failure of the second: ${what}`);
                chmodSync(container, 0o755);
                const kept = () => sql(ctx, `SELECT aside FROM clone_deletions WHERE aside = '${aside}'`);
                assert.equal(kept(), aside, `the first one's record: ${what}`);
                assert.ok(existsSync(join(path, ".git")) && existsSync(join(aside, "apps/.build/stuck/file")), what);
                if (restarted) {
                    await restart();
                    assert.equal(kept(), aside, `after the restart: ${what}`);
                    await eventually(async () => (await state(fresh)) === "delete_failed", `the failure is forgotten: ${what}`);
                    // The old one's ends while the new one is still there, at a start alone. That one keeps its session and goes on.
                    await firstOver(restart);
                    assert.ok(existsSync(join(path, ".git")) && (await state(fresh)) === "delete_failed", what);
                    await c.req("worker.keep", { path });
                    await c.req("session.resume", { session: fresh });
                    await eventually(async () => (await state(fresh)) === "live", `it doesn't go on: ${what}`);
                }
                // Retry takes the new clone alone.
                await c.req("worker.delete", { path, seen: await check() });
                await eventually(async () => !existsSync(path) && (await state(fresh)) === undefined, `the second stays: ${what}`);
                if (!restarted) {
                    assert.equal(await state(old), "clear_failed", `the first isn't over: ${what}`);
                    assert.equal(kept(), aside, what);
                    assert.ok(existsSync(join(aside, "apps/.build/stuck/file")) && existsSync(files.old), what);
                    await firstOver(() => c.req("worker.clear", { path }));
                }
                await eventually(() => sql(ctx, "SELECT count(*) FROM clone_deletions") === "0", `a record stays: ${what}`);
                assert.ok((await archivedSessions(c, ctx)).includes(fresh) && existsSync(files.fresh), `the new one's conversation is in History: ${what}`);
                c.close();
            }
        }
    },

    // No file is removed before the record says the clone was moved, and no answer is lost.
    async "a deletion that can't be saved removes nothing"(ctx) {
        await trust(ctx);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix");
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        const full = (when) => sql(ctx, `CREATE TRIGGER full BEFORE ${when} ON clone_deletions BEGIN SELECT RAISE (ABORT, 'full'); END`);
        const free = () => sql(ctx, "DROP TRIGGER full");
        const remove = async () => c.req("worker.delete", { path, seen: (await c.req("worker.delete_check", { path })).seen });
        const folder = () => sql(ctx, "SELECT state FROM project_folders WHERE kind = 'clone'");

        full("INSERT");
        assert.equal((await remove()).refused?.kind, "failed");
        assert.equal((await listedSession(c, key)).state, "live", "nothing stopped");
        free();

        // It fails, and that the user keeps the worker can't be saved: a restart would go on, so they're told.
        const container = join(ctx.dir, "repo.workers");
        chmodSync(container, 0o555);
        await remove();
        await eventually(async () => (await listedSession(c, key)).state === "delete_failed", "no failure");
        chmodSync(container, 0o755);
        full("DELETE");
        assert.equal((await c.reqRaw("worker.keep", { path })).ok, false);
        assert.equal((await listedSession(c, key)).state, "delete_failed");
        free();
        await c.req("worker.keep", { path });
        assert.deepEqual([(await listedSession(c, key)).state, folder()], ["stopped", "present"]);

        // Moved, and that can't be saved.
        full("UPDATE");
        await remove();
        await eventually(async () => (await listedSession(c, key)).state === "clear_failed", "no failure");
        const aside = join(container, ".deleted", readdirSync(join(container, ".deleted"))[0]);
        assert.ok(existsSync(join(aside, ".git")) && !existsSync(path));
        await c.req("worker.clear", { path });
        await sleep(300);
        assert.ok(existsSync(join(aside, ".git")), "still not saved, so still nothing is removed");
        // The next start knows it only as accepted, finds the clone moved, and goes on.
        c.close();
        await ctx.restart(free);
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => !existsSync(aside) && !(await listedSession(c, key)), "it didn't go on");
        assert.deepEqual(await archivedSessions(c, ctx), [key]);
        assert.equal(folder(), "deleted");

        // Its files are gone, and its session can't be deleted: the deletion isn't over until it is.
        const next = async (name) => {
            const made = await makeWorker(ctx, name);
            return { path: made, key: (await piSession(c, ctx.source, { worker: name })).key };
        };
        const confirm = async (made, more) => c.req("worker.delete", { path: made.path, seen: (await c.req("worker.delete_check", { path: made.path })).seen, ...more });
        const state = async (made) => (await listedSession(c, made.key))?.state;
        const two = await next("two");
        sql(ctx, "CREATE TRIGGER full BEFORE DELETE ON sessions BEGIN SELECT RAISE (ABORT, 'full'); END");
        await confirm(two, { delete_sessions: true });
        await eventually(async () => (await state(two)) === "clear_failed", "no failure");
        assert.match((await listedSession(c, two.key)).message, /files are removed, but not everything of its sessions/);
        // Over a restart that can't either, then by one that can.
        c.close();
        await ctx.restart();
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => (await state(two)) === "clear_failed", "lost over the restart");
        c.close();
        await ctx.restart(free);
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => (await state(two)) === undefined, "it isn't tried again");
        assert.ok(!(await archivedSessions(c, ctx)).includes(two.key), "deleted, as confirmed");

        // That some files are left can't be saved: the next start tries again, and says it then.
        const three = await next("three");
        const stuck = join(three.path, "apps/.build/stuck");
        mkdirSync(stuck, { recursive: true });
        writeFileSync(join(stuck, "file"), "x");
        chmodSync(stuck, 0o555);
        sql(ctx, "CREATE TRIGGER full BEFORE UPDATE ON clone_deletions WHEN NEW.deletion LIKE '%not_cleared%' BEGIN SELECT RAISE (ABORT, 'full'); END");
        await confirm(three);
        await eventually(async () => (await state(three)) === "clear_failed", "no failure");
        assert.match(sql(ctx, "SELECT deletion FROM clone_deletions"), /"clearing"/);
        c.close();
        await ctx.restart(free);
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => (await state(three)) === "clear_failed", "the next start didn't try again");
        chmodSync(join(container, ".deleted", readdirSync(join(container, ".deleted"))[0], "apps/.build/stuck"), 0o755);
        await c.req("worker.clear", { path: three.path });
        await eventually(async () => (await state(three)) === undefined, "it isn't over");

        // That it's over can't be saved: the next start finds nothing left.
        const four = await next("four");
        full("DELETE");
        await confirm(four);
        await eventually(async () => (await state(four)) === undefined, "it isn't over");
        assert.equal(sql(ctx, "SELECT count(*) FROM clone_deletions"), "1");
        c.close();
        await ctx.restart(free);
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        assert.equal(sql(ctx, "SELECT count(*) FROM clone_deletions"), "0");
        assert.ok((await archivedSessions(c, ctx)).includes(four.key));

        // That it failed can't be saved: it's shown, and the next start goes on with what was agreed to.
        const five = await next("five");
        const agreed = (await c.req("worker.delete_check", { path: five.path })).seen;
        sql(ctx, "CREATE TRIGGER full BEFORE UPDATE ON clone_deletions BEGIN SELECT RAISE (ABORT, 'full'); END");
        chmodSync(container, 0o555);
        await c.req("worker.delete", { path: five.path, seen: agreed });
        await eventually(async () => (await state(five)) === "delete_failed", "no failure");
        chmodSync(container, 0o755);
        // Tried again right away, it's accepted: what's saved still says that the first one goes on.
        free();
        sql(ctx, "CREATE TRIGGER full BEFORE UPDATE ON clone_deletions WHEN NEW.deletion LIKE '%\"failed\"%' BEGIN SELECT RAISE (ABORT, 'full'); END");
        chmodSync(container, 0o555);
        assert.deepEqual(await c.req("worker.delete", { path: five.path, seen: (await c.req("worker.delete_check", { path: five.path })).seen }), { state: "deleting" });
        await eventually(async () => (await state(five)) === "delete_failed", "no failure");
        chmodSync(container, 0o755);
        c.close();
        await ctx.restart(() => (free(), writeFileSync(join(five.path, "work"), "")));
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(async () => /weren't shown/.test((await listedSession(c, five.key))?.message), "it was deleted with other work");
        assert.ok(existsSync(join(five.path, "work")));
        c.close();
    },

    // Killed in the middle of a real deletion, whatever it was doing: the next start ends it.
    async "a daemon killed while it deletes a worker goes on with it"(ctx) {
        await trust(ctx);
        const container = join(ctx.dir, "repo.workers");
        const found = [];
        for (const wait of ["accepted", "moved", "some files removed"]) {
            let c = viewClient(join(ctx.dir, "state/piton.sock"));
            const path = await makeWorker(ctx, "fix");
            const { key } = await piSession(c, ctx.source, { worker: "fix" });
            const many = 40;
            for (let d = 0; d < many; d++) {
                const folder = join(path, `apps/.build/d${d}`);
                mkdirSync(folder, { recursive: true });
                for (let f = 0; f < 200; f++) writeFileSync(join(folder, `f${f}`), "x");
            }
            const { seen } = await c.req("worker.delete_check", { path });
            const asked = c.req("worker.delete", { path, seen, delete_sessions: true }).catch(() => null);
            const deleted = join(container, ".deleted");
            const aside = () => existsSync(deleted) && readdirSync(deleted).map((name) => join(deleted, name))[0];
            const left = () => (aside() && existsSync(join(aside(), "apps/.build")) ? readdirSync(join(aside(), "apps/.build")).length : 0);
            const due = { accepted: () => sql(ctx, "SELECT count(*) FROM clone_deletions") === "1", moved: aside, "some files removed": () => aside() && left() < many }[wait];
            const until = Date.now() + 20_000;
            while (!due() && Date.now() < until) await new Promise((next) => setImmediate(next));
            // Killed first, looked at after.
            let was;
            await ctx.restart(() => {
                const deletion = sql(ctx, "SELECT json_extract(deletion, '$.state.state') FROM clone_deletions");
                was = `${wait}: saved as ${deletion || "over"}, ${existsSync(path) ? "at its place" : aside() ? `aside with ${left()} of ${many} folders` : "gone"}`;
            }, "SIGKILL");
            await asked;
            found.push(was);
            c.close();
            c = viewClient(join(ctx.dir, "state/piton.sock"));
            await eventually(async () => !existsSync(path) && !aside() && !(await listedSession(c, key)), `it isn't over after ${was}`);
            assert.equal(sql(ctx, "SELECT count(*) FROM clone_deletions"), "0");
            assert.ok(!(await archivedSessions(c, ctx)).includes(key), "its session was to be deleted");
            await eventually(() => !existsSync(container), "its folder is still there");
            c.close();
        }
        console.log(found.map((was) => `     ${was}`).join("\n"));
    },

    // Starting a session in a worker and accepting its deletion can't cross: the prompt is the session's, which the user was
    // shown, or still a draft.
    async "a prompt sent while its worker's deletion is accepted isn't lost"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        let [refusals, changes] = [0, 0];
        const moment = homing(25);
        for (let round = 0; round < 8 || (round < 30 && !(refusals && changes)); round++) {
            const path = await makeWorker(ctx, "fix");
            const target = newSession(ctx.source, { worker: "fix" });
            const key = `p${round}`;
            const { draft } = await c.req("draft.save", { draft: key, target, text: "env", at: 1 });
            const { seen } = await c.req("worker.delete_check", { path });
            // The deletion looks at the worker once more first, which takes a while: sent before, in the middle, and after.
            const removing = c.req("worker.delete", { path, seen });
            await moment.next();
            const sent = await c.reqRaw("session.create", { draft: key, expected: draft.target });
            const removed = await removing;
            const drafts = await newDrafts(c);
            moment.came(sent.ok);
            if (sent.ok) {
                changes++;
                assert.equal(removed.refused?.kind, "changed", "the session wasn't in the confirmation");
            } else {
                refusals++;
                assert.ok(drafts.some((d) => d.key === key), `round ${round}: the prompt is gone`);
            }
            if (existsSync(path)) assert.equal((await cli(ctx, ["worker", "delete", path, "--force"])).code, 0);
            await eventually(() => !existsSync(join(ctx.dir, "repo.workers")), "its files are still there");
        }
        console.log(`     ${changes} session(s) started, ${refusals} refused`);
        assert.ok(refusals > 0, "no round had the deletion first");
        c.close();
    },

    // Once a worker's deletion is accepted, nothing comes into it any more, however it's asked for. A process that takes its
    // time to end keeps the deletion waiting meanwhile.
    async "nothing starts in a worker whose deletion is accepted"(ctx) {
        await trust(ctx);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const path = await makeWorker(ctx, "fix");
        const stopped = (await piSession(c, ctx.source, { worker: "fix" })).key;
        await c.req("session.stop", { session: stopped });
        // A conversation that no session has.
        const left = (await piSession(c, ctx.source, { worker: "fix" })).key;
        await c.req("session.stop", { session: left });
        await eventually(async () => (await listedSession(c, left)).state === "stopped", "it didn't stop");
        const file = fileOfSession(ctx, left);
        const copy = file.replace(/\.jsonl$/, "-copy.jsonl");
        writeFileSync(copy, readFileSync(file));
        await c.req("session.delete", { session: left });
        const { key } = await piSession(c, ctx.source, { worker: "fix" });
        const job = "perl -e 'setpgrp(0, 0); $SIG{TERM} = q(IGNORE); sleep 60'";
        await c.req("session.send", { session: key, message_id: "job", text: `bash (${job} >/dev/null 2>&1 &); sleep 2.5; touch .git/seen` });
        await eventually(() => existsSync(join(path, ".git/seen")), "no job");
        await eventually(async () => (await listedSession(c, key)).status === "idle", "it didn't settle");
        const project = await projectID(c, ctx.source);
        const target = newSession(ctx.source, { worker: "fix" });
        const { draft } = await c.req("draft.save", { draft: "kept", target, text: "env", at: 1 });
        const { seen } = await c.req("worker.delete_check", { path });
        assert.deepEqual(await c.req("worker.delete", { path, seen }), { state: "deleting" });
        const asked = {
            "a new session": c.reqRaw("session.create", { draft: "kept", expected: draft.target }),
            "a session from the terminal": cli(ctx, ["start", path, "--title", "x", "--prompt", "hi"]).then(({ code, err }) => ({ ok: code === 0, error: err })),
            "a stopped one": c.reqRaw("session.resume", { session: stopped }),
            "a file": c.reqRaw("session.resume", { project, file: copy }),
            "a message": c.reqRaw("session.send", { session: key, message_id: "late", text: "hi" }),
            "another worker of that name": cli(ctx, ["worker", "create", "fix", "--json"]).then(({ json }) => ({ ok: json.type === "worker", error: json.refusal?.kind })),
        };
        for (const [what, answer] of Object.entries(asked)) {
            const { ok, error } = await answer;
            assert.equal(ok, false, what);
            assert.match(error, /being[ _]deleted/, what);
        }
        assert.ok(existsSync(path), "the deletion still waited");
        await eventually(async () => !existsSync(path) && !(await listedSession(c, key)), "it isn't over");
        assert.deepEqual((await archivedSessions(c, ctx)).sort(), [stopped, key].sort());
        assert.ok((await newDrafts(c)).some((d) => d.key === "kept"), "the prompt is still there");
        assert.ok(existsSync(copy));
        c.close();
    },

    // At the very moment, one of the two goes first, and the other knows: nothing is lost without having been shown.
    async "what comes into a worker as its deletion is accepted is shown first, or isn't taken"(ctx) {
        await trust(ctx);
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.defaults]\nruntime = "host"\n');
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const container = join(ctx.dir, "repo.workers");
        const counts = { deleted: 0, changed: 0 };
        const both = async (path, wait, other) => {
            const { seen } = await c.req("worker.delete_check", { path });
            const removing = c.req("worker.delete", { path, seen, delete_sessions: true });
            await sleep(wait);
            const came = await other();
            const removed = await removing;
            counts[removed.state === "deleting" ? "deleted" : "changed"]++;
            return { came, deleted: removed.state === "deleting" };
        };
        const clean = async (path) => {
            if (existsSync(path)) await cli(ctx, ["worker", "delete", path, "--force"]);
            await eventually(() => !existsSync(container), "its files are still there");
        };
        for (let round = 0; round < 6; round++) {
            // An earlier clone's session is resumed in the one made in its place.
            const path = await makeWorker(ctx, "fix");
            const earlier = (await piSession(c, ctx.source, { worker: "fix" })).key;
            const file = fileOfSession(ctx, earlier);
            await c.req("session.stop", { session: earlier });
            await eventually(async () => (await listedSession(c, earlier)).state === "stopped", "it didn't stop");
            rmSync(path, { recursive: true });
            await makeWorker(ctx, "fix");
            const { came, deleted } = await both(path, round * 30, () => c.reqRaw("session.resume", { session: earlier }));
            await eventually(async () => (await listedSession(c, earlier))?.state !== "creating", "it starts for ever");
            if (!deleted) assert.equal(came.ok, true, came.error);
            if (deleted) assert.notEqual((await listedSession(c, earlier))?.state, "live", "it runs in a worker that's gone");
            assert.ok(existsSync(file), "its conversation went with a worker it wasn't shown for");
            if ((await listedSession(c, earlier))?.state === "live") await c.req("session.stop", { session: earlier });
            await clean(path);
        }
        for (let round = 0; round < 6; round++) {
            // A parent's chat starts its session.
            const epic = { id: `github:o/r#${10 + round}`, reference: `#${10 + round}`, title: `Epic ${10 + round}` };
            await agentRequest(relay, token, {
                type: "workflow_entity_started",
                start: "new",
                directory: join(ctx.source, `.piton/.local/epics/${10 + round}-e`),
                owner: { kind: "tracked", item: epic },
                shape: { kind: "epic", branches: { base: "main", relation: "none" } },
                workflow: { kind: "epic" },
            });
            const path = await makeWorker(ctx, `epic-${round}`, "--item-id", epic.id);
            const subject = { kind: "parent", project: await projectID(c, ctx.source), item: epic };
            const { chat } = await c.req("chat.open", { subject });
            const { came } = await both(path, round * 30, () => c.reqRaw("chat.send", { chat, message_id: `m${round}`, text: "hello" }));
            if (came.ok) {
                const session = async () => (await c.req("chat.open", { subject })).session;
                await eventually(async () => (await session())?.status === "idle", `round ${round}: the chat took a message and doesn't run`);
                assert.ok(existsSync((await session()).workspace));
            } else assert.ok(!came.ok && came.error, "refused, whichever look found the worker gone");
            for (const name of existsSync(container) ? readdirSync(container) : []) if (!name.startsWith(".")) await clean(join(container, name));
        }
        // One whose own worker was just made.
        for (let round = 0; round < 4; round++) {
            const before = new Set((await c.req("sessions.list")).sessions.map((s) => s.key));
            const target = newSession(ctx.source, "new_worker");
            await c.req("session.create", { target, text: "env", title: `made ${round}` });
            const path = join(container, `made-${round}`);
            const { key } = (await c.req("sessions.list")).sessions.find((s) => !before.has(s.key));
            const until = Date.now() + 20_000;
            while (!existsSync(join(path, ".git")) && Date.now() < until) await sleep(5);
            await sleep(round * 100);
            await eventually(async () => (await cli(ctx, ["worker", "delete", path, "--force"])).code === 0, "it can't be deleted");
            await eventually(async () => (await listedSession(c, key))?.state !== "creating", "it starts for ever");
            const now = await listedSession(c, key);
            const kept = now ? now.draft === true || fileOfSession(ctx, key) !== "" : (await archivedSessions(c, ctx)).includes(key);
            assert.ok(kept || !now, `round ${round}: ${JSON.stringify(now)}`);
            console.log(`     its worker deleted as it was made: ${now ? `${now.state}, ${now.message ?? ""}` : kept ? "archived" : "removed with its worker"}`);
            if (now) await c.reqRaw("session.discard", { session: key });
            await eventually(() => !existsSync(path), "the worker stays");
        }
        console.log(`     the deletion first ${counts.deleted} times, the other ${counts.changed} times`);
        assert.ok(counts.deleted > 0 && counts.changed > 0);
        c.close();
    },

    // pi's file stays while anyone else has it, whatever is deleted, and by whatever name.
    async "a conversation someone else has stays"(ctx) {
        await trust(ctx);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const keys = [];
        for (let n = 0; n < 2; n++) keys.push((await piSession(c, ctx.source)).key);
        const project = await projectID(c, ctx.source);
        const [one, two] = keys;
        const file = fileOfSession(ctx, one);
        // pi's folder is reached through a link too.
        const link = join(ctx.dir, "link");
        for (const key of keys) await c.req("session.stop", { session: key });
        await eventually(async () => (await listedSession(c, two)).state === "stopped", "it didn't stop");
        c.close();
        await ctx.restart(() => {
            symlinkSync(dirname(file), link);
            sql(ctx, `UPDATE conversations SET path = '${join(link, basename(file))}' WHERE id = (SELECT conversation FROM sessions WHERE id = ${two})`);
        });
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await c.req("session.delete", { session: one });
        assert.ok(existsSync(file), "the other session has it");
        assert.equal((await c.reqRaw("session.delete", { project, file })).ok, false, "History says whose it is");
        assert.ok(existsSync(file));
        await c.req("session.delete", { session: two });
        assert.ok(!existsSync(file), "the last one takes it");
        c.close();
    },

    // A flag is the user's: the same on every device until they clear it, following its kind in the host file, and named to
    // them before the session leaves the list with its worker.
    async "a flag stays until the user clears it, and no worker goes with a flagged session unasked"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const socket = join(ctx.dir, "state/piton.sock");
        let c = viewClient(socket);
        const other = viewClient(socket);
        const flagOf = async (client, key) => (await client.req("sessions.list")).sessions.find((s) => s.key === key).flag;
        const kinds = (change, entry = "blocked") =>
            c.req("settings.entry", { scope: "host", key: "sessions.flags", entry, file: "shared", change });
        const made = await cli(ctx, ["worker", "create", "flagged", "--json"]);
        const worker = made.json.worker.path;
        const { key } = await piSession(c, ctx.source, { worker: basename(worker) });

        // Added by its name: the daemon makes its key, and offers it after the defaults, which stay.
        const offered = async () => (await c.req("daemon.state")).state.session_flags;
        const defaults = await offered();
        assert.deepEqual(defaults.map((f) => f.key), ["needs_decision", "needs_review", "monitoring", "on_hold"]);
        const kind = { name: "Blocked", color: "yellow", priority: "normal" };
        await kinds({ kind: "add", value: { name: "Blocked", color: "yellow" } }, "Blocked");
        assert.deepEqual(await offered(), [...defaults, { key: "blocked", ...kind }]);
        // In the user's order: the ones they name first.
        const order = (value) => c.req("settings.set", { scope: "host", key: "sessions.flag_order", value });
        await order(["blocked", "on_hold"]);
        assert.deepEqual((await offered()).map((f) => f.key), ["blocked", "on_hold", "needs_decision", "needs_review", "monitoring"]);
        await order(null);
        const note = "waiting for the review,\nthen merge";
        await c.req("session.flag", { session: key, kind: "blocked", note: ` ${note}\n` });
        const flag = { key: "blocked", kind, note };
        assert.deepEqual(await flagOf(other, key), flag, "on another device");
        assert.match((await c.reqRaw("session.flag", { session: key, kind: "blocked", note: "x".repeat(501) })).error, /500/);
        assert.match((await c.reqRaw("session.flag", { session: key + 1000, kind: "blocked" })).error, /no session/);
        assert.match((await c.reqRaw("session.flag", { session: key, kind: "gone" })).error, /no flag gone/);

        // Opened, written to, renamed, and over a restart, it stays; its kind's new name and color show.
        await c.req("presence", { user: { at: key } });
        await c.req("session.send", { session: key, text: "hi", message_id: "flagged-1" });
        const paused = { name: "Paused", short: "Pause", color: "blue", priority: "low" };
        await kinds({ kind: "set", value: paused });
        c.close();
        other.close();
        await ctx.restart();
        c = viewClient(socket);
        assert.deepEqual(await flagOf(c, key), { ...flag, kind: paused });

        // The apps' confirmation and the CLI name it, beside the work that would be lost.
        const check = await c.req("worker.delete_check", { path: worker });
        assert.equal(check.sessions.find((s) => s.key === key).flag.note, note);
        const only = await cli(ctx, ["worker", "delete", worker, "--json"]);
        assert.deepEqual([only.code, only.json.refusal.lines], [4, []]);
        assert.match(only.json.refusal.flagged.join(), /: Paused: waiting for the review, then merge$/);
        writeFileSync(join(worker, "new-file"), "");
        const both = (await cli(ctx, ["worker", "delete", worker, "--json"])).json.refusal;
        assert.ok(both.lines.join().includes("new-file") && both.flagged.length === 1, JSON.stringify(both));

        // An agent that may delete workers still has the user asked; it hears only that they kept it.
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.permissions]\ndelete_worker = "allow"\n');
        const agent = await piSession(c, ctx.source);
        const deleting = agentRequest(agent.relay, agent.token, { type: "worker_delete", path: worker });
        const question = await c.question();
        assert.match(JSON.stringify(question), /Paused: waiting for the review, then merge/);
        await c.answer(agent.key, question, "deny");
        const kept = JSON.stringify(await deleting);
        assert.match(kept, /kept the worker/);
        assert.doesNotMatch(kept, /flag|Paused|review/i);
        assert.ok(existsSync(worker));

        // Its kind removed, it keeps its note, which can still be edited; moved to another flag, then cleared.
        await kinds({ kind: "remove" });
        assert.deepEqual(await flagOf(c, key), { key: "blocked", note });
        await c.req("session.flag", { session: key, kind: "blocked", note: "merge" });
        assert.match((await c.reqRaw("session.replace_flag", { kind: "blocked", with: "gone" })).error, /no flag gone/);
        await c.req("session.replace_flag", { kind: "blocked", with: "monitoring" });
        assert.deepEqual(await flagOf(c, key), { key: "monitoring", kind: { name: "Monitoring", color: "blue", priority: "normal" }, note: "merge" });
        // A default turned off isn't offered.
        await kinds({ kind: "set", value: false }, "monitoring");
        assert.deepEqual((await offered()).map((f) => f.key), ["needs_decision", "needs_review", "on_hold"]);
        assert.deepEqual(await flagOf(c, key), { key: "monitoring", note: "merge" });
        await c.req("session.clear_flag", { session: key });
        assert.equal(await flagOf(c, key), undefined);
        c.close();
    },

    // The user flags a chat, not the session that runs it: its flag is in History with it and on its next session.
    async "a parent's chat keeps its flag when its worker is deleted and it runs again"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.defaults]\nruntime = "host"\n');
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const epic = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        await agentRequest(relay, token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: epic },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        const subject = { kind: "parent", project: await projectID(c, ctx.source), item: epic };
        const { chat } = await c.req("chat.open", { subject });
        const settled = async (text) => {
            await c.req("chat.send", { chat, message_id: text, text });
            for (let i = 0; i < 400; i++) {
                const { session } = await c.req("chat.open", { subject });
                assert.notEqual(session?.state, "failed", session?.message);
                if (session?.state === "live" && session.status === "idle") return session;
                await sleep(50);
            }
            assert.fail(`the chat never settled after ${text}`);
        };
        const first = await settled("hello");
        await c.req("session.flag", { session: first.key, kind: "on_hold", note: "after the review" });
        const check = await c.req("worker.delete_check", { path: first.workspace });
        assert.deepEqual([check.chat.flag.note, check.chat.fate], ["after the review", "history"], "named before it goes");
        await c.req("worker.delete", { path: first.workspace, seen: check.seen });
        const retired = async () => (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.find((e) => e.chat === chat);
        for (let i = 0; i < 200 && !(await retired()); i++) await sleep(50);
        assert.equal((await retired()).flag.note, "after the review");
        // A session of the user's is on the chat's file, as an extension can switch one there.
        const other = (await piSession(c, ctx.source)).key;
        const file = sql(ctx, `SELECT path FROM conversations WHERE chat = ${chat}`);
        c.close();
        await ctx.restart(() => sql(ctx, `UPDATE sessions SET conversation = (SELECT conversation FROM sessions WHERE id = ${first.key}) WHERE id = ${other}`), "SIGKILL");
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        const next = await settled("again");
        assert.notEqual(next.key, first.key);
        assert.equal(next.flag?.note, "after the review");
        // In History once more and deleted there, the chat leaves the file to the session that has it.
        const again = await c.req("worker.delete_check", { path: next.workspace });
        sql(ctx, "CREATE TRIGGER full BEFORE UPDATE ON chats BEGIN SELECT RAISE (ABORT, 'full'); END");
        await c.req("worker.delete", { path: next.workspace, seen: again.seen });
        const over = () => sql(ctx, "SELECT json_extract(deletion, '$.state.state') FROM clone_deletions");
        await eventually(() => over() === "not_cleared", "the chat can't be put away, and the deletion is over");
        assert.equal(await retired(), undefined);
        const shown = (await c.req("chat.open", { subject })).session;
        assert.equal(shown.state, "clear_failed", "the chat says so");
        assert.match(shown.message, /files are removed, but not everything of its sessions/);
        c.close();
        await ctx.restart(() => sql(ctx, "DROP TRIGGER full"));
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        await eventually(retired, "the chat isn't in History");
        assert.equal(over(), "");
        await c.req("chat.delete", { chat });
        assert.ok(existsSync(file), "the other session has it");
        c.close();
    },

    // The workflow tools record relations over the channel, from pi's process; each answer is what's stored.
    async "a session records and reads work relations"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { key, token, relay } = await piSession(c, ctx.source);
        const ask = (request) => agentRequest(relay, token, request);
        const local = join(ctx.source, ".piton/.local");
        const item = (n) => ({ id: `github:o/r#${n}`, reference: `#${n}`, title: `Item ${n}` });

        const epic = await ask({
            type: "workflow_entity_started",
            start: "new",
            directory: join(local, "epics/10-e"),
            owner: { kind: "tracked", item: item(10) },
            shape: { kind: "epic", branches: { base: "main", umbrella: "10-e", relation: "umbrella" } },
            workflow: { kind: "epic" },
        });
        assert.equal(epic.type, "relations", JSON.stringify(epic));
        assert.equal(epic.workflow_entity.directory, "epics/10-e");
        assert.deepEqual(epic.workflow_entity.sessions, [key]);
        assert.deepEqual([epic.workflow_entity.workflow, epic.workflow_entity.revision], [{ kind: "epic" }, 1]);
        // A write over a revision the tool didn't read changes nothing.
        const stale = await ask({ type: "workflow_entity_workflow", directory: join(local, "epics/10-e"), revision: 0, workflow: {} });
        assert.deepEqual(stale.refusal, { why: "stale_state", revision: 1 });
        const written = await ask({
            type: "workflow_entity_workflow",
            directory: join(local, "epics/10-e"),
            revision: 1,
            workflow: { kind: "epic", accepted: true },
        });
        assert.deepEqual([written.workflow_entity.workflow, written.workflow_entity.revision], [{ kind: "epic", accepted: true }, 2]);
        const planned = await ask({ type: "children_planned", parent: "github:o/r#10", children: [item(11)] });
        assert.deepEqual(planned.workflow_entity.children.map((child) => child.id), ["github:o/r#11"]);
        const task = await ask({
            type: "workflow_entity_started",
            start: "new",
            directory: join(local, "epics/10-e/tasks/11-t"),
            owner: { kind: "tracked", item: item(11) },
            shape: { kind: "task", branch: { name: "11-t", start: "10-e", target: "10-e" } },
            parent: "github:o/r#10",
            workflow: { kind: "feature" },
        });
        assert.equal(task.workflow_entity.parent.directory, "epics/10-e");
        const pull = await ask({
            type: "pull_request_recorded",
            directory: join(local, "epics/10-e/tasks/11-t"),
            repository: "o/r",
            number: 3,
            url: "https://github.com/o/r/pull/3",
            head: "11-t",
            target: "10-e",
        });
        assert.deepEqual(pull.workflow_entity.pull_requests.map((p) => p.number), [3]);
        const merged = await ask({ type: "pull_request_state", repository: "O/R", number: 3, state: "merged" });
        assert.equal(merged.pull_request.state.value, "merged");
        const stage = execFileSync("sqlite3", [
            join(ctx.dir, "state/piton.db"), "SELECT json_extract(stage, '$.stage') FROM workflow_entities WHERE tracker_item = 'github:o/r#11'",
        ], { encoding: "utf8" }).trim();
        assert.equal(stage, "shipped", "the whole Task's pull request merged");
        const read = await ask({ type: "relations", by: { kind: "directory", directory: join(local, "epics/10-e") } });
        assert.deepEqual(read.workflow_entity.children.map((child) => [child.id, child.directory]), [
            ["github:o/r#11", "epics/10-e/tasks/11-t"],
        ]);
        const listed = await ask({ type: "workflow_entities" });
        assert.deepEqual(listed.workflow_entities.map((e) => [e.directory, e.shape.kind, e.item]), [
            ["epics/10-e", "epic", "github:o/r#10"],
            ["epics/10-e/tasks/11-t", "task", "github:o/r#11"],
        ]);
        const forgotten = await ask({
            type: "pull_request_forgotten",
            directory: join(local, "epics/10-e/tasks/11-t"),
            repository: "o/r",
            number: 3,
        });
        assert.deepEqual(forgotten.workflow_entity.pull_requests, []);

        // Refusals name why; nothing changes.
        const outside = await ask({ type: "plan_published", directory: join(ctx.source, "src"), url: "https://p" });
        assert.equal(outside.type, "refused_relation");
        assert.equal(outside.refusal.why, "outside_shared");
        const invalid = await ask({ type: "relations", by: { kind: "tracker_item", item: "KID-5" } });
        assert.equal(invalid.type, "refused");
        assert.equal(invalid.why, "invalid");

        // A worker's base comes from the relations: #11 starts from the umbrella branch, which this remote doesn't have.
        const umbrella = await cli(ctx, ["worker", "create", "umbrella", "--item-id", "github:o/r#11", "--json"]);
        assert.equal(umbrella.json?.refusal?.kind, "fetch", umbrella.err);
        assert.match(umbrella.json.refusal.message, /10-e/);
        // A worker the daemon creates and deletes keeps its row in step.
        const created = await cli(ctx, ["worker", "create", "rel", "--item-id", "github:o/r#99", "--json"]);
        assert.equal(created.code, 0, created.err);
        const rows = () =>
            execFileSync("sqlite3", [join(ctx.dir, "state/piton.db"), "SELECT path, item, base FROM project_folders WHERE kind = 'clone' AND state = 'present'"], { encoding: "utf8" }).trim();
        assert.equal(rows(), `${created.json.worker.path}|github:o/r#99|${created.json.worker.base.branch}`);
        const deleted = await cli(ctx, ["worker", "delete", created.json.worker.path, "--json"]);
        assert.equal(deleted.code, 0, deleted.err);
        assert.equal(rows(), "");
        c.close();
    },

    // Until its workflow starts, a new session for an item is starting; a later run, or a session for none, says Working.
    async "a new session for an item is starting until its first run ends"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const create = async (name, item) => {
            const made = await cli(ctx, ["worker", "create", name, "--json"]);
            assert.equal(made.code, 0, made.err);
            const target = { kind: "new_session", project: ctx.source, checkout: { kind: "worker", name }, runtime: "host", ...(item ? { item } : {}) };
            return (await c.req("session.create", { target, text: "slow 60", title: name })).session.key;
        };
        /** What the list said of session `key` while its agent ran, then once it stopped. */
        const shown = async (key) => {
            const listed = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
            const until = async (status) => {
                for (let i = 0; i < 400 && (await listed()).status !== status; i++) await sleep(50);
                const entry = await listed();
                assert.equal(entry.status, status, JSON.stringify(entry));
                return entry.stage;
            };
            return [await until("working"), await until("idle")];
        };
        const forItem = await create("for-item", { id: "github:o/r#31", reference: "#31", title: "Task 31" });
        assert.deepEqual(await shown(forItem), ["starting", undefined]);
        await c.req("session.send", { session: forItem, message_id: "again", text: "slow 60" });
        assert.deepEqual(await shown(forItem), [undefined, undefined], "it started no workflow: Working");
        assert.deepEqual(await shown(await create("for-none")), [undefined, undefined]);
        c.close();
    },

    // The list shows the stage of a session's work: the steps move it, and after Ready only a run that changed the work puts it
    // back to Implementing (#793).
    async "a session's stage follows its work: a change after Ready is Implementing again, a question isn't"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const made = await cli(ctx, ["worker", "create", "task", "--json"]);
        assert.equal(made.code, 0, made.err);
        const worker = made.json.worker.path;
        const { key, token, relay } = await piSession(c, ctx.source, { worker: "task" });
        const listed = async () => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
        const stage = async (expected, why) => {
            for (let i = 0; i < 200 && (await listed()).stage !== expected; i++) await sleep(50);
            assert.equal((await listed()).stage, expected, why);
        };
        assert.equal((await listed()).stage, undefined, "on no workflow entity");
        const directory = join(ctx.source, ".piton/.local/tasks/local-t");
        // A local Task: no tracker item to find its session by.
        const started = await agentRequest(relay, token, {
            type: "workflow_entity_started",
            start: "new",
            directory,
            owner: { kind: "local", title: "Local" },
            shape: { kind: "task", branch: { name: "local-t", start: "main", target: "main" } },
            workflow: { kind: "feature" },
        });
        assert.equal(started.type, "relations", JSON.stringify(started));
        await stage("planning", "from its start");
        const move = (to) => agentRequest(relay, token, { type: "workflow_entity_stage", directory, to });
        await move({ stage: "implementing" });
        await stage("implementing");
        execFileSync("git", ["-C", worker, "switch", "-q", "-c", "local-t"], { stdio: "pipe" });
        writeFileSync(join(worker, "work.txt"), "one\n");
        await move({ stage: "ready" });
        await stage("ready", "reported, and the agent stopped");

        /** Sends `text`, and waits until its run started and settled. */
        let sent = 0;
        const run = async (text) => {
            const from = c.lines.length;
            await c.req("session.send", { session: key, message_id: `stage-${++sent}`, text });
            const statuses = () =>
                c.lines.slice(from).filter((l) => l.session === key && l.change?.op === "state").map((l) => l.change.state.status);
            await c.wait(() => statuses().includes("working") && statuses().at(-1) === "idle");
        };
        const asking = run("slow 20");
        await stage(undefined, "finished work has none while the agent runs");
        await asking;
        await stage("ready", "it only answered");
        await sleep(500);
        assert.equal((await listed()).stage, "ready", "and stays ready once its work was compared");
        await run(`bash echo two >> ${join(worker, "work.txt")}`);
        await stage("implementing", "it changed the work");
        await run("slow 5");
        await sleep(500);
        assert.equal((await listed()).stage, "implementing", "until the result is reported again");
        await move({ stage: "ready" });
        await stage("ready");
        // Reported while the user reviews the diff (a detached HEAD): read once the branch is back, so an edit still counts.
        const git = (...args) => execFileSync("git", ["-C", worker, ...args], { stdio: "pipe" });
        git("switch", "-q", "--detach");
        await move({ stage: "ready" });
        git("switch", "-q", "local-t");
        const content = () =>
            execFileSync("sqlite3", [
                join(ctx.dir, "state/piton.db"), "SELECT json_extract(stage, '$.content.kind') FROM workflow_entities",
            ], { encoding: "utf8" }).trim();
        assert.equal(content(), "unread");
        await run("slow 5");
        // The edit below must come after it's recorded, or it would be taken as reported.
        for (let i = 0; i < 200 && content() !== "recorded"; i++) await sleep(50);
        assert.equal(content(), "recorded", "read when a run settles on the branch");
        await stage("ready");
        await run(`bash echo three >> ${join(worker, "work.txt")}`);
        await stage("implementing", "the edit after it");
        await move({ stage: "canceled" });
        await stage("canceled");
        assert.equal((await move({ stage: "ready" })).refusal.why, "finished");
        await move({ stage: "implementing" });
        await move({ stage: "shipped" });
        await stage("shipped");

        // A follow-up Task in the same session: the card is about it from its start, whatever the first one's steps still say.
        const followUp = join(ctx.source, ".piton/.local/tasks/local-u");
        await agentRequest(relay, token, {
            type: "workflow_entity_started",
            start: "new",
            directory: followUp,
            owner: { kind: "local", title: "Follow-up" },
            shape: { kind: "task", branch: { name: "local-u", start: "main", target: "main" } },
            workflow: { kind: "feature" },
        });
        await stage("planning", "the follow-up's");
        await move({ stage: "canceled" });
        await sleep(300);
        assert.equal((await listed()).stage, "planning", "the first Task's step isn't the follow-up's");
        await agentRequest(relay, token, { type: "workflow_entity_stage", directory: followUp, to: { stage: "shipped" } });
        await stage("shipped", "the follow-up shipped");
        c.close();
    },

    // A parent's worker takes its children's with it; one that can't go ends the deletion, and the parent's says which.
    async "a parent's deletion that fails at a child's worker names it and keeps both"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        let c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const epic = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        const child = { id: "github:o/r#11", reference: "#11", title: "Task 11" };
        await agentRequest(relay, token, {
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: epic },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        await agentRequest(relay, token, { type: "children_planned", parent: epic.id, children: [child] });
        const create = async (name, item) => {
            const made = await cli(ctx, ["worker", "create", name, "--item-id", item.id, "--json"]);
            assert.equal(made.code, 0, made.err);
            return made.json.worker.path;
        };
        const task = { path: await create("task", child) };
        task.key = (await piSession(c, ctx.source, { worker: "task" })).key;
        // The Epic's worker runs its chat.
        const parent = { path: await create("epic", epic) };
        const { chat } = await c.req("chat.open", { subject: { kind: "parent", project: await projectID(c, ctx.source), item: epic } });
        await c.req("chat.send", { chat, message_id: "m1", text: "hi" });
        const chatSession = async () => (await c.req("sessions.list")).chats.find((entry) => entry.chat === chat)?.session;
        for (let i = 0; i < 200 && (await chatSession())?.state !== "live"; i++) await sleep(50);
        assert.equal((await chatSession()).workspace, parent.path);
        const container = join(ctx.dir, "repo.workers");
        chmodSync(container, 0o555);
        const failed = await cli(ctx, ["worker", "delete", parent.path, "--with-children", "--json"]);
        chmodSync(container, 0o755);
        assert.equal(failed.json?.refusal?.kind, "failed", failed.out + failed.err);
        assert.match(failed.json.refusal.message, /child worker task wasn't deleted/);
        const states = async () => {
            const { sessions } = await c.req("sessions.list");
            return [sessions.find((s) => s.key === task.key)?.state, (await chatSession())?.state];
        };
        assert.deepEqual(await states(), ["stopped", "delete_failed"]);
        assert.equal((await chatSession()).unread, true, "told in the parent's chat");
        assert.ok(existsSync(task.path) && existsSync(parent.path));
        // Work and flags in both are refused together, so --force answers for nothing that wasn't shown.
        for (const path of [task.path, parent.path]) writeFileSync(join(path, `left-in-${basename(path)}`), "");
        await c.req("session.flag", { session: task.key, kind: "on_hold", note: "merge it" });
        const left = (await cli(ctx, ["worker", "delete", parent.path, "--with-children", "--json"])).json.refusal;
        const lines = left.lines.join("\n");
        assert.match(lines, /In worker task:[^]*left-in-task[^]*In worker epic:[^]*left-in-epic/);
        assert.match(left.flagged.join(), /: On Hold: merge it$/);
        // Deleted again, the Epic's files can't all be removed: the child leaves with its own, the chat stays and says so.
        const stuck = join(parent.path, "apps/.build/stuck");
        mkdirSync(stuck, { recursive: true });
        writeFileSync(join(stuck, "file"), "x");
        chmodSync(stuck, 0o555);
        const deleted = await cli(ctx, ["worker", "delete", parent.path, "--with-children", "--force", "--json"]);
        assert.equal(deleted.code, 0, deleted.err);
        const settled = async (expected) => {
            for (let i = 0; i < 200 && JSON.stringify(await states()) !== JSON.stringify(expected); i++) await sleep(50);
            assert.deepEqual(await states(), expected);
        };
        await settled([undefined, "clear_failed"]);
        assert.equal((await c.reqRaw("chat.send", { chat, message_id: "m2", text: "hi" })).ok, false);
        const aside = join(container, ".deleted");
        chmodSync(join(aside, readdirSync(aside).find((d) => d.startsWith("epic-")), "apps/.build/stuck"), 0o755);
        await c.req("worker.clear", { path: parent.path });
        await settled([undefined, undefined]);
        const inHistory = async () =>
            (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.some((s) => s.kind === "chat" && s.chat === chat);
        assert.ok(await inHistory(), "the chat is in History");

        // Listed again, its session gone since (as a discarded first run's is): it still goes with its worker.
        await c.req("chat.restore", { chat });
        const again = await create("epic", epic);
        c.close();
        const db = join(ctx.dir, "state/piton.db");
        await ctx.restart(() =>
            execFileSync("sqlite3", [
                db,
                `DELETE FROM conversations WHERE session = (SELECT session FROM chats WHERE id = ${chat});
                 DELETE FROM sessions WHERE id = (SELECT session FROM chats WHERE id = ${chat})`,
            ]),
        );
        c = viewClient(join(ctx.dir, "state/piton.sock"));
        assert.equal(await inHistory(), false);
        assert.equal((await cli(ctx, ["worker", "delete", again, "--with-children"])).code, 0);
        for (let i = 0; i < 200 && !(await inHistory()); i++) await sleep(50);
        assert.ok(await inHistory(), "a chat with no session left stays listed");
        c.close();
    },

    // A session for a parent's child is in the parent's group from the first list that has it: it never starts loose.
    async "a parent's child's new session is in the parent's group from its first list"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants), "--repository", String(trusted.json.repository)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const { token, relay } = await piSession(c, ctx.source);
        const ask = (request) => agentRequest(relay, token, request);
        const epic = { id: "github:o/r#10", reference: "#10", title: "Epic 10" };
        const started = await ask({
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: epic },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        assert.equal(started.type, "relations", JSON.stringify(started));
        const planned = await ask({ type: "children_planned", parent: epic.id, children: [{ id: "github:o/r#11", reference: "#11", title: "Task 11" }] });
        assert.equal(planned.type, "relations", JSON.stringify(planned));
        await c.req("sessions.subscribe");
        // Named by its ID alone, the item starts a session of its own without asking a tracker for its kind.
        const from = c.lines.length;
        const created = await c.req("session.create", {
            target: { kind: "new_session", project: ctx.source, checkout: { kind: "new_worker" }, runtime: "host", item: { id: "github:o/r#11", title: "Task 11" } },
            text: "hi",
            title: "Task 11",
        });
        const key = created.session.key;
        // The first list line since the request that has the session, whether it came before the reply or after.
        const first = await c.wait((m) => c.lines.indexOf(m) >= from && m.type === "sessions" && m.sessions.some((s) => s.key === key));
        const holds = (group) =>
            group.children.some((child) => (child.kind === "session" ? child.session === key : holds(child.group)));
        const group = first.groups.find((g) => g.parent.id === epic.id);
        assert.ok(group && holds(group), `not in the Epic's group: ${JSON.stringify(first.groups)}`);
        c.close();
    },
}, runWorker);
