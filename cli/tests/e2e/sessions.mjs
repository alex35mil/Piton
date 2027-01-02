// End-to-end tests of what's kept of a session: the pi files it was on, two sessions on one file, what a restart finds in
// every state, who may retry a failed start, its folder, and its number.
// Usage (in cli/): cargo build && node tests/e2e/sessions.mjs, or `mise run cli:test:sockets`.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { boxDraft, configHome, liveSession, newSession, piton, pitonArgs, plainOf, projectID } from "./config.mjs";
import { agentRequest, cli, git, pausedCheckout, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const connect = (ctx) => viewClient(join(ctx.dir, "state/piton.sock"));
/// The rows `query` gives, each its columns joined with `|`.
const rows = (ctx, query) => {
    const db = join(ctx.dir, "state/piton.db");
    return execFileSync("sqlite3", ["-cmd", ".timeout 5000", db, query]).toString().trim().split("\n").filter(Boolean);
};
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        const hit = await check();
        if (hit) return hit;
        await sleep(50);
    }
    assert.fail(what);
};
const trust = async (ctx) => {
    const status = await cli(ctx, ["trust", "status", "--json"]);
    await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants), "--repository", String(status.json.repository)]);
};
const create = async (ctx, name) => {
    const made = await cli(ctx, ["worker", "create", name, "--json"]);
    assert.equal(made.code, 0, made.err);
    return made.json.worker.path;
};
const entry = async (c, key) => (await c.req("sessions.list")).sessions.find((s) => s.key === key);
/// Waits until session `key` runs and has nothing to do.
const settled = async (c, key) => {
    let last;
    await until(async () => (last = await entry(c, key))?.status === "idle", "").catch(() => assert.fail(`not idle: ${JSON.stringify(last)}`));
};
const history = async (ctx, c) => (await c.req("project.sessions", { project: await projectID(c, ctx.source) })).sessions;
/// The project's own settings, in its local file: sessions run on the host, and agents start them without asking.
const settings = (ctx) => {
    writeFileSync(join(ctx.source, ".git/info/exclude"), "/.piton/*.local.*\n");
    const text = '[sessions.permissions]\nstart_session = "allow"\n[sessions.defaults]\nruntime = "host"\n';
    writeFileSync(join(ctx.source, ".piton/config.local.toml"), text);
};
/// An idle session with a conversation in `checkout`.
const idle = async (ctx, c, title, checkout) => {
    const session = await liveSession(c, ctx.source, { title, checkout, prompt: `hello from ${title}` });
    assert.equal(session.state, "live", JSON.stringify(session));
    await settled(c, session.key);
    return session.key;
};
const stop = async (c, key) => {
    await c.req("session.stop", { session: key });
    await until(async () => (await entry(c, key)).state === "stopped", "it didn't stop");
};
const resume = async (c, key) => {
    await c.req("session.resume", { session: key });
    await settled(c, key);
};
const piFile = async (c, key) => (await entry(c, key)).pi_file;
/// What session `key`'s start came to, with the daemon's real limits: up to two minutes.
const startsWithin = async (c, key) => {
    for (let i = 0; i < 600; i++) {
        const now = await entry(c, key);
        if (now.state !== "creating") return now;
        await sleep(200);
    }
    assert.fail("it's still starting");
};
/// The project's own extension, which does what `body` says as pi loads it.
const loads = (ctx, body) => {
    mkdirSync(join(ctx.source, ".pi/extensions"), { recursive: true });
    writeFileSync(join(ctx.source, ".pi/extensions/loads.ts"), body);
};
/// Code that waits as many seconds as `file` says, if it's there.
const waitsFor = (file) =>
    `if (existsSync(${JSON.stringify(file)})) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1000 * Number(readFileSync(${JSON.stringify(file)}, "utf8")));\n`;
let sent = 0;
/// Has session `key`'s pi switch to `file` from inside. A rename then has the daemon read pi's state, as anything a client
/// does would sooner or later.
const switchInside = async (c, key, file) => {
    await c.req("session.send", { session: key, message_id: `s${++sent}`, text: `/faux-switch ${file}` });
    await until(async () => {
        await c.req("session.rename", { session: key, title: "Switched" });
        await sleep(100);
        return (await piFile(c, key)) === file;
    }, "it didn't switch");
};

await runCases({
    async "the day's backup goes to the chosen folder, says when it can't, and brings back what was lost"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const key = await idle(ctx, c, "Kept");
        const png = Buffer.from("a picture").toString("base64");
        const target = { kind: "session", session: key };
        await c.req("draft.attach", { draft: "kept", image: "i1", target, mime_type: "image/png", data: png, at: 1 });
        await c.req("draft.save", { draft: "kept", target, text: "not sent yet", at: 2 });
        const project = await projectID(c, ctx.source);
        const state = join(ctx.dir, "state");
        const content = "a".repeat(64);
        const write = (at, text) => {
            mkdirSync(join(state, at, ".."), { recursive: true });
            writeFileSync(join(state, at), text);
        };
        write(`work-files/${content}`, "an item's file");
        const remember = async (client, subject, text) => {
            const { chat } = await client.req("chat.open", { subject });
            if (text) await client.req("chat.memory_change", { chat, change: { kind: "add", text } });
            return (await client.req("chat.memory", { chat })).entries.map((e) => e.text);
        };
        assert.deepEqual(await remember(c, { kind: "project", project }, "Keyboard first"), ["Keyboard first"]);
        rows(ctx, `INSERT INTO items (id, project, number, kind, title, state, rank, created_at, updated_at) VALUES (1, ${project}, 7, 'task', 'Fix', 'in_progress', 'n', 1, 1);
            INSERT INTO attempts (id, item, project, number, stage, started_at) VALUES (1, 1, ${project}, 1, 'planning', 1);
            INSERT INTO item_files (item, project, attempt, path, content, size, at) VALUES (1, ${project}, 1, 'a.png', '${content}', 14, 1)`);

        const file = join(configHome(ctx.dir), "config.host.toml");
        const plain = readFileSync(file, "utf8");
        const choose = (folder) => writeFileSync(file, `${plain}\n[backups]\nfolder = ${JSON.stringify(folder)}\n`);
        const problem = async () => (await c.req("daemon.state")).state.backup_problem;
        assert.equal(await problem(), null);
        choose(join(ctx.dir, "not connected"));
        await until(async () => /not connected failed: the folder isn't there/.test(await problem()), "the missing folder isn't said");
        assert.ok(!existsSync(join(ctx.dir, "not connected")));
        const disk = join(ctx.dir, "disk");
        mkdirSync(disk);
        choose(disk);
        await until(async () => (await problem()) === null, "the problem stays");
        const [host] = readdirSync(join(disk, "piton-backups"));
        assert.equal(host, (await c.req("daemon.state")).state.host_id);
        const [day] = readdirSync(join(disk, "piton-backups", host));
        const copy = join(disk, "piton-backups", host, day);

        // Nobody can tell what's on a disk that's away, but for the last copy Piton saw there.
        renameSync(disk, join(ctx.dir, "unplugged"));
        choose(join(ctx.dir, "another"));
        await until(async () => /another failed: the folder isn't there$/.test(await problem()), "what nobody can tell is said");
        choose(disk);
        await until(async () => (await problem())?.endsWith(`isn't there. The last one there is from ${day}`), "the last copy isn't named");
        renameSync(join(ctx.dir, "unplugged"), disk);

        // As docs/daemon.md says: what came after the copy is gone, and what was lost is back, the database too.
        await remember(c, { kind: "project", project }, "Since the copy");
        await remember(c, { kind: "app" }, "Of another chat since");
        c.close();
        rmSync(join(state, "attachments"), { recursive: true });
        await ctx.restart(() => {
            for (const end of ["", "-wal", "-shm"]) rmSync(join(state, `piton.db${end}`), { force: true });
            execFileSync(piton, pitonArgs(ctx.dir, ["state", "import", join(copy, "piton.db"), "--force"]), { env: ctx.env });
            const steps = `cd "$state"
                before=before-restore-$(date +%s) && mkdir $before
                mv attachments chats previews work-files $before/
                cp -R "$copy"/{attachments,chats,previews,work-files} .`;
            execFileSync("/bin/zsh", ["-fc", steps], { env: { copy, state }, stdio: "ignore" });
        });
        const again = connect(ctx);
        assert.equal((await again.req("daemon.state")).state.host_id, host);
        const session = await entry(again, key);
        assert.equal(session.title, "Kept");
        const draft = await boxDraft(again, key);
        assert.equal(plainOf(draft.text), "not sent yet");
        assert.equal((await again.req("draft.image", { draft: draft.key, image: "i1" })).data, png);
        assert.deepEqual(rows(ctx, "SELECT path FROM item_files"), ["a.png"]);
        assert.equal(readFileSync(join(state, "work-files", content), "utf8"), "an item's file");
        assert.deepEqual(await remember(again, { kind: "project", project }), ["Keyboard first"]);
        assert.deepEqual(await remember(again, { kind: "app" }), []);
        // It goes on, with the conversation in pi's folder.
        await settled(again, key);
        again.close();
    },

    // The launch step's limit is 60 s. These two take about a minute, beside the others.
    async "a resume with a slow environment still gives pi its time to load"(ctx) {
        const slow = join(ctx.dir, "slow");
        loads(ctx, `import { existsSync, readFileSync } from "node:fs";\n${waitsFor(slow)}export default () => {};\n`);
        await trust(ctx);
        // A stand-in for mise that takes 50 s.
        const tool = join(ctx.dir, "mise");
        writeFileSync(tool, `#!/bin/sh\n[ -e ${slow} ] && sleep 50\necho '{}'\n`, { mode: 0o755 });
        const file = join(configHome(ctx.dir), "config.host.toml");
        await ctx.restart(() => {
            const text = readFileSync(file, "utf8");
            const on = text.replace(/(\[integrations\.mise\]\n)enabled = false/, `$1enabled = true\ncommand = ${JSON.stringify([tool])}`);
            assert.notEqual(on, text);
            writeFileSync(file, on);
        });
        const c = connect(ctx);
        const key = await idle(ctx, c, "Slow");
        await stop(c, key);
        writeFileSync(slow, "15");
        const since = Date.now();
        await c.req("session.resume", { session: key });
        const resumed = await startsWithin(c, key);
        assert.equal(resumed.state, "live", JSON.stringify(resumed));
        assert.ok(Date.now() - since > 62_000, "it wasn't slow");
        c.close();
    },

    async "a first run tried again on the file its pi saved may load as long as its prompt may take"(ctx) {
        const [dies, slow] = ["dies", "slow"].map((name) => join(ctx.dir, name));
        loads(
            ctx,
            `import { existsSync, readFileSync } from "node:fs";\n${waitsFor(slow)}export default (pi) => pi.on("input", () => { if (existsSync(${JSON.stringify(dies)})) process.exit(1); });\n`,
        );
        await trust(ctx);
        writeFileSync(dies, "");
        const c = connect(ctx);
        const { key } = (await c.req("session.create", { target: newSession(ctx.source), text: "hi", title: "Again" })).session;
        const failed = await startsWithin(c, key);
        assert.equal(failed.state, "failed", JSON.stringify(failed));
        assert.equal(rows(ctx, `SELECT path FROM conversations WHERE session = ${key}`).length, 1, "its pi had named a file");
        rmSync(dies);
        writeFileSync(slow, "25");
        const since = Date.now();
        await c.req("session.retry", { session: key });
        const again = await startsWithin(c, key);
        assert.equal(again.state, "live", JSON.stringify(again));
        assert.ok(Date.now() - since > 24_000, "it wasn't slow");
        c.close();
    },

    async "a file a session left is History's: resumed as a session of its own, or deleted"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        const [one, other] = [await idle(ctx, c, "One"), await idle(ctx, c, "Other")];
        const [first, second] = [await piFile(c, one), await piFile(c, other)];
        await stop(c, other);
        await switchInside(c, one, second);
        const left = async () => (await history(ctx, c)).filter((s) => s.kind === "file").map((s) => s.file);
        assert.deepEqual(await left(), [first]);
        c.close();
        await ctx.restart();
        c = connect(ctx);
        assert.deepEqual(await left(), [first], "after a restart too");
        // Search finds what was said in it, as a file no session has.
        const found = async () => (await c.req("sessions.search", { query: "hello from One" })).results.map((r) => r.place.file);
        await until(async () => (await found()).includes(first), "search doesn't find it");
        const project = await projectID(c, ctx.source);
        // Its pi runs in the sandbox, which can't start inside another one: the session has the file either way.
        const { session: adopted } = await c.req("session.resume", { project, file: first });
        assert.ok(![one, other].includes(adopted.key), "a session of its own");
        await until(async () => (await entry(c, adopted.key)).state !== "creating", "it's still starting");
        assert.deepEqual(await left(), []);
        assert.equal((await c.reqRaw("session.delete", { project, file: first })).ok, false, "a session has it");
        // One that's left is deleted from there.
        const third = await idle(ctx, c, "Third");
        const thirds = await piFile(c, third);
        await stop(c, one);
        await switchInside(c, third, second);
        assert.deepEqual(await left(), [thirds]);
        await c.req("session.delete", { project, file: thirds });
        assert.deepEqual([await left(), existsSync(thirds), existsSync(second)], [[], false, true]);
        c.close();
    },

    // An extension can switch pi to a file another session has: what's kept of both has to survive.
    async "two sessions on one file both keep it, over a restart, and only one resumes at a time"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        const [one, two] = [await idle(ctx, c, "One"), await idle(ctx, c, "Two")];
        const file = await piFile(c, one);
        await stop(c, one);
        await switchInside(c, two, file);
        const refused = async () => {
            const reply = await c.reqRaw("session.resume", { session: one });
            assert.equal(reply.ok, false);
            assert.match(reply.error, /has this conversation open/);
        };
        await refused();
        c.close();
        await ctx.restart();
        c = connect(ctx);
        await settled(c, two);
        assert.equal((await entry(c, one)).state, "stopped");
        assert.equal(await piFile(c, two), file);
        await refused();
        await stop(c, two);
        await resume(c, one);
        assert.equal(await piFile(c, one), file);
        c.close();
    },

    async "a restart finds a live, stopped, failed, waiting, and archived session as each was"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        for (const name of ["work", "gone"]) await create(ctx, name);
        const live = await idle(ctx, c, "Live", { worker: "work" });
        const stopped = await idle(ctx, c, "Stopped");
        await stop(c, stopped);
        const archived = await idle(ctx, c, "Archived", { worker: "gone" });
        assert.equal((await cli(ctx, ["worker", "delete", join(`${ctx.source}.workers`, "gone"), "--json"])).code, 0);
        await until(async () => (await entry(c, archived)) === undefined, "it wasn't archived");
        const gates = { plan: true, submit: true, ship: false };
        const start = async (title, checkout, choice) => {
            const target = { kind: "new_session", project: ctx.source, checkout, runtime: "host", choice, gates };
            return (await c.req("session.create", { target, text: `the prompt of ${title}`, title })).session.key;
        };
        const failed = await start("Failed", { kind: "source" }, { model: "nowhere/none", reviewers: [{ kind: "follow" }] });
        await until(async () => (await entry(c, failed)).state === "failed", "it didn't fail");
        // Its checkout waits, so the restart interrupts it.
        const checkout = pausedCheckout(ctx);
        const waiting = await start("Waiting", { kind: "new_worker" }, { thinking: "low", reviewers: [{ kind: "follow" }] });
        await until(async () => checkout.reached(), "it didn't get to its checkout");
        assert.equal((await entry(c, waiting)).step, "worker");
        const file = await piFile(c, live);
        const kept = () => Promise.all([stopped, failed].map((key) => entry(c, key)));
        const before = await kept();
        c.close();
        await ctx.restart(undefined, "SIGKILL");
        c = connect(ctx);
        const after = await kept();
        assert.deepEqual(after, before);
        assert.equal(plainOf((await boxDraft(c, failed)).text), "the prompt of Failed");
        await settled(c, live);
        assert.deepEqual([await piFile(c, live), basename((await entry(c, live)).workspace)], [file, "work"]);
        const cut = await entry(c, waiting);
        assert.deepEqual([cut.state, cut.step, cut.error.kind], ["failed", "worker", "interrupted"], JSON.stringify(cut));
        assert.deepEqual([cut.checkout, cut.workspace, cut.choice.thinking], [{ kind: "new_worker" }, undefined, "low"]);
        assert.deepEqual([cut.gates, plainOf((await boxDraft(c, waiting)).text)], [gates, "the prompt of Waiting"]);
        checkout.release();
        const past = (await history(ctx, c)).map((s) => [s.kind, s.key, s.worker]);
        assert.deepEqual(past.sort(), [["archived", archived, "gone"], ["session", stopped, undefined]]);
        // Discarded and deleted, they're gone for good.
        for (const key of [waiting, failed]) await c.req("session.discard", { session: key });
        for (const key of [stopped, archived]) await c.req("session.delete", { session: key });
        c.close();
        await ctx.restart();
        c = connect(ctx);
        assert.deepEqual((await c.req("sessions.list")).sessions.map((s) => s.key), [live]);
        assert.deepEqual(await history(ctx, c), []);
        c.close();
    },

    async "only the session that started another retries its failed start, after a restart too, and nobody once it's gone"(ctx) {
        settings(ctx);
        await trust(ctx);
        let c = connect(ctx);
        const live = (key) => until(async () => (await entry(c, key)).state === "live", "it didn't resume");
        /// Requests as session `key`'s pi, whose channel is a new one since it resumed. The starter is never idle: its pi has
        /// no extension here to take the news of the failed start.
        const asPi = async (key) => {
            await c.req("session.send", { session: key, message_id: `env${++sent}`, text: "env" });
            const channel = await until(async () => {
                const { items } = await c.req("conversation.history", { session: key, before: Number.MAX_SAFE_INTEGER, limit: 50 });
                const tool = items.findLast((i) => i.type === "tool" && i.status === "done");
                if (!tool) return undefined;
                const output = await c.req("session.tool_output", { session: key, call_id: tool.call_id });
                const said = JSON.parse(output.content[0].text);
                return existsSync(said.relay) ? said : undefined;
            }, "it said nothing");
            return (request) => agentRequest(channel.relay, channel.token, request);
        };
        const { key: starter, token, relay } = await piSession(c, ctx.source);
        const { key: stranger } = await piSession(c, ctx.source);
        renameSync(join(ctx.dir, "origin.git"), join(ctx.dir, "away.git"));
        const started = await agentRequest(relay, token, { type: "session_start", work: { kind: "prompt", text: "hello", title: "Child" } });
        assert.equal(started.type, "session_started", JSON.stringify(started));
        const child = started.started.session.key;
        await until(async () => (await entry(c, child)).state === "failed", "it didn't fail");
        c.close();
        await ctx.restart();
        c = connect(ctx);
        for (const key of [starter, stranger]) await live(key);
        assert.deepEqual((await entry(c, child)).started_by, { kind: "session", session: starter });
        const retry = { type: "session_retry", session: child };
        const other = await (await asPi(stranger))(retry);
        assert.equal(other.refusal?.kind, "not_yours", JSON.stringify(other));
        assert.deepEqual(await (await asPi(starter))(retry), { type: "session_retried" });
        await until(async () => (await entry(c, child)).state === "failed", "it didn't fail again");
        await stop(c, starter);
        await c.req("session.delete", { session: starter });
        c.close();
        await ctx.restart();
        c = connect(ctx);
        await live(stranger);
        assert.deepEqual((await entry(c, child)).started_by, { kind: "session", session: starter }, "its number stays");
        const late = await (await asPi(stranger))(retry);
        assert.equal(late.refusal?.kind, "not_yours", JSON.stringify(late));
        c.close();
    },

    // From here on, what the database keeps since sessions and conversations have rows of their own.
    async "each pi file is a conversation of the session that has it"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const [one, two] = [await idle(ctx, c, "One"), await idle(ctx, c, "Two")];
        const [first, second] = [await piFile(c, one), await piFile(c, two)];
        await stop(c, one);
        await switchInside(c, two, first);
        const kept = (file) => rows(ctx, `SELECT session, position, ended_at IS NULL FROM conversations WHERE path = '${file}'`);
        assert.deepEqual([kept(first), kept(second)], [[`${one}|0|1`], [`${two}|0|0`]]);
        await c.req("session.delete", { project: await projectID(c, ctx.source), file: second });
        assert.deepEqual(rows(ctx, "SELECT c.path, m.role FROM conversations c JOIN machines m ON m.id = c.machine"), [`${first}|host`]);
        c.close();
    },

    // Nothing starts a subagent yet (#1135), so the rows are put there by hand.
    async "a subagent is stopped once its session's pi ends, and at the daemon's start"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const [one, two] = [await idle(ctx, c, "One"), await idle(ctx, c, "Two")];
        const runs = (session) =>
            rows(ctx, `INSERT INTO subagents (session, kind, provider, model, state, started_at) VALUES (${session}, 'review', 'p', 'm', 'running', 1)`);
        const states = () => rows(ctx, "SELECT session, state, ended_at IS NULL FROM subagents ORDER BY id");
        runs(one);
        runs(two);
        await stop(c, one);
        await until(() => states()[0] === `${one}|stopped|0`, `still ${states()}`);
        assert.equal(states()[1], `${two}|running|1`, "another session's goes on");
        c.close();
        // One left by a daemon that ended without saying so.
        await ctx.restart(() => runs(one));
        assert.deepEqual(states(), [`${one}|stopped|0`, `${two}|stopped|0`, `${one}|stopped|0`]);
    },

    async "a left file deleted from History goes from the database too when pi's folder is a link"(ctx) {
        const folder = join(ctx.dir, "agent/sessions");
        mkdirSync(join(ctx.dir, "elsewhere"));
        symlinkSync(join(ctx.dir, "elsewhere"), folder);
        await trust(ctx);
        const c = connect(ctx);
        const [one, two] = [await idle(ctx, c, "One"), await idle(ctx, c, "Two")];
        const [first, second] = [await piFile(c, one), await piFile(c, two)];
        assert.ok(first.startsWith(folder), "pi names it through the link");
        await stop(c, one);
        await switchInside(c, two, first);
        const left = (await history(ctx, c)).filter((s) => s.kind === "file").map((s) => s.file);
        assert.deepEqual(left, [second]);
        // Named by where it is, as History would once pi's folder is configured that way.
        const itself = second.replace(folder, join(ctx.dir, "elsewhere"));
        await c.req("session.delete", { project: await projectID(c, ctx.source), file: itself });
        assert.equal(existsSync(second), false);
        assert.deepEqual(rows(ctx, "SELECT path FROM conversations"), [first]);
        c.close();
    },

    async "a session names the clone made again in its worker's place once it runs there"(ctx) {
        await trust(ctx);
        const c = connect(ctx);
        const path = await create(ctx, "fix");
        const [runs, waits] = [await idle(ctx, c, "Runs", { worker: "fix" }), await idle(ctx, c, "Waits", { worker: "fix" })];
        for (const key of [runs, waits]) await stop(c, key);
        const folders = () => rows(ctx, "SELECT s.id, f.state FROM sessions s JOIN project_folders f ON f.id = s.folder ORDER BY s.id");
        assert.deepEqual(folders(), [`${runs}|present`, `${waits}|present`]);
        // Removed by hand while the daemon runs, and made again.
        rmSync(path, { recursive: true });
        assert.equal(await create(ctx, "fix"), path);
        assert.deepEqual(folders(), [`${runs}|deleted`, `${waits}|deleted`]);
        await resume(c, runs);
        assert.deepEqual(folders(), [`${runs}|present`, `${waits}|deleted`]);
        assert.equal((await entry(c, runs)).workspace, path);
        c.close();
    },

    // As after the clock was set back: only the database knows which numbers were given. Its highest is put ahead here.
    async "a new session takes no number a deleted one had, and no kept draft's key"(ctx) {
        await trust(ctx);
        let c = connect(ctx);
        const highest = Date.now() + 1_000_000_000;
        const target = { kind: "new_session", project: ctx.source, checkout: { kind: "source" }, runtime: "host" };
        for (const n of [1, 2, 3]) await c.req("draft.save", { draft: `d${highest + n}`, target, text: `kept ${n}`, at: n });
        const gone = await idle(ctx, c, "Gone");
        await stop(c, gone);
        await c.req("session.delete", { session: gone });
        c.close();
        await ctx.restart(() => rows(ctx, `UPDATE sqlite_sequence SET seq = ${highest} WHERE name = 'sessions'`));
        c = connect(ctx);
        const next = await idle(ctx, c, "Next");
        assert.ok(next > highest, String(next));
        const drafts = (await c.req("drafts.list")).drafts.map((d) => plainOf(d.text)).sort();
        assert.deepEqual(drafts, ["kept 1", "kept 2", "kept 3"]);
        assert.match(readFileSync(await piFile(c, next), "utf8"), /hello from Next/);
        c.close();
    },
}, runWorker);
