// End-to-end tests of private files (`project/private_files.rs`): every way the daemon and the CLI write a project's local
// settings or work files leaves nothing for Git to commit, or writes nothing and says why.
// Usage (in cli/): cargo build && node tests/e2e/private-files.mjs, or `mise run cli:test:sockets`.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { runCases } from "./cases.mjs";
import { piton, pitonArgs } from "./config.mjs";
import { PLAN, RULE, SETTINGS, commitsNothingPrivate, excluded, read, writing } from "./private-files-fixture.mjs";
import { agentRequest, cli, git, runWorker, sleep } from "./worker-fixture.mjs";

const at = (ctx, path) => join(ctx.source, path);

/// The dialogs `piton attach` gets for the session at the source, as pi.nvim does.
function editor(ctx) {
    const child = spawn(piton, pitonArgs(ctx.dir, ["attach"]), { cwd: ctx.source, env: ctx.env, stdio: ["pipe", "pipe", "ignore"] });
    const dialogs = [];
    let buf = "";
    child.stdout.on("data", (chunk) => {
        buf += chunk;
        const lines = buf.split("\n");
        buf = lines.pop();
        for (const line of lines.filter((l) => l.trim())) {
            const record = JSON.parse(line);
            if (record.type === "extension_ui_request" && record.method === "select") dialogs.push(record);
        }
    });
    return {
        async dialog(id) {
            for (let i = 0; i < 300; i++) {
                const found = dialogs.find((d) => d.id === id || d.id.startsWith(id));
                if (found) return found;
                await sleep(50);
            }
            assert.fail(`no dialog ${id}: ${JSON.stringify(dialogs).slice(0, 600)}`);
        },
        respond: (id, value) => child.stdin.write(JSON.stringify({ type: "extension_ui_response", id, value }) + "\n"),
        close: () => child.stdin.end(),
    };
}

await runCases({
    async "an always answer is saved where Git ignores it, and the user is told once"(ctx) {
        const s = await writing(ctx);
        assert.equal((await s.always("cargo")).outcome, "approved");
        await s.noticed(/^Added `\/\.piton\/\*\.local\.\*` to .*\.git\/info\/exclude/);
        assert.equal((await s.always("mise")).outcome, "approved");
        assert.match(read(at(ctx, SETTINGS)), /bash\(cargo x[^]*bash\(mise x/);
        assert.equal(excluded(ctx), 1);
        assert.equal(s.notices().filter((text) => text.startsWith("Added")).length, 1);
        commitsNothingPrivate(ctx.source);
        s.close();
    },

    async "what can't be saved is said, and the answer still holds"(ctx) {
        const s = await writing(ctx);
        // A line of the repository's own brings the file back.
        writeFileSync(at(ctx, ".gitignore"), "!/.piton/*.local.*\n");
        assert.equal((await s.always("cargo")).outcome, "approved");
        await s.noticed(/Couldn't save the permission rule: .*\.gitignore, line 1, brings it back/);
        // It holds for this session, unasked. Another session asks.
        assert.equal((await s.repeat("cargo")).outcome, "approved");
        const other = await writing(ctx);
        const asked = other.repeat("cargo");
        await other.c.answer(other.key, await other.question(), "deny", { reason: "no" });
        assert.equal((await asked).outcome, "denied");
        other.close();
        // It's in Git.
        writeFileSync(at(ctx, ".gitignore"), "/.piton/.local\n");
        writeFileSync(at(ctx, SETTINGS), "# theirs\n");
        git(ctx.source, "add", "-f", SETTINGS);
        assert.equal((await s.always("mise")).outcome, "approved");
        await s.noticed(/Couldn't save the permission rule: .*it's in Git/);
        assert.equal(read(at(ctx, SETTINGS)), "# theirs\n");
        assert.equal(excluded(ctx), 0, "no line that wouldn't help");
        s.close();
    },

    async "the user's own change while they're asked stays"(ctx) {
        const s = await writing(ctx);
        writeFileSync(at(ctx, SETTINGS), "[sessions]\nmax_working = 1\n");
        const theirs = "[sessions]\nmax_working = 9\n";
        const changes = [
            { type: "config_set", level: "repository", local: true, changes: { "sessions.max_working": 2 } },
            { type: "write", path: at(ctx, SETTINGS), content: "[sessions]\nmax_working = 3\n" },
        ];
        for (const change of changes) {
            writeFileSync(at(ctx, SETTINGS), "[sessions]\nmax_working = 1\n");
            const pending = agentRequest(s.relay, s.token, change);
            const asked = await s.question();
            writeFileSync(at(ctx, SETTINGS), theirs);
            await s.c.answer(s.key, asked, "once");
            const reply = await pending;
            assert.equal(reply.outcome, "refused", change.type);
            assert.match(reply.reason, /changed meanwhile/, change.type);
            assert.equal(read(at(ctx, SETTINGS)), theirs, change.type);
        }
        s.close();
    },

    // Protected by a link to it, it could be renamed. Its rules would be gone with it.
    async "Git's own exclude file never becomes a private file"(ctx) {
        const exclude = at(ctx, ".git/info/exclude");
        mkdirSync(at(ctx, ".git/info"), { recursive: true });
        writeFileSync(exclude, `${RULE}\n`);
        symlinkSync(exclude, at(ctx, ".piton/rules"));
        const s = await writing(ctx);
        const to = at(ctx, ".piton/more.local.md");
        const reply = await agentRequest(s.relay, s.token, { type: "rename", from: exclude, to });
        assert.equal(reply.outcome, "refused");
        assert.match(reply.reason, /info\/exclude .*one of Git's own files.*more\.local\.md.*write the new file instead/);
        assert.deepEqual([read(exclude), read(to)], [`${RULE}\n`, null]);
        s.close();
    },

    async "a save, a rename, and a configuration change go the same way"(ctx) {
        const s = await writing(ctx);
        const mcp = ".piton/mcp.local.json";
        // A work file isn't ignored unless the repository says so; no line is added for it.
        writeFileSync(at(ctx, ".gitignore"), "");
        const refused = await s.save([[PLAN, "a plan"]]);
        assert.deepEqual([refused.outcome, refused.left], ["failed", []]);
        assert.match(refused.reason, /\/\.piton\/\.local/);
        assert.equal(read(at(ctx, PLAN)), null);
        assert.equal(read(at(ctx, ".git/info/exclude"))?.includes(".piton") ?? false, false);
        // Its rule has to be there first. Then it's written, and so are settings, with a rule that hides more.
        const rules = "/.piton/.local\n";
        const together = await s.save([[PLAN, "a plan"], [".gitignore", rules]]);
        assert.equal(together.outcome, "failed");
        assert.match(together.reason, /save .*\.gitignore first, by itself/);
        assert.deepEqual([read(at(ctx, PLAN)), read(at(ctx, ".gitignore"))], [null, ""]);
        assert.equal((await s.save([[".gitignore", rules]])).outcome, "saved");
        const saved = await s.save([[PLAN, "a plan"], [mcp, "{}"], [".gitignore", `${rules}/more\n`]]);
        assert.equal(saved.outcome, "saved", JSON.stringify(saved));
        assert.equal(saved.files.length, 3);
        // One that could show them is refused before anyone is asked.
        for (const [path, content] of [[".gitignore", `${rules}/more\n!/.piton/*.local.*\n`], [".gitignore", "/more\n"], [".piton/.gitignore", "x\n"]]) {
            const shows = await s.unasked([[mcp, "{1}"], [path, content]]);
            assert.equal(shows.outcome, "refused", JSON.stringify(shows));
            assert.match(shows.reason, /save .*\.gitignore first, by itself/);
        }
        assert.deepEqual([read(at(ctx, PLAN)), read(at(ctx, mcp)), excluded(ctx)], ["a plan", "{}", 1]);
        commitsNothingPrivate(ctx.source);

        // A rename to a private name.
        writeFileSync(at(ctx, ".git/info/exclude"), "");
        writeFileSync(at(ctx, ".piton/extra.md"), "x");
        const rename = { type: "rename", from: at(ctx, ".piton/extra.md"), to: at(ctx, ".piton/POLICIES.local.md") };
        assert.deepEqual(await s.asks(rename), { type: "rename", outcome: "done" });
        assert.equal(excluded(ctx), 1);
        commitsNothingPrivate(ctx.source);

        // Refused once it's approved, it changes nothing, the exclude file included.
        writeFileSync(at(ctx, ".git/info/exclude"), "");
        writeFileSync(at(ctx, ".piton/extra.md"), "x");
        const late = agentRequest(s.relay, s.token, { ...rename, to: at(ctx, ".piton/late.local.md") });
        const lateAsked = await s.question();
        writeFileSync(at(ctx, ".piton/late.local.md"), "theirs");
        await s.c.answer(s.key, lateAsked, "once");
        const lateReply = await late;
        assert.equal(lateReply.outcome, "refused");
        assert.match(lateReply.reason, /already exists/);
        assert.deepEqual(
            [read(at(ctx, ".piton/extra.md")), read(at(ctx, ".piton/late.local.md")), read(at(ctx, ".git/info/exclude"))],
            ["x", "theirs", ""],
        );
        rmSync(at(ctx, ".piton/late.local.md"));
        // A folder in the source's place by then.
        const folder = agentRequest(s.relay, s.token, { ...rename, to: at(ctx, ".piton/late.local.md") });
        const folderAsked = await s.question();
        rmSync(at(ctx, ".piton/extra.md"));
        mkdirSync(at(ctx, ".piton/extra.md"));
        await s.c.answer(s.key, folderAsked, "once");
        const folderReply = await folder;
        assert.equal(folderReply.outcome, "refused");
        assert.match(folderReply.reason, /isn't a file or a symlink/);
        assert.equal(read(at(ctx, ".git/info/exclude")), "");
        rmSync(at(ctx, ".piton/extra.md"), { recursive: true });

        // The rename would take away the rule that hides the file.
        writeFileSync(at(ctx, ".piton/.gitignore"), "*.local.*\n.gitignore\n");
        const rule = await agentRequest(s.relay, s.token, { type: "rename", from: at(ctx, ".piton/.gitignore"), to: at(ctx, ".piton/notes.local.md") });
        assert.equal(rule.outcome, "refused");
        assert.match(rule.reason, /\.piton\/\.gitignore tells Git what to ignore.*notes\.local\.md.*write the new file instead/);
        assert.ok(existsSync(at(ctx, ".piton/.gitignore")));
        rmSync(at(ctx, ".piton/.gitignore"));

        // The agent's own tool for settings.
        const change = { type: "config_set", level: "repository", local: true, changes: { "sessions.max_working": 3 } };
        writeFileSync(at(ctx, ".git/info/exclude"), "");
        assert.equal((await s.asks(change)).outcome, "approved");
        const written = read(at(ctx, SETTINGS));
        assert.match(written, /max_working = 3/);
        assert.equal(excluded(ctx), 1);
        commitsNothingPrivate(ctx.source);

        // One that's in Git is refused.
        const blob = git(ctx.source, "hash-object", "-w", ".gitignore");
        for (const file of [".piton/x.local.md", SETTINGS]) git(ctx.source, "update-index", "--add", "--cacheinfo", `100644,${blob},${file}`);
        writeFileSync(at(ctx, ".piton/extra.md"), "x");
        const again = await s.asks({ ...rename, to: at(ctx, ".piton/x.local.md") });
        assert.equal(again.outcome, "refused");
        assert.match(again.reason, /x\.local\.md is in Git/);
        // Whose the file is (`config/read/ownership.rs`) refuses this one before anyone is asked.
        const set = await agentRequest(s.relay, s.token, { ...change, changes: { "sessions.max_working": 4 } });
        assert.equal(set.outcome, "refused");
        const files = await s.save([[".gitignore", `${rules}/more\n/changed\n`], [SETTINGS, "[sessions]\nmax_working = 2\n"]]);
        assert.equal(files.outcome, "failed");
        assert.deepEqual([read(at(ctx, ".gitignore")), read(at(ctx, SETTINGS))], [`${rules}/more\n`, written], "all or none");
        s.close();
    },

    // An editor's diff view writes a file itself as the user accepts: a private one is only answered there.
    async "an editor answers a private file's write, and only the daemon writes it"(ctx) {
        const s = await writing(ctx);
        writeFileSync(at(ctx, SETTINGS), "# theirs\n");
        git(ctx.source, "add", "-f", SETTINGS);
        // Linked, and asked for where it really is, it's as private.
        const target = join(realpathSync(ctx.dir), "linked.json");
        writeFileSync(target, "{}");
        for (const path of [at(ctx, SETTINGS), at(ctx, ".piton/mcp.json")]) {
            const nvim = editor(ctx);
            const pending = agentRequest(s.relay, s.token, { type: "write", path, content: "[sessions]\nmax_working = 2\n" });
            const asked = await s.question();
            const dialog = await nvim.dialog(asked.id);
            const isPrivate = path.endsWith(SETTINGS);
            assert.equal(dialog.title.startsWith("{"), !isPrivate, "the diff view's format");
            if (isPrivate) assert.ok(dialog.title.includes("+max_working = 2"), dialog.title);
            s.c.answered.add(asked.id);
            nvim.respond(dialog.id, isPrivate ? dialog.options.find((o) => o === "Write") : JSON.stringify({ result: "Accepted" }));
            const outcome = await pending;
            assert.equal(outcome.outcome, isPrivate ? "refused" : "approved", JSON.stringify(outcome));
            nvim.close();
        }
        assert.equal(read(at(ctx, SETTINGS)), "# theirs\n");
        s.close();
    },

    async "piton config set does it too, whatever repository its environment names"(ctx) {
        const other = join(ctx.dir, "other");
        mkdirSync(other);
        git(other, "init", "-q");
        const set = (value, env = {}) =>
            cli({ ...ctx, env: { ...ctx.env, ...env } }, ["config", "set", "sessions.max_working", String(value), "--local"]);
        const first = await set(2, { GIT_DIR: join(other, ".git"), GIT_INDEX_FILE: join(other, "index") });
        assert.equal(first.code, 0, first.out);
        assert.match(first.err, /^Added `/);
        assert.equal((await set(3)).err, "");
        assert.equal(excluded(ctx), 1);
        assert.doesNotMatch(read(join(other, ".git/info/exclude")) ?? "", /piton/);
        commitsNothingPrivate(ctx.source);
        writeFileSync(at(ctx, ".gitignore"), `!${RULE}\n`);
        const refused = await set(4);
        assert.notEqual(refused.code, 0);
        assert.match(refused.out, /brings it back/);
        assert.match(read(at(ctx, SETTINGS)), /max_working = 3/);
        // A new file is as private as the user's shell makes them.
        rmSync(at(ctx, SETTINGS));
        writeFileSync(at(ctx, ".gitignore"), "");
        const umask = process.umask(0o077);
        try {
            assert.equal((await set(5)).code, 0);
        } finally {
            process.umask(umask);
        }
        assert.equal(statSync(at(ctx, SETTINGS)).mode & 0o777, 0o600);
    },

    async "nothing is written through a link in the work files' place"(ctx) {
        const s = await writing(ctx);
        const outside = join(ctx.dir, "outside");
        mkdirSync(outside);
        for (const part of [".piton/.local", ".piton/.local/work"]) {
            mkdirSync(at(ctx, ".piton/.local/work"), { recursive: true });
            renameSync(at(ctx, part), join(ctx.dir, "away"));
            symlinkSync(outside, at(ctx, part));
            const reply = await agentRequest(s.relay, s.token, {
                type: "save",
                title: "Save this?",
                asker: { kind: "extension" },
                files: [{ path: at(ctx, PLAN), content: "a plan" }],
            });
            assert.equal(reply.outcome, "refused", JSON.stringify(reply));
            assert.deepEqual(readdirSync(outside), []);
            renameSync(at(ctx, part), join(ctx.dir, `link-${part.length}`));
            renameSync(join(ctx.dir, "away"), at(ctx, part));
        }
        // Swapped while the user decides.
        const pending = agentRequest(s.relay, s.token, {
            type: "save",
            title: "Save this?",
            asker: { kind: "extension" },
            files: [{ path: at(ctx, PLAN), content: "a plan" }],
        });
        const asked = await s.question();
        renameSync(at(ctx, ".piton/.local"), join(ctx.dir, "away"));
        symlinkSync(outside, at(ctx, ".piton/.local"));
        await s.c.answer(s.key, asked, "once");
        assert.notEqual((await pending).outcome, "saved");
        assert.deepEqual(readdirSync(outside), []);
        s.close();
    },

    // They would be lost with it.
    async "a worker's session saves no work file in the worker itself"(ctx) {
        const made = await cli(ctx, ["worker", "create", "fix", "--json"]);
        assert.equal(made.code, 0, made.err || made.out);
        const worker = made.json.worker.path;
        const link = join(worker, ".piton/.local");
        const s = await writing(ctx, "host", { worker: "fix" });
        const refused = async (why, reason) => {
            const reply = await s.unasked([[PLAN, "a plan"]], worker);
            assert.equal(reply.outcome, "refused", why);
            assert.match(reply.reason, reason, why);
            assert.equal(read(at(ctx, PLAN)), null, why);
        };
        await refused("its source's files aren't its to save", /neither a protected file of this session nor one in its checkout/);
        rmSync(link);
        await refused("no link", /isn't linked to its source's/);
        mkdirSync(link);
        await refused("a folder of its own", /isn't linked to its source's/);
        assert.deepEqual(readdirSync(link), []);
        s.close();
    },

    async "a start whose answer can't be saved is allowed once"(ctx) {
        const s = await writing(ctx);
        writeFileSync(at(ctx, ".gitignore"), `!${RULE}\n`);
        const start = (kind, more) => s.asks({ type: "session_start", work: { kind: "prompt", text: "env", title: "Started" } }, kind, more);
        assert.equal((await start("always", { fields: { scope: { option: "project" } } })).type, "session_started");
        await s.noticed(/Allowed this time, but it couldn't be saved: .*brings it back/);
        assert.equal(read(at(ctx, SETTINGS)), null);
        assert.notEqual((await start("deny", { reason: "no" })).type, "session_started", "asked again");
        s.close();
    },

    async "a new worker has no copy of the local settings, whatever its branch ignores"(ctx) {
        writeFileSync(at(ctx, SETTINGS), "# private\n");
        const create = async (name) => {
            const made = await cli(ctx, ["worker", "create", name, "--json"]);
            assert.equal(made.code, 0, made.err || made.out);
            return made.json.worker.path;
        };
        // Its branch has no rule.
        const without = await create("none");
        assert.ok(!existsSync(join(without, SETTINGS)));
        commitsNothingPrivate(without);
        writeFileSync(at(ctx, ".gitignore"), `/apps/.build\n/.piton/.local\n${RULE}\n`);
        git(ctx.source, "commit", "-qam", "rule");
        git(ctx.source, "push", "-q");
        const worker = await create("one");
        assert.ok(existsSync(join(worker, ".piton/config.toml")) && !existsSync(join(worker, SETTINGS)));
        writeFileSync(join(worker, ".gitignore"), "/.piton/.local\n");
        commitsNothingPrivate(worker);
        // One that Git has is the clone's as Git has it.
        git(ctx.source, "add", "-f", SETTINGS);
        git(ctx.source, "commit", "-qm", "theirs");
        git(ctx.source, "push", "-q");
        writeFileSync(at(ctx, SETTINGS), "# private\n# and more\n");
        const tracked = await create("two");
        assert.equal(read(join(tracked, SETTINGS)), "# private\n");
        assert.equal(git(tracked, "status", "--porcelain"), "");
    },

    // It would get a copy, under a name nobody knows to be private.
    async "settings linked to a file in the checkout stop a new worker"(ctx) {
        writeFileSync(at(ctx, "mine.json"), "{}");
        symlinkSync("../mine.json", at(ctx, ".piton/mcp.local.json"));
        const create = () => cli(ctx, ["worker", "create", "linked", "--json"]);
        const refused = await create();
        assert.notEqual(refused.code, 0);
        for (const part of ["mcp.local.json", "mine.json", "out of the checkout"]) assert.ok(`${refused.out}${refused.err}`.includes(part), part);
        assert.ok(!existsSync(`${ctx.source}.workers/linked`), "nothing is left");
        assert.equal(read(at(ctx, "mine.json")), "{}");
        // Moved out, it's in no worker.
        renameSync(at(ctx, "mine.json"), join(ctx.dir, "mine.json"));
        rmSync(at(ctx, ".piton/mcp.local.json"));
        symlinkSync(join(ctx.dir, "mine.json"), at(ctx, ".piton/mcp.local.json"));
        const made = await create();
        assert.equal(made.code, 0, made.err || made.out);
        assert.ok(!existsSync(join(made.json.worker.path, ".piton/mcp.local.json")));
    },
}, runWorker);
