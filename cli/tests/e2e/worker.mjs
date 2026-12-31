// End-to-end tests of `piton worker` and worker-aware sandbox resolution, through the daemon.
// Usage (in cli/): cargo build && node tests/e2e/worker.mjs, or `mise run cli:test:sockets`.
//
// The sandboxed launch is checked here through `piton sandbox show|why`, the daemon's own resolver. Launching it, and
// what runs in the source's sandbox, need the host: worker-host.mjs.
import { execFileSync } from "node:child_process";
import {
    chmodSync,
    writeFileSync,
    readFileSync,
    readdirSync,
    renameSync,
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
import { newSession } from "./config.mjs";
import { said } from "./questions.mjs";
import { agentRequest, cli, git, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

/// A folder as a saved deletion names it.
const folderId = (path) => {
    const { dev, ino } = lstatSync(path);
    return { device: dev, inode: ino };
};

await runCases({
    async "create, resolve its sandbox from the source's settings, delete"(ctx) {
        // The source's committed grant applies only once the user trusts the source; its workers share the decision.
        const needsTrust = await cli(ctx, ["start", ctx.source, "--prompt", "hi"]);
        assert.equal(needsTrust.code, 1);
        assert.match(needsTrust.err, /needs your trust before a launch/);
        const untrusted = JSON.parse((await cli(ctx, ["sandbox", "show"])).out);
        assert.ok(untrusted.untrusted.some((g) => g.includes("/source-grant")), "left out until trusted");
        // A decision for grants other than the repository's now is refused, naming the change (exit 4).
        const stale = await cli(ctx, ["trust", "allow", "--grants", "[]"]);
        assert.equal(stale.code, 4, stale.err);
        assert.match(stale.err, /changed since they were shown/);
        const status = await cli(ctx, ["trust", "status", "--json"]);
        assert.equal(status.json.trust.state, "needed");
        const allowed = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        const draft = await cli(ctx, ["start", worker, "--draft", "--prompt", "here"]);
        assert.equal(draft.code, 0, draft.err);
        const saved = (await c.req("sessions.list")).drafts[0];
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        const left = {
            worker: three.path,
            folder: folderId(three.path),
            source: ctx.source,
            name: "three",
            item: null,
            aside: join(container, ".deleted/three-1"),
            asked: three.path,
            position: 0,
            force: true,
            sessions: "archive",
            state: { state: "deleting" },
        };
        c.close();
        const logged = readFileSync(ctx.log, "utf8").length;
        await ctx.restart(() =>
            execFileSync("sqlite3", [
                join(ctx.dir, "state/piton.db"),
                `INSERT INTO worker_deletions VALUES ('${left.aside}', '${JSON.stringify(left)}')`,
            ]),
        );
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        const going = {
            worker: four.path,
            source: ctx.source,
            name: "four",
            item: null,
            aside,
            asked: four.path,
            position: 0,
            force: true,
            sessions: "archive",
            state: { state: "clearing" },
        };
        c.close();
        await ctx.restart(() => {
            mkdirSync(deleted, { recursive: true });
            renameSync(four.path, aside);
            execFileSync("sqlite3", [
                join(ctx.dir, "state/piton.db"),
                `INSERT INTO worker_deletions VALUES ('${aside}', '${JSON.stringify(going)}')`,
            ]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        assert.ok((await c.req("sessions.list")).drafts.some((d) => d.key === "kept"));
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
        await ctx.restart(() => db(`UPDATE sessions SET conversation = (SELECT conversation FROM sessions WHERE id = ${first.key}) WHERE id = ${fourth.key}`));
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        const left = {
            worker: path,
            folder: folderId(path),
            source: ctx.source,
            name: "fix",
            item: null,
            aside,
            asked: path,
            position: 0,
            force: false,
            sessions: "delete",
            listed: [key],
            state: { state: "deleting" },
        };
        const save = (deletion) =>
            execFileSync("sqlite3", [
                join(ctx.dir, "state/piton.db"),
                `INSERT INTO worker_deletions VALUES ('${deletion.aside}', '${JSON.stringify(deletion)}')`,
            ]);
        const elsewhere = join(ctx.dir, "elsewhere");
        const mine = join(ctx.dir, "mine");
        c.close();
        await ctx.restart(() => {
            renameSync(path, elsewhere);
            mkdirSync(mine);
            git(mine, "init", "-q");
            writeFileSync(join(mine, "file"), "x");
            symlinkSync(mine, path);
            save(left);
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
            save({ ...left, state: { state: "clearing" } });
        });
        c = viewClient(socket);
        await until(async () => (await entry())?.state === "clear_failed", "no failure");
        assert.match((await entry()).message, /another folder/);
        assert.ok(existsSync(join(aside, "file")));
        c.close();
    },

    // A flag is the user's: the same on every device until they clear it, following its kind in the host file, and named to
    // them before the session leaves the list with its worker.
    async "a flag stays until the user clears it, and no worker goes with a flagged session unasked"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[sessions.defaults]\nruntime = "host"\n');
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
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
        const scope = { kind: "parent", project: await projectID(c, ctx.source), item: epic };
        const { chat } = await c.req("chat.open", { scope });
        const settled = async (text) => {
            await c.req("chat.send", { chat, message_id: text, text });
            for (let i = 0; i < 400; i++) {
                const { session } = await c.req("chat.open", { scope });
                assert.notEqual(session?.state, "failed", session?.message);
                if (session?.state === "live" && session.status === "idle") return session;
                await sleep(50);
            }
            assert.fail(`the chat never settled after ${text}`);
        };
        const first = await settled("hello");
        await c.req("session.flag", { session: first.key, kind: "on_hold", note: "after the review" });
        const check = await c.req("worker.delete_check", { path: first.workspace });
        assert.equal(check.chat.flag.note, "after the review", "named before it goes");
        await c.req("worker.delete", { path: first.workspace, seen: check.seen });
        const retired = async () => (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions.find((e) => e.chat === chat);
        for (let i = 0; i < 200 && !(await retired()); i++) await sleep(50);
        assert.equal((await retired()).flag.note, "after the review");
        const next = await settled("again");
        assert.notEqual(next.key, first.key);
        assert.equal(next.flag?.note, "after the review");
        c.close();
    },

    // The workflow tools record relations over the channel, from pi's process; each answer is what's stored.
    async "a session records and reads work relations"(ctx) {
        const trusted = await cli(ctx, ["trust", "status", "--json"]);
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
        const { chat } = await c.req("chat.open", { scope: { kind: "parent", project: await projectID(c, ctx.source), item: epic } });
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
        await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(trusted.json.trust.grants)]);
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
