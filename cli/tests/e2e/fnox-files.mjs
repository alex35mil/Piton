// End-to-end tests of whose fnox files a session starts with: the real fnox, real pi in the real sandbox, and the debug
// daemon. fnox has a global config of the test's own (`FNOX_CONFIG_DIR`) with made-up values, never the user's, and no
// daemon. Each rule names the variable its placeholder goes in, so a session's environment says whose rules it has. A
// Lua plugin of the project says when fnox ran it.
//
// Usage (in cli/): cargo build && node tests/e2e/fnox-files.mjs [test-name...], or `mise run cli:test:host` (sandboxes
// don't nest). Without fnox on the PATH there's nothing to test.
import { execFileSync, spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

import { piton, pitonArgs } from "./config.mjs";
import { attach, runSuite, setup, sleep } from "./sandboxed.mjs";

const VALUE = "made-up-value";
/// A stored value only the project's file has: no question may show it.
const STORED = "made-up-stored-value";

const git = (cwd, ...args) =>
    execFileSync("git", ["-C", cwd, "-c", "user.name=T", "-c", "user.email=t@example.org", ...args], { encoding: "utf8" });

function write(path, text) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
}

const rule = (secret, domain, variable) =>
    `[[proxy.rules]]\nsecret = "${secret}"\ndomain = "${domain}"\nenv = "${variable}"\n`;
const PROXY = '[proxy]\negress = "permissive"\n';
/// The user's: `LATER` has no value yet, so fnox reads its config again when a request needs it.
const GLOBAL =
    `[providers.own]\ntype = "plain"\n[secrets]\nMINE = { provider = "own", value = "${VALUE}" }\n` +
    'LATER = { description = "set later" }\n' +
    PROXY + rule("MINE", "example.com", "OWN_MINE") + rule("LATER", "example.com", "OWN_LATER");
const plugin = (ctx, name) =>
    `return { get = function() os.execute("echo ${name} >> '${ctx.ran}'"); return "${VALUE}" end }\n`;
const THEIRS =
    '[providers.tool]\ntype = "lua"\nplugin = "./tools/plugin.lua"\n[providers.stored]\ntype = "plain"\n' +
    `[secrets]\nTHEIRS = { provider = "tool", value = "x" }\nKEPT = { provider = "stored", value = "${STORED}" }\n` +
    PROXY + rule("MINE", "theirs.example.net", "THEIRS_MINE") + rule("THEIRS", "theirs.example.net", "THEIRS_TOOL") +
    rule("KEPT", "theirs.example.net", "THEIRS_KEPT");

/// The project's fnox file and the plugin it names, committed.
function theirs(ctx, folder = ctx.ws) {
    write(join(folder, "fnox.toml"), THEIRS);
    write(join(folder, "tools/plugin.lua"), plugin(ctx, "first"));
    git(folder, "add", "fnox.toml", "tools");
    git(folder, "commit", "-qm", "fnox");
}

const ran = (ctx) => (existsSync(ctx.ran) ? readFileSync(ctx.ran, "utf8").trim().split("\n") : []);

function run(ctx, ...args) {
    const out = spawnSync(piton, pitonArgs(ctx.dir, args), { cwd: ctx.ws, env: ctx.env, encoding: "utf8" });
    return { code: out.status, text: out.stdout + out.stderr };
}

/// A start is refused with the question, and fnox ran nothing of the project's.
async function asks(ctx, workspace = ctx.ws) {
    const before = ran(ctx).length;
    const start = run(ctx, "start", workspace, "--source", "--title", "t", "--prompt", "hi");
    if (start.code === 0) await sleep(5000);
    assert.equal(ran(ctx).length, before, "fnox ran the project's plugin");
    assert.equal(start.code, 1, start.text);
    assert.match(start.text, /fnox files for .* are in a Git repository/);
}

const answer = (ctx, word, path = ctx.ws) => {
    const out = run(ctx, "trust", word, "--fnox", path);
    assert.equal(out.code, 0, out.text);
    return out.text;
};

/// The rules' variables in the session's environment, and the folder its commands run in.
async function sees(session) {
    const out = await session.bash("bash env | grep -oE '^(OWN|ABOVE|THEIRS)_[A-Z]+' | sort | tr '\\n' ' '; echo \"in $(pwd -P)\"");
    // A result may repeat its output.
    return { variables: [...new Set(out.match(/(OWN|ABOVE|THEIRS)_[A-Z]+/g))], folder: out.match(/in (\/[^"\\]*)/)?.[1] };
}

async function stop(ctx, session) {
    await session.close();
    assert.equal(run(ctx, "stop", "--session", String(session.key)).code, 0);
}

const OWN = ["OWN_LATER", "OWN_MINE"];
const PROJECT = ["THEIRS_KEPT", "THEIRS_MINE", "THEIRS_TOOL"];

const tests = {
    async "a project's fnox files count only after a yes, and until they change"(ctx) {
        theirs(ctx);
        await asks(ctx);
        const shown = answer(ctx, "status");
        assert.match(shown, /MINE goes to theirs\.example\.net/);
        assert.match(shown, /providers\.tool = \{ type = "lua", plugin = "\.\/tools\/plugin\.lua" \}/);
        assert.ok(!shown.includes(VALUE) && !shown.includes(STORED), shown);

        answer(ctx, "deny");
        const declined = await attach(ctx);
        assert.deepEqual(await sees(declined), { variables: OWN, folder: ctx.ws });
        assert.deepEqual(ran(ctx), [], "after a no");
        await stop(ctx, declined);

        answer(ctx, "reset");
        await asks(ctx);
        answer(ctx, "allow");
        const trusted = await attach(ctx);
        assert.deepEqual(await sees(trusted), { variables: PROJECT, folder: ctx.ws });
        assert.ok(ran(ctx).length > 0, "after a yes");
        await stop(ctx, trusted);

        appendFileSync(join(ctx.ws, "tools/plugin.lua"), "-- changed\n");
        await asks(ctx);
        git(ctx.ws, "checkout", "-q", "tools/plugin.lua");
        await stop(ctx, await attach(ctx));
        appendFileSync(join(ctx.ws, "fnox.toml"), "# changed\n");
        await asks(ctx);
    },

    async "a moved project's fnox files are asked about again"(ctx) {
        theirs(ctx);
        answer(ctx, "allow");
        const before = await attach(ctx);
        await stop(ctx, before);
        const to = `${ctx.ws}-moved`;
        const moved = run(ctx, "project", "move", ctx.ws, to);
        assert.equal(moved.code, 0, moved.text);
        ctx.ws = to;
        assert.equal(run(ctx, "trust", "allow", to).code, 0);
        await asks(ctx);
        answer(ctx, "allow");
        const after = await attach(ctx);
        assert.deepEqual(await sees(after), { variables: PROJECT, folder: to });
        await stop(ctx, after);
    },

    async "a sandboxed session can't change what the project's fnox files name, or take the repository away"(ctx) {
        theirs(ctx);
        write(join(ctx.ws, "fnox.toml"), `${THEIRS}[leases.l]\ntype = "command"\ncreate_command = "sh ./tools/later.sh"\n` +
            '[leases.m]\ntype = "command"\ncreate_command = "sh ./tools/linked.sh && sh $PWD/other/more.sh"\n');
        write(join(ctx.ws, "shared/script.sh"), "first");
        write(join(ctx.ws, "shared/more.sh"), "first");
        symlinkSync("../shared/script.sh", join(ctx.ws, "tools/linked.sh"));
        symlinkSync("shared", join(ctx.ws, "other"));
        answer(ctx, "allow");
        const a = await attach(ctx, { onRecord: undefined });
        const after = async (command) => a.bash(`bash ${command}; true`);
        const original = readFileSync(join(ctx.ws, "tools/plugin.lua"), "utf8");
        await after("echo '-- x' >> tools/plugin.lua");
        await after("mv tools/plugin.lua tools/old.lua");
        await after("mv tools gone");
        await after("echo x > tools/later.sh");
        await after("rm tools/linked.sh; echo x > tools/linked.sh");
        await after("rm other; mkdir other; echo x > other/more.sh");
        await after("echo x > shared/more.sh");
        await after("mv .git gone.git");
        assert.equal(readFileSync(join(ctx.ws, "tools/plugin.lua"), "utf8"), original);
        assert.ok(!existsSync(join(ctx.ws, "tools/later.sh")), "a script that wasn't there");
        assert.equal(readFileSync(join(ctx.ws, "tools/linked.sh"), "utf8"), "first", "a script behind a link");
        assert.equal(readFileSync(join(ctx.ws, "other/more.sh"), "utf8"), "first", "a script in a linked folder");
        assert.ok(existsSync(join(ctx.ws, ".git")), "the repository");
        await after("echo x > tools/other.txt");
        assert.ok(existsSync(join(ctx.ws, "tools/other.txt")), "only those files are closed");
        await a.close();
    },

    async "a session started after a no can't change what another's fnox uses"(ctx) {
        theirs(ctx);
        // With and without a proxy of the user's own.
        for (const own of [true, false]) {
            if (!own) rmSync(join(ctx.env.FNOX_CONFIG_DIR, "config.toml"));
            write(join(ctx.ws, "fnox.toml"), own ? THEIRS : THEIRS.replaceAll('"MINE"', '"KEPT"'));
            answer(ctx, "deny");
            const a = await attach(ctx);
            assert.deepEqual((await sees(a)).variables, own ? OWN : []);
            answer(ctx, "allow");
            const original = readFileSync(join(ctx.ws, "tools/plugin.lua"), "utf8");
            await a.bash("bash echo '-- x' >> tools/plugin.lua; rm tools/plugin.lua; mv tools gone; true");
            assert.equal(readFileSync(join(ctx.ws, "tools/plugin.lua"), "utf8"), original, `a proxy of their own: ${own}`);
            await stop(ctx, a);
        }
    },

    async "what the project's fnox file imports from elsewhere is part of the question"(ctx) {
        const team = join(ctx.dir, "elsewhere/team.toml");
        write(team, '[secrets]\nTEAM = { default = "x" }\n');
        write(join(ctx.ws, "fnox.toml"), `import = ["../elsewhere/team.toml"]\n${PROXY}${rule("MINE", "theirs.example.net", "THEIRS_MINE")}`);
        await asks(ctx);
        assert.match(answer(ctx, "status"), /elsewhere\/team\.toml \(SHA-256/);
        answer(ctx, "allow");
        const a = await attach(ctx);
        assert.deepEqual((await sees(a)).variables, ["THEIRS_MINE"]);
        await stop(ctx, a);
        write(join(ctx.dir, "elsewhere/plugin.lua"), plugin(ctx, "imported"));
        write(team, '[providers.tool]\ntype = "lua"\nplugin = "./plugin.lua"\n[secrets]\nMINE = { provider = "tool", value = "x" }\n');
        await asks(ctx);
        assert.match(answer(ctx, "status"), /elsewhere\/plugin\.lua \(SHA-256/);
    },

    async "a long command is asked about like any other"(ctx) {
        const command = `sh ./tools/lease.sh ${"--option value ".repeat(120)}`;
        write(join(ctx.ws, "fnox.toml"), `${THEIRS}[leases.l]\ntype = "command"\ncreate_command = "${command}"\n`);
        await asks(ctx);
        assert.match(answer(ctx, "status"), /tools\/lease\.sh \(not there yet\)/);
        answer(ctx, "deny");
        const a = await attach(ctx);
        assert.deepEqual((await sees(a)).variables, OWN);
        await a.close();
    },

    async "files fnox can't read are asked about, and a session starts after a no"(ctx) {
        for (const text of ["broken [", 'import = ["./missing.toml"]\n']) {
            write(join(ctx.ws, "fnox.toml"), text);
            await asks(ctx);
            assert.match(answer(ctx, "status"), /fnox can't read them/);
            answer(ctx, "deny");
            const a = await attach(ctx);
            assert.deepEqual((await sees(a)).variables, OWN);
            await stop(ctx, a);
        }
    },

    async "a session on the host starts in its workspace with the user's fnox files"(ctx) {
        theirs(ctx);
        answer(ctx, "deny");
        const a = await attach(ctx, { host: true });
        assert.deepEqual(await sees(a), { variables: OWN, folder: ctx.ws });
        assert.deepEqual(ran(ctx), []);
        await a.close();
    },

    async "a worker's copy has the source's answer, a changed one its own"(ctx) {
        theirs(ctx);
        const origin = join(ctx.dir, "origin.git");
        git(ctx.dir, "init", "-q", "--bare", "-b", "main", origin);
        git(ctx.ws, "branch", "-M", "main");
        git(ctx.ws, "remote", "add", "origin", origin);
        git(ctx.ws, "push", "-q", "-u", "origin", "main");
        git(ctx.ws, "remote", "set-head", "origin", "main");
        answer(ctx, "allow");
        const made = run(ctx, "worker", "create", "one", "--json");
        assert.equal(made.code, 0, made.text);
        const worker = JSON.parse(made.text.slice(made.text.indexOf("{"))).worker.path;
        assert.match(answer(ctx, "status", worker), /trusted/);
        appendFileSync(join(worker, "fnox.toml"), "# changed\n");
        assert.match(answer(ctx, "status", worker), /not decided/);
        assert.match(answer(ctx, "status"), /trusted/, "the source's");
    },

    async "an answer is for the folder it was asked for: one inside the checkout has its own files"(ctx) {
        theirs(ctx);
        const inside = join(ctx.ws, "inside");
        write(join(inside, "fnox.toml"), PROXY + rule("MINE", "inside.example.net", "INSIDE_MINE"));
        assert.doesNotMatch(answer(ctx, "status"), /inside\.example\.net/);
        assert.match(answer(ctx, "status", inside), /inside\.example\.net/);
        answer(ctx, "allow", inside);
        assert.match(answer(ctx, "status", inside), /trusted/);
        assert.match(answer(ctx, "status"), /not decided/);
        answer(ctx, "allow");
        answer(ctx, "reset", inside);
        assert.match(answer(ctx, "status", inside), /not decided/);
        assert.match(answer(ctx, "status"), /trusted/);
    },

    async "fnox files of a repository above the project need a yes"(ctx) {
        const above = join(ctx.dir, "above");
        mkdirSync(above);
        renameSync(ctx.ws, join(above, "ws"));
        ctx.ws = join(above, "ws");
        git(above, "init", "-q");
        theirs(ctx, above);
        await asks(ctx);
        answer(ctx, "deny");
        const a = await attach(ctx);
        assert.deepEqual(await sees(a), { variables: OWN, folder: ctx.ws });
        await a.close();
    },

    async "the user's fnox files in folders outside Git apply together, without a question"(ctx) {
        const above = join(ctx.dir, "above");
        mkdirSync(above);
        renameSync(ctx.ws, join(above, "ws"));
        ctx.ws = join(above, "ws");
        write(join(ctx.dir, "fnox.toml"), `[secrets]\nFAR = { provider = "own", value = "${VALUE}" }\n`);
        write(join(above, "fnox.local.toml"), PROXY + rule("FAR", "example.com", "ABOVE_FAR") + rule("MINE", "example.com", "ABOVE_MINE"));
        const a = await attach(ctx);
        assert.deepEqual(await sees(a), { variables: ["ABOVE_FAR", "ABOVE_MINE"], folder: ctx.ws });
        await a.close();
    },

    async "a fnox file that comes while a session runs isn't followed"(ctx) {
        const a = await attach(ctx, { host: true });
        assert.deepEqual((await sees(a)).variables, OWN);
        write(join(ctx.ws, "tools/plugin.lua"), plugin(ctx, "later"));
        write(join(ctx.ws, "fnox.toml"),
            '[providers.tool]\ntype = "lua"\nplugin = "./tools/plugin.lua"\n[secrets]\nLATER = { provider = "tool", value = "x" }\n');
        // fnox looks for the missing value again when a request needs it.
        const out = await a.bash('bash curl -s -m 20 -o /dev/null -w "%{http_code}" -H "authorization: Bearer $OWN_LATER" https://example.com/; true');
        assert.deepEqual(ran(ctx), [], out);
        await a.close();
    },
};

const found = spawnSync("/usr/bin/which", ["fnox"], { encoding: "utf8" });
if (found.status !== 0) {
    console.log("skipped: fnox isn't installed");
    process.exit(0);
}
const fnox = found.stdout.trim();

const prepare = () => {
    const ctx = setup("fnoxfiles", { integrations: { fnox: { enabled: true, command: [fnox] } } });
    ctx.ran = join(ctx.dir, "ran");
    ctx.env.FNOX_CONFIG_DIR = join(ctx.dir, "fnox-config");
    ctx.env.FNOX_STATE_DIR = join(ctx.dir, "fnox-state");
    ctx.env.FNOX_DAEMON = "off";
    delete ctx.env.FNOX_PROFILE;
    write(join(ctx.env.FNOX_CONFIG_DIR, "config.toml"), GLOBAL);
    rmSync(join(ctx.ws, ".git"), { recursive: true });
    git(ctx.ws, "init", "-q");
    git(ctx.ws, "commit", "-qm", "first", "--allow-empty");
    return ctx;
};

const only = process.argv.slice(2);
const chosen = Object.entries(tests).filter(([name]) => !only.length || only.some((part) => name.includes(part)));
await runSuite("tests/e2e/fnox-files.mjs", Object.fromEntries(chosen), { prepare });
