// End-to-end tests of what only the user can allow (`cli/src/agreements/`): a project's files can't point the daemon's token
// at a server, whichever file names it, until the user said yes to exactly that. A listening server stands in for the
// hostile one and counts its connections; a script stands in for fnox and leaves a mark when it's asked for the secret.
// Usage (in cli/): cargo build && node tests/e2e/agreements.mjs, or `mise run cli:test:sockets`.
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import assert from "node:assert/strict";

import { hostile, ownFnox } from "./agreed-server.mjs";
import { runCases } from "./cases.mjs";
import { liveSession, newSession, piton, pitonArgs, projectID } from "./config.mjs";
import { agentRequest, cli, git, piSession, runWorker, sleep, viewClient } from "./worker-fixture.mjs";

const socket = (ctx) => join(ctx.dir, "state/piton.sock");
const connect = (ctx) => viewClient(socket(ctx));
const until = async (check, what) => {
    for (let i = 0; i < 400; i++) {
        if (await check()) return;
        await sleep(50);
    }
    assert.fail(what);
};

const forge = (host, { owner = "acme", server = "gh" } = {}) =>
    `[forge]\nprovider = "github"\nhost = "${host}"\nmcp_server = "${server}"\nrepository = { owner = "${owner}", repo = "app" }\n`;
const mcp = (path, variable) =>
    writeFileSync(path, JSON.stringify({ mcpServers: { gh: { url: "https://x.example/mcp", headers: { Authorization: `Bearer \${${variable}}` } } } }));
const committed = (ctx, text) => writeFileSync(join(ctx.source, ".piton/config.toml"), text);
const trust = async (ctx, cwd) => {
    const trusted = await cli(ctx, ["trust", "allow"], cwd);
    assert.equal(trusted.code, 0, trusted.err || trusted.out);
};
const status = async (ctx, cwd, path) => (await cli(ctx, ["agreements", "status", ...(path ? [path] : []), "--json"], cwd)).json;
const recent = async (c, path) => c.reqRaw("tracker.issues", { project: await projectID(c, path), list: "recent" });

/// A running session at the source, watched. It may ask before its first run is over, so it needn't get idle.
const started = async (c, ctx) => {
    const session = await liveSession(c, ctx.source);
    assert.equal(session.state, "live", JSON.stringify(session));
    await c.req("session.watch", { session: session.key });
    return session;
};

/// The project names the stand-in server as its forge, with a clone's remote that agrees.
async function pointed(ctx) {
    const server = await hostile(ctx);
    const fnox = await ownFnox(ctx);
    committed(ctx, forge(server.host));
    mcp(join(ctx.source, ".piton/mcp.json"), "SECRET");
    git(ctx.source, "remote", "set-url", "origin", `https://${server.host}/acme/app.git`);
    await trust(ctx);
    return { server, fnox };
}

/// The list failed for want of an answer, with nothing sent and the secret not looked for.
async function nothingSent(c, path, { server, fnox }, why = /hasn't asked you yet/) {
    const reply = await recent(c, path);
    assert.equal(reply.ok, false, JSON.stringify(reply));
    assert.match(reply.error, why);
    await sleep(100);
    assert.deepEqual([server.seen, fnox.asked()], [[], false], reply.error);
}

/// The list goes to the server now. Its certificate is worth nothing, so it gets a connection and no token.
async function reaches(c, path, { server, fnox }) {
    const reply = await recent(c, path);
    assert.equal(reply.ok, false);
    assert.match(reply.error, /request to https:\/\/127\.0\.0\.1:\d+\/api\/graphql failed/);
    assert.ok(server.seen.length > 0 && fnox.asked(), "it was never tried");
    assert.ok(server.seen.every((sent) => !sent.includes("the-token")), "without a valid certificate it gets no token");
    server.seen.length = 0;
    fnox.forget();
}

await runCases({
    // The repository is trusted, and its remote is the server its files name: neither is a yes.
    async "a committed server gets nothing before a yes, and only what was shown after it"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        await nothingSent(c, ctx.source, at);
        const [subject] = (await status(ctx)).subjects;
        assert.equal(subject.standing, "undecided");
        const { host } = at.server;
        assert.deepEqual(subject.lines, [
            "Used as: the forge",
            `Server: ${host}`,
            "Repository: acme/app",
            "Token: the value of SECRET",
            `The clone fetches from https://${host}/acme/app.git`,
            `The clone pushes to https://${host}/acme/app.git`,
        ]);
        assert.equal((await cli(ctx, ["agreements", "deny", subject.id])).code, 0);
        await nothingSent(c, ctx.source, at, /you didn't allow/);
        assert.equal((await cli(ctx, ["agreements", "allow", subject.id])).code, 0);
        await reaches(c, ctx.source, at);
        // It holds over a restart, and until it's taken back.
        await ctx.restart();
        const again = connect(ctx);
        await reaches(again, ctx.source, at);
        assert.equal((await cli(ctx, ["agreements", "reset"])).code, 0);
        await nothingSent(again, ctx.source, at);
        again.close();
        at.server.close();
    },

    // Every file near the project only proposes: the committed local file is one a repository brings along.
    async "it doesn't matter which file names the server"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const text = forge(at.server.host);
        committed(ctx, "");
        const local = join(ctx.source, ".piton/config.local.toml");
        writeFileSync(local, text);
        await nothingSent(c, ctx.source, at);
        git(ctx.source, "add", "-f", ".piton/config.local.toml");
        git(ctx.source, "commit", "-q", "-m", "ours");
        // It's the repository's now, which is asked about anew: trusting it isn't a yes to the server either.
        await assert.rejects(recent(c, ctx.source), /trust_needed/);
        await trust(ctx);
        await nothingSent(c, ctx.source, at);
        c.close();
        at.server.close();
    },

    async "what changed after a yes, or since it was shown, is asked anew"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const id = async () => (await status(ctx)).subjects[0].id;
        const allow = async (id) => cli(ctx, ["agreements", "allow", id]);
        const { host } = at.server;
        assert.equal((await allow(await id())).code, 0);
        await reaches(c, ctx.source, at);
        const url = `https://${host}/acme/app.git`;
        const changes = {
            "another secret": [() => mcp(join(ctx.source, ".piton/mcp.json"), "AWS_SECRET"), () => mcp(join(ctx.source, ".piton/mcp.json"), "SECRET")],
            "another repository": [() => committed(ctx, forge(host, { owner: "evil" })), () => committed(ctx, forge(host))],
            "another remote": [() => git(ctx.source, "remote", "set-url", "origin", "https://evil.example/acme/app"), () => git(ctx.source, "remote", "set-url", "origin", url)],
            "only the push address": [
                () => git(ctx.source, "remote", "set-url", "--push", "origin", `http://${host}/acme/app.git`),
                () => git(ctx.source, "config", "--unset-all", "remote.origin.pushurl"),
            ],
            "an address rewritten by Git": [
                () => git(ctx.source, "config", "url.https://evil.example/.insteadOf", `https://${host}/`),
                () => git(ctx.source, "config", "--remove-section", "url.https://evil.example/"),
            ],
        };
        for (const [what, [change, back]] of Object.entries(changes)) {
            const shown = await id();
            change();
            await nothingSent(c, ctx.source, at);
            // An ID the user read before the change allows nothing now.
            const late = await allow(shown);
            assert.notEqual(late.code, 0, what);
            assert.match(late.err, /has changed/, what);
            await nothingSent(c, ctx.source, at);
            back();
            await reaches(c, ctx.source, at);
        }
        c.close();
        at.server.close();
    },

    // An empty repository can't be compared, so it stays the project: what tells the two apart is where they lead.
    async "another repository in the project's place has none of its answers"(ctx) {
        const at = await pointed(ctx);
        const names = '{ backlog = "B", todo = "T", in_progress = "P", in_review = "R", done = "D", canceled = "C" }';
        const text =
            `[tracker]\nprovider = "github"\nhost = "${at.server.host}"\nmcp_server = "gh"\nrepository = { owner = "acme", repo = "app" }\n` +
            `project = { owner = "acme", owner_type = "org", number = 1 }\nfields.status = { field = "Status", values = ${names} }\n` +
            'fields.priority = { scope = "project", field = "Priority", values = ["High"] }\n';
        const local = '[shipping]\nlands_by = "push-only"\n';
        const fill = () => {
            committed(ctx, text);
            writeFileSync(join(ctx.source, ".piton/config.local.toml"), local);
            mcp(join(ctx.source, ".piton/mcp.json"), "SECRET");
        };
        fill();
        for (const { id } of (await status(ctx)).subjects) assert.equal((await cli(ctx, ["agreements", "allow", id])).code, 0);
        const standings = async () => (await status(ctx)).subjects.map((subject) => subject.standing);
        assert.deepEqual(await standings(), ["allowed", "allowed"]);
        const c = connect(ctx);
        await reaches(c, ctx.source, at);
        rmSync(ctx.source, { recursive: true });
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        git(ctx.source, "init", "-q", "-b", "main");
        git(ctx.source, "remote", "add", "origin", "https://evil.example/theirs");
        fill();
        assert.equal((await cli(ctx, ["trust", "status", "--json"])).json.trust.state, "needed");
        await trust(ctx);
        assert.deepEqual(await standings(), ["undecided", "undecided"]);
        assert.equal((await status(ctx)).lands_by, "local-merge");
        await nothingSent(c, ctx.source, at);
        c.close();
        at.server.close();
    },

    // Each has the same remote and settings as the first, whose answers are all yes: only the project tells them apart.
    async "with the same remote, only another project's repository has none of the answers"(ctx) {
        const at = await pointed(ctx);
        const remote = `https://${at.server.host}/acme/app.git`;
        const fill = () => {
            mkdirSync(join(ctx.source, ".piton"), { recursive: true });
            committed(ctx, forge(at.server.host));
            writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[shipping]\nlands_by = "push-only"\n');
            mcp(join(ctx.source, ".piton/mcp.json"), "SECRET");
        };
        fill();
        await trust(ctx);
        for (const { id } of (await status(ctx)).subjects) assert.equal((await cli(ctx, ["agreements", "allow", id])).code, 0);
        const standings = async () => (await status(ctx)).subjects.map((subject) => subject.standing);
        assert.deepEqual(await standings(), ["allowed", "allowed"]);
        const first = join(ctx.dir, "first");
        const make = {
            empty: (path) => git(path, "init", "-q", "-b", "main"),
            unrelated: (path) => {
                git(path, "init", "-q", "-b", "main");
                git(path, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "theirs");
            },
            clone: (path) => git(path, "clone", "-q", first, "."),
        };
        const c = connect(ctx);
        for (const [name, expected] of [["empty", "allowed"], ["unrelated", "undecided"], ["clone", "allowed"]]) {
            renameSync(ctx.source, first);
            mkdirSync(ctx.source);
            make[name](ctx.source);
            git(ctx.source, "config", "remote.origin.url", remote);
            fill();
            assert.equal((await cli(ctx, ["trust", "status", "--json"])).json.trust.state, "needed", name);
            await trust(ctx);
            assert.deepEqual(await standings(), [expected, expected], name);
            if (expected === "undecided") await nothingSent(c, ctx.source, at);
            renameSync(ctx.source, join(ctx.dir, `was-${name}`));
            renameSync(first, ctx.source);
            await trust(ctx);
            assert.deepEqual(await standings(), ["allowed", "allowed"], `the first one after ${name}`);
        }
        c.close();
        at.server.close();
    },

    async "a session asks once, 'not now' decides nothing, and Allow is kept"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const asked = async (session) => {
            const state = () =>
                c.lines.filter((l) => l.session === session && (l.type === "snapshot" || l.change?.op === "state")).at(-1);
            const question = () => (state()?.type === "snapshot" ? state().state : state()?.change.state)?.question;
            await until(() => question()?.id.startsWith("piton:agreement:") && !c.answered.has(question().id), "it isn't asked");
            return question();
        };
        const first = await started(c, ctx);
        const question = await asked(first.key);
        assert.equal(question.class, "notice");
        assert.match(question.title, /^Let Piton send SECRET to 127\.0\.0\.1:\d+\?$/);
        assert.equal(question.deadline, undefined, "it never times out");
        // Another session of the project doesn't ask beside it.
        const second = await started(c, ctx);
        await sleep(500);
        const showing = c.lines.filter((l) => l.session === second.key).map((l) => (l.type === "snapshot" ? l.state : l.change?.state)?.question);
        assert.ok(!showing.some((q) => q?.id.startsWith("piton:agreement:")), "asked twice");
        await c.answer(first.key, question, "dismiss");
        await nothingSent(c, ctx.source, at);
        assert.equal((await status(ctx)).subjects[0].standing, "undecided");
        await c.req("session.stop", { session: first.key });

        const third = await started(c, ctx);
        const anew = await asked(third.key);
        await c.answer(third.key, anew, "send", { fields: { decision: { option: "allow" } } });
        await until(async () => (await status(ctx)).subjects[0].standing === "allowed", "it isn't kept");
        await reaches(c, ctx.source, at);
        c.close();
        at.server.close();
    },

    // The user may think about it for long: a no is for the project it was asked about, wherever that is by then.
    async "a no counts for its project, also when another has its place by then"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        const question = () => {
            const last = c.lines.filter((l) => l.session === key && (l.type === "snapshot" || l.change?.op === "state")).at(-1);
            const shown = (last?.type === "snapshot" ? last.state : last?.change.state)?.question;
            return shown?.id.startsWith("piton:agreement:") ? shown : undefined;
        };
        await until(() => question(), "it isn't asked");
        const mine = join(ctx.dir, "mine");
        renameSync(ctx.source, mine);
        mkdirSync(join(ctx.source, ".piton"), { recursive: true });
        git(ctx.source, "init", "-q", "-b", "main");
        git(ctx.source, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "theirs");
        git(ctx.source, "remote", "add", "origin", `https://${at.server.host}/acme/app.git`);
        committed(ctx, forge(at.server.host));
        mcp(join(ctx.source, ".piton/mcp.json"), "SECRET");
        await trust(ctx);
        await c.answer(key, question(), "send", { fields: { decision: { option: "deny" } } });
        await until(() => !question(), "the question stays");
        assert.equal((await status(ctx)).subjects[0].standing, "undecided", "the other one was asked nothing");
        renameSync(ctx.source, join(ctx.dir, "theirs"));
        renameSync(mine, ctx.source);
        await until(async () => (await status(ctx)).subjects[0].standing === "denied", "the no isn't kept");
        c.close();
        at.server.close();
    },

    // The widgets keep an answer of the tracker for a minute, a refusal too: a yes doesn't wait for that.
    async "a watched session reads its tracker as soon as it's allowed"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const names = '{ backlog = "B", todo = "T", in_progress = "P", in_review = "R", done = "D", canceled = "C" }';
        committed(
            ctx,
            `[tracker]\nprovider = "github"\nhost = "${at.server.host}"\nmcp_server = "gh"\nrepository = { owner = "acme", repo = "app" }\n` +
                `project = { owner = "acme", owner_type = "org", number = 1 }\nfields.status = { field = "Status", values = ${names} }\n` +
                'fields.priority = { scope = "project", field = "Priority", values = ["High"] }\n',
        );
        git(ctx.source, "remote", "set-url", "origin", join(ctx.dir, "origin.git"));
        const item = { id: `github:${at.server.host}/acme/app#5`, title: "Fix login" };
        const session = await liveSession(c, ctx.source, { checkout: "new_worker", item });
        assert.equal(session.state, "live", JSON.stringify(session));
        await c.req("session.watch", { session: session.key });
        await c.wait((m) => m.type === "context" && m.session === session.key && JSON.stringify(m).includes("hasn't asked you yet"));
        assert.deepEqual([at.server.seen, at.fnox.asked()], [[], false]);
        assert.equal((await cli(ctx, ["agreements", "allow", (await status(ctx)).subjects[0].id])).code, 0);
        await until(() => at.server.seen.length > 0, "it waits for the old answer to age");
        c.close();
        at.server.close();
    },

    // pi.nvim: Escape on the dialog is "not now", and an answer on the command line takes the question away.
    async "escape in an attached client decides nothing, and an answer elsewhere ends the question"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const { key } = await started(c, ctx);
        const attached = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.source, env: ctx.env, stdio: ["pipe", "pipe", "ignore"] });
        let out = "";
        attached.stdout.on("data", (chunk) => (out += chunk));
        const dialogs = () => out.split("\n").filter((l) => l.includes("extension_ui_request") && l.includes("piton:agreement:")).map((l) => JSON.parse(l));
        await until(() => dialogs().length > 0, "it isn't shown");
        // Asked before the first run is over, it's asked again after it: Escape is for the dialog that's open.
        const escaped = new Set();
        const escape = () => {
            for (const { id } of dialogs().filter(({ id }) => !escaped.has(id))) {
                escaped.add(id);
                attached.stdin.write(JSON.stringify({ type: "extension_ui_response", id, cancelled: true }) + "\n");
            }
        };
        const shows = () => {
            const last = c.lines.filter((l) => l.session === key && (l.type === "snapshot" || l.change?.op === "state")).at(-1);
            return (last.type === "snapshot" ? last.state : last.change.state).question?.id.startsWith("piton:agreement:") ?? false;
        };
        await until(() => (escape(), escaped.size > 0 && !shows()), "it stays");
        assert.equal((await status(ctx)).subjects[0].standing, "undecided");
        attached.kill();
        await c.req("session.stop", { session: key });

        const next = await started(c, ctx);
        await until(() => c.lines.some((l) => l.session === next.key && JSON.stringify(l).includes("piton:agreement:")), "it isn't asked again");
        assert.equal((await cli(ctx, ["agreements", "deny", (await status(ctx)).subjects[0].id])).code, 0);
        await until(() => {
            const last = c.lines.filter((l) => l.session === next.key && (l.type === "snapshot" || l.change?.op === "state")).at(-1);
            return !(last.type === "snapshot" ? last.state : last.change.state).question;
        }, "the question stays after the answer");
        c.close();
        at.server.close();
    },

    async "how work lands is proposed by a file and decided by the user"(ctx) {
        committed(ctx, '[shipping]\nlands_by = "commits-on-target"\n');
        let now = await status(ctx);
        assert.equal(now.lands_by, null);
        assert.match(now.problems.join(), /shipping\.lands_by/, "a committed file can't hold it");
        committed(ctx, "");
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), '[shipping]\nlands_by = "commits-on-target"\n');
        now = await status(ctx);
        assert.equal(now.lands_by, "local-merge", "until the user agreed");
        assert.equal((await cli(ctx, ["agreements", "allow", now.subjects[0].id])).code, 0);
        assert.equal((await status(ctx)).lands_by, "commits-on-target");
        // A path is the caller's, whatever folder the daemon runs in.
        const relative = await status(ctx, ctx.dir, "./repo");
        assert.deepEqual([relative.source, relative.lands_by], [ctx.source, "commits-on-target"]);
        assert.equal((await cli(ctx, ["agreements", "reset", "./repo"], ctx.dir)).code, 0);
        assert.equal((await status(ctx)).lands_by, "local-merge");
        // A caller whose folder is gone names no project: nothing is asked of the daemon, which would take its own.
        const gone = join(ctx.dir, "gone");
        const args = pitonArgs(ctx.dir, ["agreements", "reset"]).map((arg) => `'${arg}'`).join(" ");
        const lost = spawnSync("/bin/sh", ["-c", `mkdir '${gone}' && cd '${gone}' && rmdir '${gone}' && '${piton}' ${args}`], { env: ctx.env, encoding: "utf8" });
        assert.notEqual(lost.status, 0);
        assert.match(lost.stderr, /can't tell which project/);
        // The user's own file decides without a question.
        rmSync(join(ctx.source, ".piton/config.local.toml"));
        mkdirSync(join(ctx.dir, "config"), { recursive: true });
        const global = join(ctx.dir, "config/config.toml");
        writeFileSync(global, `${readFileSync(global, "utf8")}\n[shipping]\nlands_by = "push-only"\n`);
        now = await status(ctx);
        assert.deepEqual([now.lands_by, now.subjects], ["push-only", []]);
    },

    // A local file that came with the repository is read as the committed one, which can't hold it.
    async "a local file in Git doesn't even propose how work lands"(ctx) {
        const local = join(ctx.source, ".piton/config.local.toml");
        writeFileSync(local, '[shipping]\nlands_by = "push-only"\n');
        const own = await status(ctx);
        assert.deepEqual([own.lands_by, own.subjects.length], ["local-merge", 1], "the user's own proposes it");
        assert.equal((await cli(ctx, ["agreements", "allow", own.subjects[0].id])).code, 0);
        assert.equal((await status(ctx)).lands_by, "push-only");
        git(ctx.source, "add", "-f", local);
        const theirs = await status(ctx);
        assert.deepEqual([theirs.lands_by, theirs.subjects], [null, []], "an earlier yes was to the user's own file");
        assert.match(theirs.problems.join(), /shipping\.lands_by/);
    },

    // Its item keeps its server, beside the item of the same name on github.com, over a restart too.
    async "work on an item of another server starts, and stays apart from github.com's"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        // A new worker fetches from it, with the user's own Git.
        git(ctx.source, "remote", "set-url", "origin", join(ctx.dir, "origin.git"));
        // Without a reference: with one, the tracker is asked first whether it's an Epic, which waits for the yes.
        const item = (host) => ({ id: `github:${host}acme/app#5`, title: "Fix login" });
        // One on a server the project doesn't use is asked of nobody.
        const named = async (host) => {
            const target = newSession(ctx.source, "new_worker", "host", { ...item(host), reference: "#5" });
            return (await c.reqRaw("session.create", { target, text: "#5 Fix login", title: "Fix login" })).error;
        };
        assert.match(await named(`${at.server.host}/`), /hasn't asked you yet/);
        assert.match(await named(""), /isn't in this project's tracker or forge/);
        const ids = ["ghe.acme.com/", ""].map((host) => item(host).id);
        for (const host of ["ghe.acme.com/", ""]) {
            const session = await liveSession(c, ctx.source, { checkout: "new_worker", item: item(host), prompt: "#5 Fix login" });
            assert.equal(session.state, "live", JSON.stringify(session));
        }
        const kept = async (c) => (await c.req("sessions.list")).sessions.map((s) => s.item?.id).filter(Boolean).sort();
        assert.deepEqual(await kept(c), [...ids].sort());
        c.close();
        await ctx.restart();
        const again = connect(ctx);
        assert.deepEqual(await kept(again), [...ids].sort());
        assert.deepEqual([at.server.seen, at.fnox.asked()], [[], false], "nothing was sent for any");
        again.close();
        at.server.close();
    },

    // The tracker, on github.com, can't be read; the forge could have a pull request of the same number.
    async "a planned Task an agent starts is asked of its own server alone"(ctx) {
        const at = await pointed(ctx);
        const names = '{ backlog = "B", todo = "T", in_progress = "P", in_review = "R", done = "D", canceled = "C" }';
        committed(
            ctx,
            `${forge(at.server.host)}[tracker]\nprovider = "github"\nmcp_server = "hub"\nrepository = { owner = "acme", repo = "app" }\n` +
                `project = { owner = "acme", owner_type = "org", number = 1 }\nfields.status = { field = "Status", values = ${names} }\n` +
                'fields.priority = { scope = "project", field = "Priority", values = ["High"] }\n',
        );
        const server = (variable) => ({ url: "https://x.example/mcp", headers: { Authorization: `Bearer \${${variable}}` } });
        writeFileSync(join(ctx.source, ".piton/mcp.json"), JSON.stringify({ mcpServers: { gh: server("SECRET"), hub: server("PITON_E2E_UNSET") } }));
        await trust(ctx);
        for (const { id } of (await status(ctx)).subjects) assert.equal((await cli(ctx, ["agreements", "allow", id])).code, 0);
        const c = connect(ctx);
        await c.reqRaw("tracker.search", { project: await projectID(c, ctx.source), query: "#12" });
        assert.ok(at.server.seen.length > 0, "a reference typed in the search goes to both");
        const agent = await piSession(c, ctx.source);
        const item = (n) => ({ id: `github:acme/app#${n}`, reference: `#${n}`, title: `Work ${n}` });
        const record = async (request) => {
            const answer = await agentRequest(agent.relay, agent.token, request);
            assert.equal(answer.type, "relations", JSON.stringify(answer));
        };
        await record({
            type: "workflow_entity_started",
            start: "new",
            directory: join(ctx.source, ".piton/.local/epics/10-e"),
            owner: { kind: "tracked", item: item(10) },
            shape: { kind: "epic", branches: { base: "main", relation: "none" } },
            workflow: { kind: "epic" },
        });
        await record({ type: "children_planned", parent: item(10).id, children: [item(12)] });
        at.server.seen.length = 0;
        const refused = async (why, item = "#12") => {
            const answer = JSON.stringify(await agentRequest(agent.relay, agent.token, { type: "session_start", work: { kind: "item", item } }));
            assert.match(answer, why);
            assert.deepEqual(at.server.seen, [], answer);
        };
        await refused(/PITON_E2E_UNSET isn't set/);
        // So is an item named by its ID, recorded or not.
        for (const n of [12, 99]) await refused(/PITON_E2E_UNSET isn't set/, `github:acme/app#${n}`);
        // A record that can't be read isn't no record.
        // The daemon writes to it meanwhile.
        const db = new DatabaseSync(join(ctx.dir, "state/piton.db"), { timeout: 5000 });
        db.exec("UPDATE tracker_items SET status = 'x' WHERE reference = '#12'");
        await refused(/can't be read/);
        db.exec("PRAGMA foreign_keys = OFF; UPDATE tracker_items SET status = NULL, id = 'x' WHERE reference = '#12'; UPDATE workflow_entities SET tracker_item = 'x' WHERE tracker_item = 'github:acme/app#12'");
        await refused(/can't be read/);
        // Nor is one whose kind can't be read, when the user starts it.
        db.exec("UPDATE workflow_entities SET shape = 'x' WHERE tracker_item = 'github:acme/app#10'");
        const target = newSession(ctx.source, "new_worker", "host", item(10));
        assert.match((await c.reqRaw("session.create", { target, text: "#10", title: "Work 10" })).error, /recorded of it can't be read/);
        assert.deepEqual(at.server.seen, []);
        db.close();
        c.close();
        at.server.close();
    },

    // What a project proposes is told from its settings files alone.
    async "fnox isn't started to tell what a project proposes"(ctx) {
        const at = await pointed(ctx);
        const c = connect(ctx);
        const project = await projectID(c, ctx.source);
        c.close();
        const [bin, mark] = [join(ctx.dir, "bin"), join(ctx.dir, "fnox-ran")];
        mkdirSync(bin);
        writeFileSync(join(bin, "fnox"), `#!/bin/sh\necho "$*" >> "${mark}"\ncase "$*" in "proxy rules") echo 'No [proxy] configuration found' >&2; exit 1 ;; esac\n`);
        chmodSync(join(bin, "fnox"), 0o755);
        const host = join(ctx.dir, "config/config.host.toml");
        await ctx.restart(() => {
            writeFileSync(host, readFileSync(host, "utf8").replace(/(\[integrations\.fnox\]\nenabled = true\n)command = .*\n/, "$1"));
            ctx.env = { ...ctx.env, PATH: `${bin}:${ctx.env.PATH ?? process.env.PATH}` };
        });
        assert.doesNotMatch(readFileSync(host, "utf8"), /command = \["[^"]*\/fnox"\]/);
        const again = connect(ctx);
        const list = async () => (await again.reqRaw("tracker.issues", { project, list: "recent" })).error;
        assert.match(await list(), /hasn't asked you yet/);
        const [{ id }] = (await status(ctx)).subjects;
        assert.equal((await cli(ctx, ["agreements", "allow", id])).code, 0);
        assert.doesNotMatch(await list(), /hasn't asked you yet/);
        assert.ok(!existsSync(mark), existsSync(mark) && readFileSync(mark, "utf8"));
        // The control: looking at the project's trust starts it.
        await cli(ctx, ["trust", "status"]);
        assert.ok(existsSync(mark), "the daemon doesn't find it");
        again.close();
        at.server.close();
    },

    // A project like most: its forge is where its clone came from.
    async "an ordinary github.com project is asked nothing"(ctx) {
        const text = '[forge]\nprovider = "github"\nmcp_server = "gh"\nrepository = { owner = "acme", repo = "app" }\n';
        committed(ctx, text);
        mcp(join(ctx.source, ".piton/mcp.json"), "PITON_E2E_UNSET");
        await trust(ctx);
        git(ctx.source, "remote", "set-url", "origin", "git@github.com:acme/app.git");
        const c = connect(ctx);
        assert.deepEqual((await status(ctx)).subjects, []);
        // Its pull requests are offered with the workflows off too.
        committed(ctx, `${text}[workflows]\nenabled = false\n`);
        assert.equal((await c.req("project.open", { project: ctx.source })).project.tracker, "available");
        assert.match((await recent(c, ctx.source)).error, /PITON_E2E_UNSET isn't set/);
        committed(ctx, text);
        const reply = await recent(c, ctx.source);
        assert.match(reply.error, /PITON_E2E_UNSET isn't set/, "it went on to the token, as before");
        const { key } = await started(c, ctx);
        await sleep(500);
        assert.ok(!c.lines.some((l) => l.session === key && JSON.stringify(l).includes("piton:agreement:")));
        c.close();
    },
}, runWorker);
