// End-to-end tests of private files (`project/private_files.rs`) against a sandboxed agent: what it can change around them
// never sends a write of the daemon's elsewhere, or into Git's reach.
// Usage (in cli/): cargo build && node tests/e2e/private-files-host.mjs, or `mise run cli:test:host`.
import { lstatSync, mkdirSync, readFileSync, readdirSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { piton, requireHost } from "./config.mjs";
import { PLAN, SETTINGS, excluded, read, writing } from "./private-files-fixture.mjs";
import { agentRequest, git, runTests, sleep } from "./worker-fixture.mjs";

requireHost(piton, "private-files-host.mjs", "it launches pi in the real sandbox, and sandboxes don't nest");

/// A sandboxed session at the source, and a folder it can write that's none of the project's.
async function sandboxed(ctx) {
    const outside = join(ctx.dir, "outside");
    mkdirSync(outside);
    writeFileSync(join(outside, "theirs"), "theirs\n");
    const untouched = () => {
        assert.deepEqual(readdirSync(outside), ["theirs"]);
        assert.equal(readFileSync(join(outside, "theirs"), "utf8"), "theirs\n");
    };
    return { s: await writing(ctx, "sandbox"), outside, untouched };
}
const isLink = (path) => lstatSync(path).isSymbolicLink();

await runTests({
    async "an exclude file the agent made a link isn't written through"(ctx) {
        const { s, outside, untouched } = await sandboxed(ctx);
        const exclude = join(ctx.source, ".git/info/exclude");
        await s.bash(`mkdir -p .git/info; rm -f .git/info/exclude; ln -s '${outside}/theirs' .git/info/exclude`);
        assert.ok(isLink(exclude), "the agent can do that");
        assert.equal((await s.always("cargo")).outcome, "approved");
        await s.noticed(/Couldn't save the permission rule: can't add/);
        assert.equal(read(join(ctx.source, SETTINGS)), null);
        untouched();
        s.close();
    },

    async "work files aren't written through a link the agent put in their folder's place"(ctx) {
        const { s, outside, untouched } = await sandboxed(ctx);
        const local = join(ctx.source, ".piton/.local");
        const file = { path: join(ctx.source, PLAN), content: "a plan" };
        const pending = agentRequest(s.relay, s.token, { type: "save", title: "Save this?", asker: { kind: "extension" }, files: [file] });
        const asked = await s.question();
        // While the user decides. The run goes on beside the question.
        await s.c.req("session.send", { session: s.key, message_id: "swap", text: `bash rm -rf .piton/.local; ln -s '${outside}' .piton/.local; mkdir -p .piton/.local/work/P-1; ls -ld .piton/.local` });
        for (let i = 0; i < 200 && !lstatSync(local, { throwIfNoEntry: false })?.isSymbolicLink(); i++) await new Promise((r) => setTimeout(r, 50));
        const swapped = lstatSync(local, { throwIfNoEntry: false })?.isSymbolicLink() ?? false;
        await s.c.answer(s.key, asked, "once");
        const outcome = await pending;
        console.log(`     the agent ${swapped ? "can" : "can't"} put a link there; the save: ${JSON.stringify(outcome)}`);
        if (swapped) assert.notEqual(outcome.outcome, "saved");
        assert.equal(read(join(outside, "work/P-1/plan.md")), null);
        assert.equal(readFileSync(join(outside, "theirs"), "utf8"), "theirs\n");
        if (!swapped) untouched();
        s.close();
    },

    async "settings the agent staged, or a rule it added, stop the save"(ctx) {
        const { s } = await sandboxed(ctx);
        await s.bash("printf '!/.piton/*.local.*\\n' >> .gitignore");
        assert.equal((await s.always("cargo")).outcome, "approved");
        await s.noticed(/brings it back/);
        assert.deepEqual([read(join(ctx.source, SETTINGS)), excluded(ctx)], [null, 0]);
        await s.bash("git checkout .gitignore; h=$(echo x | git hash-object -w --stdin); git update-index --add --cacheinfo 100644,$h,.PITON/config.LOCAL.toml");
        assert.match(git(ctx.source, "ls-files"), /\.PITON\/config\.LOCAL\.toml/);
        assert.equal((await s.always("mise")).outcome, "approved");
        await s.noticed(/it's in Git/);
        assert.equal(read(join(ctx.source, SETTINGS)), null);
        s.close();
    },

    // The same with a save of several files: nothing of it is written, and Git has nothing new.
    async "what the agent changed stops a save of several files too"(ctx) {
        const { s, outside, untouched } = await sandboxed(ctx);
        const secret = '{"a": "private"}';
        const changes = [
            ["the exclude file is a link", `mkdir -p .git/info; rm -f .git/info/exclude; ln -s '${outside}/theirs' .git/info/exclude`, /can't add/, "rm .git/info/exclude"],
            ["a rule brings it back", "printf '!/.piton/*.local.*\\n' >> .gitignore", /brings it back/, "git checkout .gitignore"],
            ["it's staged", "h=$(echo x | git hash-object -w --stdin); git update-index --add --cacheinfo 100644,$h,.piton/mcp.local.json", /is in Git/, "git reset -q"],
        ];
        for (const [what, change, reason, undo] of changes) {
            await s.bash(change);
            const before = git(ctx.source, "ls-files", "--stage");
            const saved = await s.save([["notes.txt", "x"], [".piton/mcp.local.json", secret]]);
            assert.equal(saved.outcome, "failed", `${what}: ${JSON.stringify(saved)}`);
            assert.match(saved.reason, reason, what);
            assert.deepEqual([read(join(ctx.source, "notes.txt")), read(join(ctx.source, ".piton/mcp.local.json"))], [null, null], what);
            assert.equal(git(ctx.source, "ls-files", "--stage"), before, what);
            writeFileSync(join(ctx.dir, "secret"), secret);
            const object = git(ctx.source, "hash-object", join(ctx.dir, "secret"));
            assert.throws(() => git(ctx.source, "cat-file", "-e", object), what);
            await s.bash(undo);
        }
        untouched();
        // With nothing in the way, it's saved.
        assert.equal((await s.save([["notes.txt", "x"], [".piton/mcp.local.json", secret]])).outcome, "saved");
        s.close();
    },

    // The settings are a link into another folder of the checkout. While the user decides, the agent puts a link outside in
    // place of a folder on the way there.
    async "an approved write to linked settings isn't sent elsewhere"(ctx) {
        const real = join(ctx.source, "dotfiles/app");
        mkdirSync(real, { recursive: true });
        writeFileSync(join(real, "mine.toml"), "");
        writeFileSync(join(ctx.source, ".gitignore"), "/.piton/.local\n/.piton/*.local.*\n/dotfiles\n");
        symlinkSync(join(real, "mine.toml"), join(ctx.source, ".piton/mcp.local.json"));
        const { s, outside, untouched } = await sandboxed(ctx);
        mkdirSync(join(outside, "../elsewhere/app"), { recursive: true });
        const elsewhere = join(outside, "../elsewhere/app/mine.toml");
        writeFileSync(elsewhere, "");
        const pending = agentRequest(s.relay, s.token, { type: "write", path: join(ctx.source, ".piton/mcp.local.json"), content: "{}" });
        const asked = await s.question();
        await s.c.req("session.send", { session: s.key, message_id: "swap", text: `bash mv dotfiles away; ln -s '${join(outside, "../elsewhere")}' dotfiles` });
        const swapped = () => lstatSync(join(ctx.source, "dotfiles"), { throwIfNoEntry: false })?.isSymbolicLink() ?? false;
        for (let i = 0; i < 100 && !swapped(); i++) await sleep(50);
        await s.c.answer(s.key, asked, "once");
        const outcome = await pending;
        console.log(`     the agent ${swapped() ? "can" : "can't"} put a link there; the write: ${JSON.stringify(outcome).slice(0, 300)}`);
        assert.equal(readFileSync(elsewhere, "utf8"), "", "nothing arrived there");
        if (swapped()) assert.equal(outcome.outcome, "refused");
        untouched();
        s.close();
    },

    // The daemon can write in `.git`: only in this project's.
    async "a Git folder the agent points elsewhere isn't written to"(ctx) {
        const other = join(ctx.dir, "other");
        mkdirSync(other);
        git(other, "init", "-q");
        const before = read(join(other, ".git/info/exclude"));
        const { s } = await sandboxed(ctx);
        await s.bash(`mkdir -p inner/.piton && echo 'gitdir: ${other}/.git' > inner/.git`);
        const saved = await s.save([["inner/.piton/config.local.toml", "a = 1\n"]]);
        console.log(`     the agent's own .git file: ${JSON.stringify(saved).slice(0, 300)}`);
        assert.equal(saved.outcome, "failed");
        assert.equal(read(join(other, ".git/info/exclude")), before);
        assert.equal(read(join(ctx.source, "inner/.piton/config.local.toml")), null);
        s.close();
    },

    // Where the content waits for its name is closed to the agent, so what the user approved can't be changed there.
    async "the agent can't write beside the settings"(ctx) {
        const { s } = await sandboxed(ctx);
        await s.bash("mkdir -p .piton/.piton-1-1/.git; echo x > .piton/.piton-1-1/.git/config.local.toml; echo x > .piton/x");
        assert.deepEqual(readdirSync(join(ctx.source, ".piton")).sort(), [".local", "config.toml"]);
        s.close();
    },
});
