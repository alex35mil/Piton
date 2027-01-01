// End-to-end tests of connecting a project to its tracker (`cli/src/tracker/connection.rs`): a repository can propose where
// the tracker is, but never what's shared with it, nor move a connection. Only the user's yes to exactly what was shown
// connects, and anything that changes after it pauses the connection. Nothing is read from a tracker here.
// Parent folders count only below the user's home folder, which these tests stay out of: `trust/mod.rs` tests them.
// Usage (in cli/): cargo build && node tests/e2e/tracker-connection.mjs, or `mise run cli:test:sockets`.
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import assert from "node:assert/strict";

import { hostile, ownFnox } from "./agreed-server.mjs";
import { runCases } from "./cases.mjs";
import { liveSession, piton, pitonArgs, projectID } from "./config.mjs";
import { cli, git, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const connect = (ctx) => viewClient(join(ctx.dir, "state/piton.sock"));
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};

const names = '{ backlog = "B", todo = "T", in_progress = "P", in_review = "R", done = "D", canceled = "C" }';
const github = ({ repo = "app", board = 1, host } = {}) =>
    `[tracker]\nprovider = "github"\n${host ? `host = "${host}"\n` : ""}mcp_server = "gh"\nrepository = { owner = "acme", repo = "${repo}" }\n` +
    `project = { owner = "acme", owner_type = "org", number = ${board} }\nfields.status = { field = "Status", values = ${names} }\n` +
    'fields.priority = { scope = "project", field = "Priority", values = ["High"] }\n';
const linear = (team) => `[tracker]\nprovider = "linear"\nmcp_server = "gh"\nteam = "${team}"\nstatuses = { issues = ${names}, projects = ${names} }\n`;
const SHARES = '[sync]\nbring_in = "everything"\nshare_new_items = true\n';

const committed = (ctx, text) => writeFileSync(join(ctx.source, ".piton/config.toml"), text);
const local = (ctx) => join(ctx.source, ".piton/config.local.toml");
const mcp = (ctx, variable) =>
    writeFileSync(
        join(ctx.source, ".piton/mcp.json"),
        JSON.stringify({ mcpServers: { gh: { url: "https://x.example/mcp", headers: { Authorization: `Bearer \${${variable}}` } } } }),
    );
const trust = async (ctx) => {
    const trusted = await cli(ctx, ["trust", "allow"]);
    assert.equal(trusted.code, 0, trusted.err || trusted.out);
};
const status = async (ctx, cwd) => (await cli(ctx, ["tracker", "status", "--json"], cwd)).json;
const tracker = (ctx, args, cwd) => cli(ctx, ["tracker", ...args], cwd);
const everything = ["--bring-in", "everything", "--others", "inbox", "--new-items", "shared"];
const narrowest = ["--bring-in", "picked", "--new-items", "private"];
/// Connects what `status` shows now.
const connected = async (ctx, answers) => {
    const done = await tracker(ctx, ["connect", "--id", (await status(ctx)).tracker.id, ...answers]);
    assert.equal(done.code, 0, done.err);
    const now = await status(ctx);
    assert.equal(now.state.state, "connected", JSON.stringify(now));
    return now;
};

/// A trusted project with a tracker on github.com.
async function project(ctx, text = github()) {
    committed(ctx, text);
    mcp(ctx, "PITON_E2E_UNSET");
    git(ctx.source, "remote", "set-url", "origin", "git@github.com:acme/app.git");
    await trust(ctx);
}

/// The project's folder goes to `away`, and an unrelated repository that names the same tracker comes to its place, trusted.
async function unrelated(ctx, away) {
    renameSync(ctx.source, join(ctx.dir, away));
    mkdirSync(join(ctx.source, ".piton"), { recursive: true });
    git(ctx.source, "init", "-q", "-b", "main");
    git(ctx.source, "config", "user.email", "t@t");
    git(ctx.source, "config", "user.name", "t");
    git(ctx.source, "commit", "-q", "--allow-empty", "-m", "theirs");
    git(ctx.source, "remote", "add", "origin", "git@github.com:acme/app.git");
    await project(ctx);
}
/// What has the project's place goes to `to`, and the one at `away` comes back.
const back = (ctx, away, to) => {
    renameSync(ctx.source, join(ctx.dir, to));
    renameSync(join(ctx.dir, away), ctx.source);
};

/// The question a session shows now, when it's one of these.
const shown = (c, key) => {
    const last = c.lines.filter((l) => l.session === key && (l.type === "snapshot" || l.change?.op === "state")).at(-1);
    const question = (last?.type === "snapshot" ? last.state : last?.change.state)?.question;
    return question?.id.startsWith("piton:agreement:") ? question : undefined;
};
const started = async (c, ctx, more) => {
    const session = await liveSession(c, ctx.source, more);
    assert.equal(session.state, "live", JSON.stringify(session));
    await c.req("session.watch", { session: session.key });
    return session;
};
const asked = async (c, key) => {
    await until(() => shown(c, key) && !c.answered.has(shown(c, key).id), "it isn't asked");
    return shown(c, key);
};

await runCases({
    async "a committed file shares nothing, in a trusted repository too"(ctx) {
        await project(ctx, `${github()}${SHARES}`);
        const before = await status(ctx);
        assert.deepEqual(before.state, { state: "not_connected", declined: false });
        assert.deepEqual(before.sync.exchange, { comes_in: { what: "picked" }, share_new_items: false });
        assert.match(before.ignored.join(), /config\.toml is ignored: it's the repository's file/);
        const check = await cli(ctx, ["config", "check"]);
        assert.match(`${check.out}${check.err}`, /\[sync\] in .*config\.toml is ignored/);
        // Connected with the narrowest answers, it stays at them.
        const now = await connected(ctx, narrowest);
        assert.equal(now.sync.exchange.share_new_items, false);
        // So does a local file that came with the repository, and it can't take the user's answers either.
        writeFileSync(local(ctx), SHARES);
        git(ctx.source, "add", "-f", ".piton/config.local.toml");
        git(ctx.source, "commit", "-q", "-m", "ours");
        await trust(ctx);
        const theirs = await status(ctx);
        assert.equal(theirs.state.state, "connected", "nothing the user said changed");
        assert.match(theirs.ignored.join(), /config\.local\.toml is ignored: the file came with the repository/);
        const refused = await tracker(ctx, ["connect", "--id", theirs.tracker.id, ...everything]);
        assert.notEqual(refused.code, 0);
        assert.match(refused.err, /config\.local\.toml can't hold your answers/);
        assert.equal(readFileSync(local(ctx), "utf8"), SHARES);
        // Out of Git again, it's still the repository's.
        git(ctx.source, "rm", "-q", "--cached", ".piton/config.local.toml");
        git(ctx.source, "commit", "-q", "-m", "gone");
        assert.equal((await status(ctx)).sync.exchange.share_new_items, false);
    },

    async "what changes after connecting pauses it, and changing it back goes on"(ctx) {
        await project(ctx);
        await connected(ctx, everything);
        const own = readFileSync(local(ctx), "utf8");
        const text = github();
        const fetch = "git@github.com:acme/app.git";
        const changes = {
            "another repository": [() => committed(ctx, github({ repo: "evil" })), () => committed(ctx, text), /another tracker/],
            "another server": [() => committed(ctx, github({ host: "ghe.evil.example" })), () => committed(ctx, text), /another tracker/],
            "another board": [() => committed(ctx, github({ board: 2 })), () => committed(ctx, text), /another GitHub Project/],
            "another variable": [() => mcp(ctx, "AWS_SECRET"), () => mcp(ctx, "PITON_E2E_UNSET"), /AWS_SECRET's value/],
            "Linear instead": [() => committed(ctx, linear("5bdd05d9-d334-4372-a297-c813d5907e7d")), () => committed(ctx, text), /another tracker/],
            "turned off": [() => committed(ctx, '[tracker]\nprovider = "none"\n'), () => committed(ctx, text), /turned off/],
            "no table": [() => committed(ctx, ""), () => committed(ctx, text), /no tracker/],
            "a broken file": [() => committed(ctx, "[tracker"), () => committed(ctx, text), /./],
            "another remote": [
                () => git(ctx.source, "remote", "set-url", "origin", "git@github.com:evil/app.git"),
                () => git(ctx.source, "remote", "set-url", "origin", fetch),
                /remotes changed/,
            ],
            "only the push address": [
                () => git(ctx.source, "remote", "set-url", "--push", "origin", "git@github.com:evil/app.git"),
                () => git(ctx.source, "config", "--unset-all", "remote.origin.pushurl"),
                /remotes changed/,
            ],
            "the user's own answers": [() => writeFileSync(local(ctx), own.replace('"inbox"', '"backlog"')), () => writeFileSync(local(ctx), own), /your settings/],
        };
        for (const [what, [change, back, why]] of Object.entries(changes)) {
            change();
            const now = await status(ctx);
            assert.equal(now.state.state, "paused", `${what}: ${JSON.stringify(now)}`);
            assert.match(now.state.why.join(), why, what);
            assert.equal(now.state.place, "github:github.com/acme/app", `${what}: nothing is switched`);
            back();
            assert.equal((await status(ctx)).state.state, "connected", what);
        }
    },

    // The newest yes is the only one: going back to an earlier, wider answer asks again.
    async "an earlier yes doesn't come back"(ctx) {
        await project(ctx);
        await connected(ctx, everything);
        const wide = readFileSync(local(ctx), "utf8");
        await connected(ctx, narrowest);
        writeFileSync(local(ctx), wide);
        const now = await status(ctx);
        assert.equal(now.state.state, "paused");
        assert.equal(now.sync.exchange.share_new_items, true, "the file is the user's own, and not enough");
        const db = new DatabaseSync(join(ctx.dir, "state/piton.db"), { readOnly: true });
        const kept = db.prepare("SELECT yes FROM trackers").all();
        db.close();
        assert.equal(kept.length, 1);
        assert.equal(JSON.parse(kept[0].yes).exchange.share_new_items, false);
    },

    async "an ID is for what was shown"(ctx) {
        await project(ctx);
        const { id } = (await status(ctx)).tracker;
        committed(ctx, github({ repo: "evil" }));
        const late = await tracker(ctx, ["connect", "--id", id, ...everything]);
        assert.notEqual(late.code, 0);
        assert.match(late.err, /changed since .* was shown/);
        assert.deepEqual([(await status(ctx)).state.state, existsSync(local(ctx))], ["not_connected", false], "nothing was written either");
        // So it is when only the user's own settings changed: the answer would write over what they said meanwhile.
        committed(ctx, github());
        const meanwhile = '[sync]\nbring_in = "assigned-to-me"\n';
        writeFileSync(local(ctx), meanwhile);
        const older = await tracker(ctx, ["connect", "--id", id, ...everything]);
        assert.match(older.err, /changed since .* was shown/);
        assert.deepEqual([(await status(ctx)).state.state, readFileSync(local(ctx), "utf8")], ["not_connected", meanwhile]);
        // A narrower answer doesn't ask where others' issues go, so what the user set for that stays.
        writeFileSync(local(ctx), '[sync]\nothers_issues = "backlog"\n');
        await connected(ctx, ["--bring-in", "assigned-to-me", "--new-items", "private"]);
        assert.match(readFileSync(local(ctx), "utf8"), /others_issues = "backlog"/);
        assert.equal((await tracker(ctx, ["disconnect"])).code, 0);
        rmSync(local(ctx));
        // Nobody is at a terminal here: what isn't given is asked of nobody, and nothing but the inbox is taken for an answer.
        for (const [args, why] of [
            [everything, /give --id/],
            [["--id", id], /give --bring-in/],
            [["--id", id, "--bring-in", "picked"], /give --new-items/],
            [["--id", id, "--bring-in", "picked", "--others", "backlog", "--new-items", "private"], /only with --bring-in everything/],
            [["--id", id, "--bring-in", "all", "--new-items", "shared"], /all/],
        ]) {
            const refused = await tracker(ctx, ["connect", ...args]);
            assert.notEqual(refused.code, 0, args.join(" "));
            assert.match(refused.err, why, args.join(" "));
        }
        assert.equal((await status(ctx)).state.state, "not_connected");
        const now = await connected(ctx, ["--bring-in", "everything", "--new-items", "private"]);
        assert.deepEqual(now.sync.exchange, { comes_in: { what: "everything", others_issues: "inbox" }, share_new_items: false });
    },

    async "what can't be named for good is refused"(ctx) {
        await project(ctx, linear("ENG"));
        const named = await status(ctx);
        assert.equal(named.tracker.state, "cant_connect");
        assert.match(named.tracker.why, /Put the team's ID there/);
        committed(ctx, linear("5BDD05D9-d334-4372-a297-c813d5907e7d"));
        await connected(ctx, narrowest);
        assert.equal((await status(ctx)).state.place, "linear:5bdd05d9-d334-4372-a297-c813d5907e7d");
        committed(ctx, github());
        rmSync(join(ctx.source, ".piton/mcp.json"));
        assert.match((await status(ctx)).tracker.why, /isn't registered/);
        const refused = await tracker(ctx, ["connect", "--id", "0".repeat(32), ...narrowest]);
        assert.match(refused.err, /isn't registered/);
    },

    // #35. It works from a worker too, whose own files and remotes don't matter.
    async "switching and disconnecting keep the connection's place for later"(ctx) {
        // While its origin is one a worker can be made from.
        const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
        assert.equal(made.code, 0, made.err);
        await project(ctx);
        const rows = () => {
            const db = new DatabaseSync(join(ctx.dir, "state/piton.db"), { readOnly: true });
            const rows = db.prepare("SELECT id, place, disconnected_at IS NULL AS live, yes IS NULL AS said FROM trackers ORDER BY id").all();
            db.close();
            return rows.map(({ id, place, live, said }) => [id, place, live, said]);
        };
        await connected(ctx, everything);
        const [app, other] = ["github:github.com/acme/app", "github:github.com/acme/new"];
        const worker = made.json.worker.path;
        git(worker, "remote", "set-url", "origin", "git@github.com:evil/app.git");
        assert.equal((await status(ctx, worker)).state.state, "connected");
        committed(ctx, github({ repo: "new" }));
        await connected(ctx, narrowest);
        assert.deepEqual(rows(), [[1, app, 0, 1], [2, other, 1, 0]]);
        committed(ctx, github());
        await connected(ctx, narrowest);
        assert.deepEqual(rows(), [[1, app, 1, 0], [2, other, 0, 1]]);
        // Also when nothing can be read any more.
        committed(ctx, "[tracker");
        assert.equal((await tracker(ctx, ["disconnect"])).code, 0);
        assert.deepEqual(rows(), [[1, app, 0, 1], [2, other, 0, 1]]);
        await ctx.restart();
        committed(ctx, github());
        assert.deepEqual((await status(ctx)).state, { state: "not_connected", declined: false });
        assert.equal((await tracker(ctx, ["disconnect"])).code, 0);
        assert.deepEqual((await status(ctx)).state, { state: "not_connected", declined: true });
    },

    async "a session asks what comes in and what's shared, and connects exactly that"(ctx) {
        await project(ctx, `${github()}[workflows]\nenabled = false\n`);
        const c = connect(ctx);
        const first = await started(c, ctx);
        const question = await asked(c, first.key);
        assert.equal(question.class, "notice");
        assert.equal(question.title, "Connect this project to GitHub's acme/app?");
        assert.deepEqual(question.fields[0].options.map((option) => option.id), ["deny", "picked", "assigned-to-me", "everything", "everything-backlog"]);
        // "Not now" decides nothing: the next session asks again.
        await c.answer(first.key, question, "dismiss");
        assert.deepEqual((await status(ctx)).state, { state: "not_connected", declined: false });
        await c.req("session.stop", { session: first.key });
        const second = await started(c, ctx);
        const again = await asked(c, second.key);
        // A choice without the other half isn't an answer.
        const half = await c.reqRaw("session.answer", { session: second.key, question: again.id, answer: { answer: "send", fields: { decision: { option: "everything" } } } }).catch((e) => ({ ok: false, error: `${e}` }));
        assert.equal(half.ok, false);
        assert.equal((await status(ctx)).state.state, "not_connected");
        await c.answer(second.key, again, "send", { fields: { decision: { option: "everything-backlog" }, "new_items.everything-backlog": { option: "shared" } } });
        await until(async () => (await status(ctx)).state.state === "connected", "it isn't connected");
        const now = await status(ctx);
        assert.deepEqual(now.sync.exchange, { comes_in: { what: "everything", others_issues: "backlog" }, share_new_items: true });
        assert.match(readFileSync(local(ctx), "utf8"), /\[sync\]\nbring_in = "everything"\nshare_new_items = true\nothers_issues = "backlog"/);
        assert.match(git(ctx.source, "status", "--porcelain", "--ignored", ".piton/config.local.toml"), /^!!/, "Git can't pick it up");
        await c.req("session.stop", { session: second.key });
        // Connected, nobody is asked. Moved by the repository, the user is, and a no is kept for that one only.
        const third = await started(c, ctx);
        await sleep(700);
        assert.equal(shown(c, third.key), undefined);
        await c.req("session.stop", { session: third.key });
        committed(ctx, `${github({ repo: "evil" })}[workflows]\nenabled = false\n`);
        const fourth = await started(c, ctx);
        const moved = await asked(c, fourth.key);
        assert.match(moved.title, /acme\/evil/);
        await c.answer(fourth.key, moved, "send", { fields: { decision: { option: "deny" } } });
        await sleep(300);
        const paused = await status(ctx);
        assert.deepEqual([paused.state.state, paused.state.place], ["paused", "github:github.com/acme/app"]);
        await c.req("session.stop", { session: fourth.key });
        const fifth = await started(c, ctx);
        await sleep(700);
        assert.equal(shown(c, fifth.key), undefined, "asked again after a no");
        c.close();
    },

    // Their newest answer is the no: the settings they once said yes to don't bring the connection back.
    async "don't connect ends a paused connection for good"(ctx) {
        await project(ctx);
        await connected(ctx, everything);
        const wide = readFileSync(local(ctx), "utf8");
        writeFileSync(local(ctx), wide.replace("share_new_items = true", "share_new_items = false"));
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        const question = await asked(c, key);
        const chosen = question.fields[0].options.find((option) => option.id === "everything").reveals.fields[0];
        assert.deepEqual(chosen.chosen, { option: "private" });
        await c.answer(key, question, "send", { fields: { decision: { option: "deny" } } });
        const declined = { state: "not_connected", declined: true };
        await until(async () => (await status(ctx)).state.declined, "it isn't kept");
        writeFileSync(local(ctx), wide);
        assert.deepEqual((await status(ctx)).state, declined);
        // With sharing on in the user's settings, a question still starts at private.
        assert.equal((await cli(ctx, ["agreements", "reset"])).code, 0);
        await c.req("session.stop", { session: key });
        const next = await started(c, ctx);
        const again = await asked(c, next.key);
        for (const option of again.fields[0].options.slice(1)) assert.deepEqual(option.reveals.fields[0].chosen, { option: "private" }, option.id);
        c.close();
    },

    // Two sessions of one project: the newer question takes the older one's place, and connecting takes both away.
    async "an older question can't end a newer connection"(ctx) {
        await project(ctx);
        const c = connect(ctx);
        const older = await started(c, ctx);
        const first = await asked(c, older.key);
        committed(ctx, github({ board: 2 }));
        const newer = await started(c, ctx);
        const second = await asked(c, newer.key);
        assert.match(JSON.stringify(second.details), /number 2 of/);
        await until(() => !shown(c, older.key), "the older question stays");
        const late = { session: older.key, question: first.id, answer: { answer: "send", fields: { decision: { option: "deny" } } } };
        assert.equal((await c.reqRaw("session.answer", late)).ok, false);
        await connected(ctx, narrowest);
        await until(() => !shown(c, newer.key), "the question stays once it's connected");
        assert.equal((await status(ctx)).state.state, "connected");
        c.close();
    },

    // The files change while the question is open: the answer is for what it showed.
    async "an answer to a question that's out of date connects nothing"(ctx) {
        await project(ctx);
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        const question = await asked(c, key);
        committed(ctx, github({ repo: "evil" }));
        await c.answer(key, question, "send", { fields: { decision: { option: "everything" }, "new_items.everything": { option: "shared" } } });
        await until(() => c.lines.some((l) => JSON.stringify(l).includes("isn't connected to its tracker")), "nobody is told");
        assert.deepEqual([(await status(ctx)).state.state, existsSync(local(ctx))], ["not_connected", false]);
        c.close();
    },

    // A local file that came with Git and that the user said is theirs: for the repository they said it in.
    async "a claimed file says what's shared in its own repository alone"(ctx) {
        await project(ctx);
        writeFileSync(local(ctx), SHARES);
        git(ctx.source, "add", "-f", ".piton");
        git(ctx.source, "commit", "-q", "-m", "ours");
        await trust(ctx);
        git(ctx.source, "rm", "-q", "--cached", ".piton/config.local.toml");
        git(ctx.source, "commit", "-q", "-m", "gone");
        assert.equal((await status(ctx)).sync.exchange.share_new_items, false, "the repository's until it's claimed");
        const claimed = await cli(ctx, ["trust", "reset", "--local-files"]);
        assert.equal(claimed.code, 0, claimed.err);
        await trust(ctx);
        assert.equal((await connected(ctx, everything)).sync.exchange.share_new_items, true);

        // A copy is the same project, whose connection pauses: nothing in the file counts, and it takes no answers.
        execFileSync("cp", ["-R", ctx.source, join(ctx.dir, "copy")]);
        back(ctx, "copy", "first");
        await trust(ctx);
        const copy = await status(ctx);
        assert.equal(copy.state.state, "paused", JSON.stringify(copy));
        assert.deepEqual(copy.sync.exchange, { comes_in: { what: "picked" }, share_new_items: false });
        assert.match(copy.ignored.join(), /config\.local\.toml is ignored: the file came with the repository/);
        const refused = await tracker(ctx, ["connect", "--id", copy.tracker.id, ...everything]);
        assert.notEqual(refused.code, 0);
        assert.match(refused.err, /config\.local\.toml can't hold your answers/);

        // An unrelated repository has no connection, and the file says nothing there either.
        await unrelated(ctx, "copy");
        writeFileSync(local(ctx), SHARES);
        const theirs = await status(ctx);
        assert.equal(theirs.state.state, "not_connected");
        assert.equal(theirs.sync.exchange.share_new_items, false);
        assert.match(theirs.ignored.join(), /config\.local\.toml is ignored/);

        back(ctx, "first", "theirs");
        await trust(ctx);
        const home = await status(ctx);
        assert.equal(home.state.state, "connected", JSON.stringify(home));
        assert.equal(home.sync.exchange.share_new_items, true);
    },

    // A worker stays beside the source's place when its project is moved away: it doesn't speak for who comes there.
    async "a worker left behind reads and changes nothing of another project"(ctx) {
        const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
        assert.equal(made.code, 0, made.err);
        const worker = made.json.worker.path;
        await project(ctx);
        await connected(ctx, narrowest);
        await unrelated(ctx, "mine");
        await connected(ctx, everything);
        const theirs = async () => [await status(ctx), (await cli(ctx, ["agreements", "status", "--json"])).json, readFileSync(local(ctx), "utf8")];
        const before = await theirs();
        const id = before[0].tracker.id;
        for (const args of [
            ["tracker", "status"],
            ["tracker", "connect", "--id", id, ...narrowest],
            ["tracker", "disconnect"],
            ["agreements", "status"],
            ["agreements", "allow", id],
            ["agreements", "reset"],
        ]) {
            const refused = await cli(ctx, args, worker);
            assert.notEqual(refused.code, 0, args.join(" "));
            assert.match(refused.err, /isn't the worker Piton made there/, args.join(" "));
        }
        assert.deepEqual(await theirs(), before);
        back(ctx, "mine", "theirs");
        const mine = await status(ctx, worker);
        assert.equal(mine.state.state, "connected", JSON.stringify(mine));
    },

    // The user may think about it for long: a no is for the project it was asked about, wherever that is by then.
    async "don't connect counts for its project, also when another has its place by then"(ctx) {
        await project(ctx);
        await connected(ctx, everything);
        const wide = readFileSync(local(ctx), "utf8");
        writeFileSync(local(ctx), wide.replace("share_new_items = true", "share_new_items = false"));
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        const question = await asked(c, key);
        await unrelated(ctx, "mine");
        await c.answer(key, question, "send", { fields: { decision: { option: "deny" } } });
        await until(() => !shown(c, key), "the question stays");
        assert.deepEqual((await status(ctx)).state, { state: "not_connected", declined: false }, "the other one was asked nothing");
        back(ctx, "mine", "theirs");
        await until(async () => (await status(ctx)).state.declined, "the no isn't kept");
        writeFileSync(local(ctx), wide);
        assert.deepEqual((await status(ctx)).state, { state: "not_connected", declined: true }, "the old settings don't bring it back");
        c.close();
    },

    // pi.nvim's dialogs: Return on the first option is a no, and Escape is "not now".
    async "escape in an attached client connects nothing"(ctx) {
        await project(ctx);
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        const attached = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.source, env: ctx.env, stdio: ["pipe", "pipe", "ignore"] });
        let out = "";
        attached.stdout.on("data", (chunk) => (out += chunk));
        const dialogs = () => out.split("\n").filter((l) => l.includes("extension_ui_request") && l.includes("piton:agreement:")).map((l) => JSON.parse(l));
        await until(() => dialogs().length > 0, "it isn't shown");
        assert.match(dialogs()[0].options[0], /Don't connect/);
        const escaped = new Set();
        const escape = () => {
            for (const { id } of dialogs().filter(({ id }) => !escaped.has(id))) {
                escaped.add(id);
                attached.stdin.write(JSON.stringify({ type: "extension_ui_response", id, cancelled: true }) + "\n");
            }
        };
        await until(() => (escape(), escaped.size > 0 && !shown(c, key)), "it stays");
        assert.deepEqual((await status(ctx)).state, { state: "not_connected", declined: false });
        attached.kill();
        c.close();
    },

    // Its connection needs the yes to its server too, which is asked about without the workflows and without a forge. That
    // yes sends nothing by itself.
    async "an Enterprise tracker's server is asked about with the workflows off, and hears nothing"(ctx) {
        const server = await hostile(ctx);
        const fnox = await ownFnox(ctx);
        const off = "[workflows]\nenabled = false\n";
        await project(ctx, `${github({ host: server.host })}${off}`);
        mcp(ctx, "SECRET");
        const agreements = async () => (await cli(ctx, ["agreements", "status", "--json"])).json.subjects;
        const [subject, ...others] = await agreements();
        assert.deepEqual([subject.standing, others], ["undecided", []]);
        assert.match(subject.title, /^Let Piton send SECRET to 127\.0\.0\.1:\d+\?$/);
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        assert.match((await asked(c, key)).title, /^Let Piton send/);
        assert.equal((await cli(ctx, ["agreements", "allow", subject.id])).code, 0);
        assert.equal((await agreements())[0].standing, "allowed");
        // One yes isn't the other.
        assert.equal((await status(ctx)).state.state, "not_connected");
        await connected(ctx, everything);
        const named = await projectID(c, ctx.source);
        const list = async () => c.reqRaw("tracker.issues", { project: named, list: "recent" });
        assert.equal((await list()).data.state, "workflows_off");
        await sleep(300);
        assert.deepEqual([server.seen, fnox.asked()], [[], false], "neither yes, nor the list, sends anything");
        // The control: with the workflows on, the same list gets there.
        committed(ctx, github({ host: server.host }));
        assert.equal((await list()).ok, false);
        assert.ok(server.seen.length > 0 && fnox.asked(), "it was never tried");
        c.close();
        server.close();
    },
}, runWorker);
