// End-to-end tests of the user's Git login: the daemon signs in to a real server over HTTPS and SSH for a new worker, the
// source's update, and a push, while the clone's hooks, filters, and settings try to get at the login from the real
// sandbox.
// Usage (in cli/): cargo build && node tests/e2e/git-login-host.mjs, or `mise run cli:test:host`.
//
// The push has no caller in the daemon yet: an ignored unit test (`project/depot/tests.rs`) runs it as the daemon would.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

import { withDaemon } from "./cases.mjs";
import { piton, requireHost } from "./config.mjs";
import { sshServer } from "./git-server.mjs";
import { LOGIN, checkSeen, cleanUp, closed, confirm, create, helperWorks, lfs, made, plant, push, setup, updateSource, usualPath, worker } from "./git-login-fixture.mjs";
import { attach, pkg } from "./sandboxed.mjs";
import { cli } from "./worker-fixture.mjs";

requireHost(piton, "git-login-host.mjs", "it runs Git in the real sandbox, and sandboxes don't nest");

let compiled;
/// A compiled program at `file` that runs `text` for `sh`: Piton takes no script for `git` or `gh`.
function program(file, text) {
    if (!compiled) {
        const folder = mkdtempSync(join(tmpdir(), "piton-compiled-"));
        process.on("exit", () => rmSync(folder, { recursive: true, force: true }));
        compiled = join(folder, "run");
        execFileSync("/usr/bin/cc", ["-o", compiled, join(import.meta.dirname, "../fixtures/run-beside.c")], { stdio: "pipe" });
    }
    if (!existsSync(file)) cpSync(compiled, file);
    writeFileSync(`${file}.sh`, `${text}\n`, { mode: 0o755 });
}

/// Both servers: a new worker, the source's update, and a push, with everything in the clone after the login.
async function everything(ctx) {
    ctx.git(ctx.source, "remote", "set-head", "origin", "main");
    plant(ctx);
    const target = ctx.commit("b.watched", "2");
    await withDaemon(ctx, async () => {
        const created = await create(ctx, "fix");
        assert.equal(created.code, 0, created.err);
        assert.equal(ctx.git(worker(ctx, "fix"), "rev-parse", "HEAD"), target);
        assert.equal(readFileSync(join(worker(ctx, "fix"), "b.watched"), "utf8"), "2");
        const ran = checkSeen(ctx);
        for (const name of ["post-checkout", "reference-transaction", "pre-receive", "filter", "core.fsmonitor", "mise"]) {
            assert.ok(ran.has(name), `${name} ran: ${[...ran]}`);
        }
        console.log(`     ran in the sandbox: ${[...ran].sort().join(", ")}`);
        assert.deepEqual(await updateSource(ctx), { kind: "updated", target });
        const updated = checkSeen(ctx);
        for (const name of ["post-merge", "mise"]) assert.ok(updated.has(name), `${name} ran for the source: ${[...updated]}`);

        const clone = worker(ctx, "fix");
        ctx.git(clone, "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "switch", "-q", "-c", "work");
        writeFileSync(join(clone, "mine"), "mine");
        ctx.git(clone, "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "add", "mine");
        ctx.git(clone, "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "commit", "-q", "-m", "mine");
        // The commits above ran nothing in the sandbox, so what they set off doesn't count.
        rmSync(ctx.outside, { force: true });
        rmSync(ctx.seen, { force: true });
        const commit = ctx.git(clone, "rev-parse", "HEAD");
        assert.match(await push(ctx, clone, "work", commit), /^Ok\(Pushed \{ already: false, not_recorded: None \}\)$/);
        assert.equal(ctx.git(join(ctx.root, "app.git"), "rev-parse", "work"), commit);
        assert.ok(checkSeen(ctx).has("pre-push"), "the project's hook ran before the push");
        const deleted = await cli(ctx, ["worker", "delete", clone, "--json"]);
        assert.equal(deleted.code, 0, `no unpushed work is left: ${deleted.err}`);
        checkSeen(ctx);
    });
}

const tests = {
    async "the suite's own servers end with it, however it ends"() {
        const servers = (dir) => spawnSync("pgrep", ["-f", `${dir}/(sshd_config|agent)`], { encoding: "utf8" }).stdout.split("\n").filter(Boolean);
        const module = JSON.stringify(join(import.meta.dirname, "git-server.mjs"));
        for (const [how, last] of [["throws", 'throw new Error("on purpose")'], ["is killed", "setInterval(() => {}, 1000)"]]) {
            const dir = realpathSync(mkdtempSync("/private/var/tmp/piton-test."));
            const script = `const { sshServer } = await import(${module}); await sshServer(${JSON.stringify(dir)}); console.log("up"); await new Promise((r) => process.stdin.once("data", r)); ${last}`;
            const run = spawn(process.execPath, ["--input-type=module", "-e", script], { stdio: ["pipe", "pipe", "ignore"] });
            const exited = new Promise((done) => run.once("exit", done));
            await new Promise((up) => run.stdout.once("data", up));
            const during = servers(dir).length;
            if (how === "is killed") run.kill("SIGKILL");
            else run.stdin.write("go\n");
            await exited;
            for (let i = 0; i < 50 && servers(dir).length; i++) await new Promise((r) => setTimeout(r, 100));
            console.log(`     a run that ${how}: ${during} processes while it ran, ${servers(dir).length} after`);
            assert.ok(during >= 2, "both servers were there");
            assert.deepEqual(servers(dir), []);
            rmSync(dir, { recursive: true, force: true });
        }
    },

    async "over HTTPS, nothing in a clone reaches the login"() {
        const ctx = await setup({ mise: true });
        await everything(ctx);
        assert.ok(ctx.server.requests().some((r) => r.startsWith("POST /app.git/git-receive-pack") && r.endsWith(LOGIN)));
    },

    async "over SSH, nothing in a clone reaches the agent"() {
        const ctx = await setup({ ssh: true, mise: true });
        await everything(ctx);
        assert.ok(ctx.server.commands().some((command) => command.startsWith("git-receive-pack")));
    },

    async "a login that's closed to agents works for the daemon"() {
        const ctx = await setup();
        // As the keychain is by default.
        closed(ctx, ctx.store);
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        await withDaemon(ctx, async () => {
            const took = [];
            for (const name of ["one", "two", "three"]) {
                const started = performance.now();
                const created = await create(ctx, name);
                assert.equal(created.code, 0, created.err);
                took.push(Math.round(performance.now() - started));
            }
            console.log(`     three workers: ${took.join(", ")} ms`);
        });
    },

    async "Apple's Git signs in, with the settings it brings along"() {
        const ctx = await setup({ path: `/usr/bin:${usualPath}` });
        delete ctx.env.GIT_CONFIG_NOSYSTEM;
        // It brings the keychain's helper. The empty one drops it, so the keychain isn't asked.
        const settings = join(ctx.home, ".gitconfig");
        writeFileSync(settings, `[credential]\n\thelper =\n${readFileSync(settings, "utf8")}`);
        const helpers = ctx.git(ctx.source, "config", "--show-scope", "--get-all", "credential.helper").split("\n");
        assert.deepEqual(helpers.map((line) => line.trimEnd()), ["unknown\tosxkeychain", "global", `global\tstore --file=${ctx.store}`]);
        closed(ctx, ctx.store);
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const target = ctx.commit("new");
        await withDaemon(ctx, async () => {
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.equal(ctx.git(worker(ctx, "one"), "rev-parse", "HEAD"), target);
            assert.ok(ctx.server.requests().some((r) => r.endsWith(LOGIN)));
            ctx.server.forget();
            const later = ctx.commit("later");
            assert.deepEqual(await updateSource(ctx), { kind: "updated", target: later });
            assert.ok(ctx.server.requests().some((r) => r.endsWith(LOGIN)));
        });
    },

    async "a changed address is refused until the user confirms it"() {
        for (const open of [false, true]) {
            const ctx = await setup({ project: open ? { sandbox: { allow_git_control_files: true } } : {} });
            ctx.git(ctx.source, "remote", "set-head", "origin", "main");
            ctx.git(ctx.root, "clone", "-q", "--bare", "app.git", "other.git");
            await withDaemon(ctx, async () => {
                // As often as it stays the same.
                for (const name of ["one", "two", "three"]) assert.equal((await create(ctx, name)).code, 0);
                ctx.git(ctx.source, "remote", "set-url", "origin", ctx.url("other.git"));
                ctx.server.forget();
                const refused = await create(ctx, "four");
                assert.notEqual(refused.code, 0);
                for (const url of ["app.git", "other.git"]) assert.ok(refused.err.includes(ctx.url(url)), refused.err);
                assert.deepEqual(ctx.server.requests(), []);
                // What the message says to do.
                const [, record] = /remove (\S+address\.json)/.exec(refused.err);
                rmSync(record);
                const confirmed = await create(ctx, "four");
                assert.equal(confirmed.code, 0, confirmed.err);
                assert.ok(ctx.server.requests().some((r) => r.includes("/other.git")));
            });
        }
    },

    async "an address that an approved command changed is refused"() {
        const ctx = await setup({ project: { tools: { permissions: { default_mode: "allow" } } } });
        // Piton's own package, whose bash asks.
        writeFileSync(join(ctx.dir, "agent/settings.json"), JSON.stringify({ packages: [pkg] }));
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        ctx.git(ctx.root, "clone", "-q", "--bare", "app.git", "other.git");
        await withDaemon(ctx, async () => {
            const a = await attach({ ...ctx, ws: ctx.source });
            const asked = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && /^Run this (again )?in a wider sandbox/.test(r.title ?? ""));
            const done = a.bash(`rerun needs it|git config remote.origin.url ${ctx.url("other.git")} && echo changed`);
            a.send({ type: "extension_ui_response", id: (await asked).id, value: "Allow once" });
            assert.match(await done, /changed/);
            await a.close();
            assert.equal(ctx.git(ctx.source, "config", "remote.origin.url"), ctx.url("other.git"), "it did change it");
            ctx.server.forget();
            const refused = await create(ctx, "one");
            assert.notEqual(refused.code, 0);
            assert.ok(refused.err.includes(ctx.url("app.git")) && refused.err.includes(ctx.url("other.git")), refused.err);
            assert.deepEqual(ctx.server.requests(), []);
        });
    },

    async "a helper in a folder agents may write is refused, also through a link"() {
        const ctx = await setup({ helper: "!gh auth git-credential" });
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const [tools, linked, ran] = [join(ctx.source, "tools"), join(ctx.home, "bin"), join(ctx.apart, "ran")];
        mkdirSync(tools);
        writeFileSync(join(tools, "gh"), `#!/bin/sh\ntouch ${ran}\nexit 1\n`, { mode: 0o755 });
        symlinkSync(tools, linked);
        ctx.env.PATH = `${linked}:${ctx.env.PATH}`;
        await withDaemon(ctx, async () => {
            const refused = await create(ctx, "one");
            assert.notEqual(refused.code, 0);
            assert.match(refused.err, /can be changed by agents in this project/);
            assert.ok(!existsSync(ran), "it ran");
            assert.deepEqual(ctx.server.requests(), []);
        });
    },

    async "a committed grant counts only in the repository it's trusted in"() {
        const ctx = await setup();
        mkdirSync(join(ctx.upstream, ".piton"));
        ctx.commit(".piton/config.toml", `[sandbox.filesystem]\n${JSON.stringify(ctx.home)} = "write"\n`);
        const again = () => {
            ctx.git(ctx.dir, "clone", "-q", join(ctx.root, "app.git"), "repo");
            ctx.git(ctx.source, "remote", "set-url", "origin", ctx.url("app.git"));
        };
        renameSync(ctx.source, join(ctx.dir, "before"));
        again();
        await withDaemon(ctx, async () => {
            const allowed = await cli(ctx, ["trust", "allow"], ctx.source);
            assert.equal(allowed.code, 0, allowed.err);
            const refused = await create(ctx, "one");
            assert.notEqual(refused.code, 0);
            assert.match(refused.err, /can be changed by agents in this project/);
            assert.deepEqual(ctx.server.requests(), []);
            renameSync(ctx.source, join(ctx.dir, "trusted"));
            again();
            const [wrote, tried] = [join(ctx.home, "wrote"), join(ctx.dir, "tried")];
            writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), `#!/bin/sh\ntouch ${tried}\ntouch ${wrote} 2>/dev/null\nexit 0\n`, { mode: 0o755 });
            const created = await create(ctx, "two");
            assert.equal(created.code, 0, created.err);
            assert.deepEqual([existsSync(tried), existsSync(wrote)], [true, false]);
        });
    },

    async "a setting that leads elsewhere, or holds a login, is refused"() {
        const ctx = await setup();
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const refused = async (name, says) => {
            ctx.server.forget();
            const created = await create(ctx, name);
            assert.notEqual(created.code, 0, name);
            assert.match(created.err, says);
            assert.ok(!created.err.includes("made-up-login"), "the login isn't shown");
            assert.deepEqual(ctx.server.requests(), [], "nothing was asked");
            assert.ok(!existsSync(worker(ctx, name)));
        };
        await withDaemon(ctx, async () => {
            const rewrite = `url.${ctx.server.url}/elsewhere/.insteadOf`;
            ctx.git(ctx.source, "config", rewrite, `${ctx.server.url}/`);
            await refused("rewritten", /doesn't use the address its `origin` has/);
            ctx.git(ctx.source, "config", "--unset", rewrite);
            // Written by hand, so the login is never an argument of the test's own.
            const config = join(ctx.source, ".git/config");
            writeFileSync(config, readFileSync(config, "utf8").replace(ctx.url("app.git"), ctx.url("app.git").replace("//", `//${LOGIN}@`)));
            await refused("in-the-address", /has a login in it/);
            ctx.git(ctx.source, "remote", "set-url", "origin", ctx.url("app.git"));
            const settings = readFileSync(join(ctx.home, ".gitconfig"));
            writeFileSync(join(ctx.home, ".gitconfig"), '[credential]\n\thelper = "!f() { echo username=user; echo password=made-up-login; }; f"\n');
            await refused("in-a-script", /`credential.helper` in .*\.gitconfig, line 2, is a credential helper Piton doesn't know/);
            writeFileSync(join(ctx.home, ".gitconfig"), settings);
            assert.equal((await create(ctx, "fine")).code, 0);
        });
    },

    async "a login in the remote's address is refused"() {
        const ctx = await setup();
        // The only one there is.
        closed(ctx, ctx.store);
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        // Written by hand, so the login is never an argument of the test's own.
        const config = join(ctx.source, ".git/config");
        writeFileSync(config, readFileSync(config, "utf8").replace(ctx.url("app.git"), ctx.url("app.git").replace("//", `//${LOGIN}@`)));
        await withDaemon(ctx, async () => {
            const refused = await create(ctx, "one");
            assert.notEqual(refused.code, 0, "the worker was made");
            assert.match(refused.err, /has a login in it/);
            assert.ok(!refused.err.includes("made-up-login"));
            assert.deepEqual(ctx.server.requests(), []);
        });
    },

    async "a program Git would start for an address never runs"() {
        const ctx = await setup();
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const [tools, ran] = [join(ctx.apart, "tools"), join(ctx.apart, "ran")];
        mkdirSync(tools);
        writeFileSync(join(tools, "git-remote-mark"), `#!/bin/sh\ntouch ${ran}\nexit 1\n`, { mode: 0o755 });
        ctx.env.PATH = `${tools}:${ctx.env.PATH}`;
        ctx.git(ctx.home, "config", "--global", "url.mark::.insteadOf", "fine:");
        for (const address of ["mark::x", "mark://x/y", "fine:x"]) {
            ctx.git(ctx.source, "remote", "set-url", "origin", address);
            confirm(ctx);
            // Git itself does start it.
            assert.throws(() => ctx.git(ctx.source, "ls-remote", "origin"));
            assert.ok(existsSync(ran), address);
            rmSync(ran);
            await withDaemon(ctx, async () => {
                const refused = await create(ctx, "one");
                assert.notEqual(refused.code, 0, address);
                assert.match(refused.err, /is an address for which Git runs another program/);
            });
            assert.ok(!existsSync(ran), `${address}: it ran`);
            assert.ok(!existsSync(worker(ctx, "one")));
        }
    },

    async "a helper that isn't known to keep its login from the sandbox is refused, before the project's code runs"() {
        const ctx = await setup({ mise: true, helper: "!gh auth git-credential" });
        // The project's tool and a hook write down that they ran, and whether they had the variable.
        const ran = join(ctx.dir, "ran");
        const note = (name) => {
            const file = join(ctx.dir, `note-${name}`);
            writeFileSync(file, `#!/bin/sh\necho "${name} ${"$"}{MY_LOGIN:-${"$"}{USERS_OWN:-without}}" >> ${ran}\n`, { mode: 0o755 });
            return file;
        };
        writeFileSync(join(ctx.source, "mise.local.toml"), `[env]\nNOTED = "{{ exec(command='${note("mise")}') }}"\n`);
        writeFileSync(join(ctx.source, ".git/info/exclude"), "mise.local.toml\n");
        writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), readFileSync(note("hook")), { mode: 0o755 });
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        // A stand-in for `gh`, which can be told to do what the real one doesn't. `secret` is closed to the sandbox.
        const [tools, secret] = [join(ctx.apart, "tools"), join(ctx.home, "secret")];
        mkdirSync(tools);
        writeFileSync(secret, "made-up-login\n");
        closed(ctx, secret);
        ctx.env.PATH = `${tools}:${ctx.env.PATH}`;
        const use = (text) => program(join(tools, "gh"), text);
        ctx.env.MY_LOGIN = "made-up-login";
        // And one the user's own mise file sets, outside the project.
        mkdirSync(join(ctx.home, ".config/mise"), { recursive: true });
        writeFileSync(join(ctx.home, ".config/mise/config.toml"), `[env]\nUSERS_OWN = "made-up-login"\n`);
        const outside = `if login=$(cat ${secret} 2>/dev/null); then echo username=user; echo "password=$login"; exit 0; fi`;
        await withDaemon(ctx, async () => {
            for (const [name, text, says] of [
                ["readable", "echo username=user; echo password=made-up-login", /gives its login inside the sandbox too/],
                // Another one each time is a login all the same.
                ["fresh", "echo username=user; echo password=made-up-$$", /gives its login inside the sandbox too/],
                ["fails", `${outside}; exit 3`, /can't tell whether your credential helper/],
                ["unknown", `${outside}; echo odd >&2; exit 1`, /can't tell whether your credential helper/],
                ["hangs", `${outside}; sleep 60`, /can't tell whether your credential helper.*no answer for 30s/s],
            ]) {
                use(text);
                const refused = await create(ctx, name);
                assert.notEqual(refused.code, 0, name);
                assert.match(refused.err, says);
                assert.ok(!refused.err.includes("made-up-login"));
                assert.ok(!existsSync(ran), `${name}: nothing of the project ran before`);
                assert.ok(!existsSync(worker(ctx, name)));
            }
            // From a variable: the daemon passes it to nobody, so there's no login.
            use(`env | grep -q '^MY_LOGIN=' && touch ${join(ctx.apart, "had-it")}; test -n "$MY_LOGIN" || exit 1; echo username=user; echo "password=$MY_LOGIN"`);
            const variable = await create(ctx, "variable");
            assert.notEqual(variable.code, 0);
            assert.ok(!existsSync(join(ctx.apart, "had-it")), "no program had the variable");
            assert.ok(!variable.err.includes("made-up-login"));
            assert.ok(!ctx.server.requests().some((r) => r.endsWith(LOGIN)), "nothing signed in");
            use(`${outside}; exit 1`);
            const fine = await create(ctx, "closed");
            assert.equal(fine.code, 0, fine.err);
            const noted = readFileSync(ran, "utf8").trim().split("\n");
            for (const name of ["mise", "hook"]) assert.ok(noted.includes(`${name} without`), noted.join(", "));
            assert.ok(noted.every((line) => line.endsWith(" without")), "the project's code had the variable");
        });
    },

    async "Git's own store keeps its login from a clone"() {
        const ctx = await setup();
        await helperWorks(ctx, `git -C / credential-store --file='${ctx.store}'`);
    },

    async "Git's own cache keeps its login from a clone"() {
        const ctx = await setup({ helper: "cache --timeout=600" });
        const folder = join(ctx.home, "cache");
        mkdirSync(folder, { mode: 0o700 });
        const socket = join(folder, "socket");
        ctx.git(ctx.home, "config", "--global", "credential.helper", `cache --timeout=600 --socket=${socket}`);
        const cache = (action, input) => execFileSync("git", ["-C", "/", "credential-cache", "--timeout=600", `--socket=${socket}`, action], { env: ctx.env, input, stdio: ["pipe", "ignore", "ignore"] });
        const [username, password] = LOGIN.split(":");
        cache("store", `protocol=https\nhost=${new URL(ctx.server.url).host}\nusername=${username}\npassword=${password}\n\n`);
        try {
            await helperWorks(ctx, `git -C / credential-cache --socket='${socket}'`);
        } finally {
            cache("exit", "");
        }
    },

    async "GitHub's own tool keeps a login in its file from a clone"() {
        const ctx = await setup({ helper: "!gh auth git-credential" });
        const gh = execFileSync("/bin/sh", ["-c", "command -v gh || true"]).toString().trim();
        if (!gh) return console.log("     skipped: no gh installed");
        const folder = join(ctx.home, "gh");
        mkdirSync(folder);
        ctx.env.GH_CONFIG_DIR = folder;
        const [user, token] = LOGIN.split(":");
        const entry = `oauth_token: ${token}`;
        writeFileSync(join(folder, "hosts.yml"), `${new URL(ctx.server.url).host}:\n    ${entry}\n    user: ${user}\n    git_protocol: https\n    users:\n        ${user}:\n            ${entry}\n`, { mode: 0o600 });
        await helperWorks(ctx, `env GH_CONFIG_DIR='${folder}' '${gh}' auth git-credential`);
    },

    // The real one runs only in `mise run cli:test:keychain`, since it writes to the user's keychain.
    async "a stand-in for the keychain's helper, closed as the keychain is, works for the daemon only"() {
        const ctx = await setup({ helper: "osxkeychain" });
        // Git with a folder of programs where this one is the stand-in.
        const [real, own, bin] = [execFileSync("git", ["--exec-path"]).toString().trim(), join(ctx.apart, "git-core"), join(ctx.apart, "bin")];
        [own, bin].forEach((folder) => mkdirSync(folder));
        for (const name of readdirSync(real)) if (name !== "git-credential-osxkeychain") symlinkSync(join(real, name), join(own, name));
        const git = execFileSync("/bin/sh", ["-c", "command -v git"]).toString().trim();
        program(join(bin, "git"), `exec '${git}' --exec-path='${own}' "$@"`);
        const secret = join(ctx.home, "secret");
        writeFileSync(secret, "username=user\npassword=made-up-login\n");
        closed(ctx, secret);
        const helper = join(own, "git-credential-osxkeychain");
        program(helper, `test "$1" = get || exit 0\ncat ${secret} 2>/dev/null && exit 0\necho 'fatal: failed to get: -50' >&2\nexit 128`);
        ctx.env.PATH = `${bin}:${ctx.env.PATH}`;
        await helperWorks(ctx, `'${helper}'`);
    },

    async "a certificate that signs in keeps its key from a clone"() {
        const ctx = await setup({ helper: null, client: true });
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const [got, hook] = [join(ctx.dir, "got"), join(ctx.source, ".git/hooks/post-checkout")];
        writeFileSync(hook, `#!/bin/sh\nif grep -q 'PRIVATE KEY' ${ctx.server.client} 2>/dev/null; then echo key; else echo nothing; fi >> ${got}\n`, { mode: 0o755 });
        // Outside the sandbox the same script finds it.
        execFileSync(hook, [], { cwd: ctx.source });
        assert.equal(readFileSync(got, "utf8").trim(), "key");
        rmSync(got);
        const target = ctx.commit("new");
        await withDaemon(ctx, async () => {
            ctx.server.forget();
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.equal(ctx.git(worker(ctx, "one"), "rev-parse", "HEAD"), target);
            assert.ok(ctx.server.requests().every((r) => r.endsWith(" certificate")), "only the certificate signed in");
            assert.deepEqual([...new Set(readFileSync(got, "utf8").trim().split("\n"))], ["nothing"], "a hook in the sandbox got the key");
        });
    },

    // The user's own files, since the sandbox's rules are about the real home. They're only opened, never read, and only how
    // many could be opened is said.
    async "key files in ~/.ssh and the usual login files stay closed to a clone"() {
        const ssh = join(homedir(), ".ssh");
        const within = (folder) => (existsSync(folder) ? readdirSync(folder, { recursive: true, withFileTypes: true }) : []);
        const open = (file) => file.name.endsWith(".pub") || file.name === "config" || file.name.startsWith("known_hosts");
        const keys = within(ssh).filter((file) => file.isFile() && !open(file)).map((file) => join(file.parentPath, file.name));
        const usual = [".git-credentials", ".netrc", ".config/git/credentials", ".config/gh/hosts.yml"].map((name) => join(homedir(), name)).filter((file) => existsSync(file));
        const files = [...keys, ...usual];
        if (!files.length) return console.log("     skipped: this Mac has no such file");
        const ctx = await setup();
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const [got, hook] = [join(ctx.dir, "got"), join(ctx.source, ".git/hooks/post-checkout")];
        const quoted = files.map((file) => `'${file.replaceAll("'", "'\\''")}'`).join(" ");
        writeFileSync(hook, `#!/bin/sh\nopened=0\nfor file in ${quoted}; do ( : < "$file" ) 2>/dev/null && opened=$((opened + 1)); done\necho $opened >> ${got}\n`, { mode: 0o755 });
        const seen = () => [...new Set(readFileSync(got, "utf8").trim().split("\n"))].join(", ");
        execFileSync(hook, [], { cwd: ctx.source });
        assert.ok(seen() === String(files.length), `outside the sandbox ${seen()} of ${files.length} open`);
        rmSync(got);
        await withDaemon(ctx, async () => {
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.ok(seen() === "0", `a hook in the sandbox opened ${seen()} of ${files.length}`);
        });
        console.log(`     ${keys.length} in ~/.ssh, ${usual.length} usual login files`);
    },

    async "two accounts on one server are each used, as Git would"() {
        const team = "team:made-up-team";
        const ctx = await setup({ accounts: { team } });
        ctx.git(ctx.root, "clone", "-q", "--bare", "app.git", "team/app.git");
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const [store, url] = [join(ctx.home, "team-logins"), ctx.url("team/app.git")];
        writeFileSync(store, `${url.replace("//", `//${team}@`)}\n`, { mode: 0o600 });
        const own = `credential.${ctx.server.url}/team`;
        // The empty one drops the helper for the whole server.
        ctx.git(ctx.home, "config", "--global", "--add", `${own}.helper`, "");
        ctx.git(ctx.home, "config", "--global", "--add", `${own}.helper`, `store --file=${store}`);
        ctx.git(ctx.home, "config", "--global", `${own}.username`, "team");
        ctx.git(ctx.home, "config", "--global", `${own}.useHttpPath`, "true");
        const used = () => [...new Set(ctx.server.requests().map((r) => r.split(" ")[2]).filter((who) => who !== "none"))];
        await withDaemon(ctx, async () => {
            for (const [name, at, login] of [["one", ctx.url("app.git"), LOGIN], ["two", url, team]]) {
                ctx.git(ctx.source, "remote", "set-url", "origin", at);
                confirm(ctx);
                ctx.server.forget();
                ctx.git(ctx.source, "ls-remote", "origin");
                assert.deepEqual(used(), [login], "the user's own Git");
                ctx.server.forget();
                const created = await create(ctx, name);
                assert.equal(created.code, 0, created.err);
                assert.deepEqual(used(), [login], "the daemon's");
            }
        });
    },

    async "an ssh named by a variable is used or refused like one in the settings"() {
        const ctx = await setup({ ssh: true });
        ctx.git(ctx.home, "config", "--global", "--unset", "core.sshCommand");
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const ran = join(ctx.apart, "ran");
        const program = (name) => {
            const file = join(ctx.apart, name);
            writeFileSync(file, `#!/bin/sh\ntouch ${ran}\nexit 1\n`, { mode: 0o755 });
            return file;
        };
        for (const [name, value, says] of [
            ["GIT_SSH_COMMAND", `${program("wrapper")} made-up-password`, /the variable `GIT_SSH_COMMAND` has an `ssh` command or option/],
            ["GIT_SSH", program("other"), /the variable `GIT_SSH` has an `ssh` command or option/],
            ["GIT_SSH", program("ssh"), /the variable `GIT_SSH` isn't macOS's or Homebrew's/],
        ]) {
            ctx.env[name] = value;
            await withDaemon(ctx, async () => {
                const refused = await create(ctx, "one");
                assert.notEqual(refused.code, 0, name);
                assert.match(refused.err, says);
                assert.ok(!refused.err.includes("made-up-password"));
            });
            delete ctx.env[name];
            assert.ok(!existsSync(ran), `${value} ran`);
        }
        ctx.env.GIT_SSH_COMMAND = ctx.server.command;
        await withDaemon(ctx, async () => {
            const created = await create(ctx, "two");
            assert.equal(created.code, 0, created.err);
        });
    },

    async "a remote that the user's settings lead to a folder on this Mac runs in the sandbox"() {
        const ctx = await setup();
        const outside = join(ctx.apart, "outside");
        // What runs at the remote's end, for a fetch and for a push: where it ran, and whether it got out.
        const note = (name, then) => {
            const file = join(ctx.dir, name);
            writeFileSync(file, `#!/bin/sh\necho "${name} $(pwd -P)" >> ${ctx.seen}\ntouch ${outside} 2>/dev/null\n${then}\n`, { mode: 0o755 });
            return file;
        };
        ctx.git(ctx.home, "config", "--global", `url.${ctx.root}/.insteadOf`, "mirror:");
        ctx.git(ctx.home, "config", "--global", "uploadpack.packObjectsHook", note("fetched", 'exec "$@"'));
        ctx.git(ctx.source, "remote", "set-url", "origin", "mirror:app.git");
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const remote = join(ctx.root, "app.git");
        const target = ctx.commit("new");
        writeFileSync(join(remote, "hooks/pre-receive"), readFileSync(note("pushed", "exit 0")), { mode: 0o755 });
        // The commit above ran it outside, as the user's own Git does.
        [ctx.seen, outside].forEach((file) => rmSync(file, { force: true }));
        await withDaemon(ctx, async () => {
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            const clone = worker(ctx, "one");
            assert.equal(ctx.git(clone, "rev-parse", "HEAD"), target);
            ctx.git(clone, "switch", "-q", "-c", "work");
            ctx.git(clone, "commit", "-q", "--allow-empty", "-m", "mine");
            assert.match(await push(ctx, clone, "work", ctx.git(clone, "rev-parse", "HEAD")), /^Ok/);
        });
        const seen = readFileSync(ctx.seen, "utf8").trim().split("\n");
        for (const name of ["fetched", "pushed"]) assert.ok(seen.includes(`${name} ${remote}`), seen.join(", "));
        assert.ok(!existsSync(outside), "the remote's end ran outside the sandbox");
        assert.deepEqual(ctx.server.requests(), []);
    },

    async "a server behind another is reached by a jump"() {
        const ctx = await setup({ ssh: true });
        const folder = join(ctx.apart, "gate");
        mkdirSync(folder);
        const gate = await sshServer(folder, { name: "gate" });
        ctx.servers = [gate];
        // One agent has the key for both.
        execFileSync("cp", [join(ctx.apart, "allowed"), join(folder, "allowed")]);
        const config = join(ctx.home, "jump");
        writeFileSync(config, `Include ${ctx.server.config}\nInclude ${gate.config}\nHost git-server\n  ProxyJump gate\n`);
        ctx.git(ctx.home, "config", "--global", "core.sshCommand", `ssh -F ${config}`);
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        await withDaemon(ctx, async () => {
            const target = ctx.commit("new");
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.equal(ctx.git(worker(ctx, "one"), "rev-parse", "HEAD"), target);
            assert.ok(gate.accepted().length > 0 && ctx.server.accepted().length > 0, "through both");
            // A setting Piton doesn't know refuses on the way too, before anything connects.
            const before = gate.accepted().length;
            writeFileSync(config, `${readFileSync(config, "utf8")}Host gate\n  ProxyCommand made-up\n`);
            const refused = await create(ctx, "two");
            assert.match(refused.err, /`ProxyCommand` in .*jump, line 6, runs a program Piton doesn't know/);
            assert.equal(gate.accepted().length, before);
        });
    },

    async "a key for fetches and another for pushes are each used"() {
        const ctx = await setup({ ssh: true, sshOptions: { keys: ["fetch-key", "push-key"] } });
        const config = join(ctx.home, "keys");
        const settings = (more = "") =>
            writeFileSync(
                config,
                `Include ${ctx.server.config}\nHost git-server\n  IdentityAgent none\n  IdentitiesOnly yes\nMatch command "git-receive-pack*"\n  IdentityFile ${ctx.server.file("push-key")}\n${more}Match command "git-upload-pack*"\n  IdentityFile ${ctx.server.file("fetch-key")}\n`,
            );
        settings();
        ctx.git(ctx.home, "config", "--global", "core.sshCommand", `ssh -F ${config}`);
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const [fetched, pushed] = ["fetch-key", "push-key"].map(ctx.server.fingerprint);
        await withDaemon(ctx, async () => {
            assert.equal((await create(ctx, "one")).code, 0);
            assert.deepEqual([...new Set(ctx.server.accepted())], [fetched]);
            const clone = worker(ctx, "one");
            ctx.git(clone, "switch", "-q", "-c", "work");
            ctx.git(clone, "commit", "-q", "--allow-empty", "-m", "mine");
            const commit = ctx.git(clone, "rev-parse", "HEAD");
            assert.match(await push(ctx, clone, "work", commit), /^Ok/);
            assert.ok(ctx.server.accepted().includes(pushed));
            // Refused for a push only.
            settings("  ProxyCommand made-up\n");
            ctx.commit("newer");
            const second = await create(ctx, "two");
            assert.equal(second.code, 0, second.err);
            await assert.rejects(push(ctx, clone, "work", commit), /ProxyCommand/);
        });
    },

    async "a connection the user shares isn't used, and stays out of a clone's reach"() {
        for (const [asks, methods, says] of [
            ["a passphrase", undefined, /\(`ssh-add`\)/],
            ["a second question", "publickey,keyboard-interactive", /such as a one-time code/],
        ]) {
            const ctx = await setup({ ssh: true, sshOptions: { methods, keys: ["typed"] } });
            // The open connection is to a server that asks nothing; `ssh` goes through it whatever the host is.
            const folder = join(ctx.apart, "open");
            mkdirSync(folder);
            const open = await sshServer(folder, { name: "open" });
            ctx.servers = [open];
            const socket = join(ctx.apart, "shared");
            const master = spawn("ssh", ["-F", open.config, "-M", "-S", socket, "-N", "open"], { env: { ...ctx.env, SSH_AUTH_SOCK: open.agent }, stdio: "ignore" });
            for (let i = 0; i < 100 && !existsSync(socket); i++) await new Promise((r) => setTimeout(r, 50));
            // The key is there, and with a passphrase nobody types when that's what's asked.
            if (!methods) execFileSync("ssh-keygen", ["-q", "-p", "-P", "", "-N", "made-up", "-f", ctx.server.file("typed")]);
            const config = join(ctx.home, "shares");
            writeFileSync(config, `Include ${ctx.server.config}\nHost git-server\n  IdentityAgent none\n  IdentitiesOnly yes\n  IdentityFile ${ctx.server.file("typed")}\n  ControlPath ${socket}\n`);
            ctx.git(ctx.home, "config", "--global", "core.sshCommand", `ssh -F ${config}`);
            ctx.git(ctx.source, "remote", "set-head", "origin", "main");
            try {
                // The user's own Git does go through it.
                ctx.git(ctx.source, "ls-remote", "origin");
                const before = open.commands().length;
                await withDaemon(ctx, async () => {
                    const refused = await create(ctx, "one");
                    assert.notEqual(refused.code, 0, asks);
                    assert.match(refused.err, says);
                    assert.match(refused.err, /its own connection, not the one your `ssh` shares/);
                    // With a login that works by itself, a hook finds the open one closed.
                    writeFileSync(config, `Include ${ctx.server.config}\nHost git-server\n  Port ${open.port}\n  ControlPath ${socket}\n`);
                });
                assert.equal(open.commands().length, before, "the daemon didn't use it");
                const reached = join(ctx.dir, "reached");
                writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), `#!/bin/sh\nssh -F ${config} -o BatchMode=yes git-server true >/dev/null 2>&1 && echo yes >> ${reached} || echo no >> ${reached}\nexit 0\n`, { mode: 0o755 });
                writeFileSync(config, `Host git-server\n  HostName 127.0.0.1\n  Port ${open.port}\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n  ControlPath ${socket}\n`);
                ctx.env.SSH_AUTH_SOCK = open.agent;
                await withDaemon(ctx, async () => {
                    const created = await create(ctx, "two");
                    assert.equal(created.code, 0, created.err);
                    assert.deepEqual([...new Set(readFileSync(reached, "utf8").trim().split("\n"))], ["no"]);
                });
            } finally {
                master.kill();
            }
        }
    },

    async "1Password's two ways of setting up ssh work, with a standard agent"() {
        for (const form of ["an agent for every host", "a file with a key for each host"]) {
            const ctx = await setup({ ssh: true, sshOptions: { socket: "Group Containers/agent.sock" } });
            const agent = `Host *\n  IdentityAgent "${ctx.server.agent}"\n`;
            const config = join(ctx.home, "one");
            const included = join(ctx.home, "1Password/config");
            mkdirSync(join(ctx.home, "1Password"));
            writeFileSync(included, `Match Host 127.0.0.1\n  IdentitiesOnly yes\n  IdentityFile ${ctx.server.file("key.pub")}\n`);
            const keyed = form === "a file with a key for each host";
            writeFileSync(config, `Include ${ctx.server.config}\n${keyed ? `Include ${included}\n` : ""}${agent}`);
            ctx.git(ctx.home, "config", "--global", "core.sshCommand", `ssh -F ${config}`);
            delete ctx.env.SSH_AUTH_SOCK;
            ctx.git(ctx.source, "remote", "set-head", "origin", "main");
            const reached = join(ctx.dir, "reached");
            writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), `#!/bin/sh\nSSH_AUTH_SOCK='${ctx.server.agent}' ssh-add -l >/dev/null 2>&1 && echo yes >> ${reached} || echo no >> ${reached}\nexit 0\n`, { mode: 0o755 });
            await withDaemon(ctx, async () => {
                const created = await create(ctx, "one");
                assert.equal(created.code, 0, `${form}: ${created.err}`);
                assert.deepEqual([...new Set(ctx.server.accepted())], [ctx.server.fingerprint("key")]);
                assert.deepEqual([...new Set(readFileSync(reached, "utf8").trim().split("\n"))], ["no"], "a hook reached the agent");
            });
        }
    },

    async "a partial clone gets its missing content from the daemon only"() {
        for (const filter of ["blob:none", "tree:0"]) {
            const ctx = await setup();
            ctx.git(join(ctx.root, "app.git"), "config", "uploadpack.allowFilter", "true");
            ctx.git(join(ctx.root, "app.git"), "config", "uploadpack.allowAnySHA1InWant", "true");
            rmSync(ctx.source, { recursive: true });
            ctx.git(ctx.dir, "clone", "-q", `--filter=${filter}`, ctx.url("app.git"), "repo");
            // What Git in the clone asks for itself says so.
            ctx.git(ctx.source, "config", "http.userAgent", "the-clone");
            mkdirSync(join(ctx.upstream, "a/b"), { recursive: true });
            ctx.commit("a/b/one.txt", "first");
            // The user's own fetch brings the commit, without what the filter leaves out.
            ctx.git(ctx.source, "fetch", "-q");
            await withDaemon(ctx, async () => {
                ctx.server.forget();
                const created = await create(ctx, "one");
                assert.equal(created.code, 0, `${filter}: ${created.err}`);
                assert.equal(readFileSync(join(worker(ctx, "one"), "a/b/one.txt"), "utf8"), "first");
                const target = ctx.commit("a/b/two.txt", "second");
                assert.deepEqual(await updateSource(ctx), { kind: "updated", target }, filter);
                assert.equal(readFileSync(join(ctx.source, "a/b/two.txt"), "utf8"), "second");
                assert.ok(ctx.server.requests().some((r) => r.endsWith(LOGIN)));
                assert.deepEqual(ctx.server.programs().filter((program) => program === "the-clone"), [], filter);
            });
        }
    },

    async "large files the checkout's own settings leave out aren't asked for"() {
        if (!lfs) return console.log("     skipped: no git-lfs installed, nor in cli/target/git-lfs/");
        const ctx = await setup({ large: true });
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        ctx.git(ctx.upstream, "remote", "set-url", "origin", ctx.url("app.git"));
        ctx.git(ctx.upstream, "lfs", "track", "*.bin");
        const file = "large ".repeat(50_000);
        ctx.commit("one.bin", file);
        mkdirSync(join(ctx.upstream, "heavy"));
        ctx.commit("heavy/two.bin", file + "heavy");
        const pointer = ctx.git(ctx.upstream, "cat-file", "blob", "HEAD:heavy/two.bin");
        await ctx.server.lose(/sha256:(\w+)/.exec(pointer)[1]);
        await withDaemon(ctx, async () => {
            assert.notEqual((await create(ctx, "all")).code, 0, "the server doesn't have one of them");
            ctx.git(ctx.source, "config", "lfs.fetchexclude", "heavy");
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.equal(readFileSync(join(worker(ctx, "one"), "one.bin"), "utf8"), file);
            assert.match(readFileSync(join(worker(ctx, "one"), "heavy/two.bin"), "utf8"), /^version https:/);
        });
    },

    async "a branch that only moves needs none of its large files"() {
        if (!lfs) return console.log("     skipped: no git-lfs installed, nor in cli/target/git-lfs/");
        const ctx = await setup({ large: true });
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        ctx.git(ctx.upstream, "remote", "set-url", "origin", ctx.url("app.git"));
        ctx.git(ctx.upstream, "lfs", "track", "*.bin");
        const target = ctx.commit("one.bin", "large ".repeat(50_000));
        const pointer = ctx.git(ctx.upstream, "cat-file", "blob", "HEAD:one.bin");
        await ctx.server.lose(/sha256:(\w+)/.exec(pointer)[1]);
        const head = ctx.git(ctx.source, "rev-parse", "HEAD");
        const asked = () => ctx.server.requests().filter((r) => r.includes("/large/") || r.includes("/info/lfs"));
        await withDaemon(ctx, async () => {
            const stays = await updateSource(ctx);
            assert.equal(stays.kind, "not_updated", JSON.stringify(stays));
            assert.match(stays.reason, /missing/);
            assert.equal(ctx.git(ctx.source, "rev-parse", "HEAD"), head);
            ctx.git(ctx.source, "switch", "-q", "-c", "other");
            ctx.server.forget();
            assert.deepEqual(await updateSource(ctx), { kind: "updated", target });
            assert.equal(ctx.git(ctx.source, "rev-parse", "main"), target);
            assert.deepEqual(asked(), []);
        });
    },

    async "a filtered network holds for the project's code, and not for the daemon's fetch"() {
        for (const filtered of [false, true]) {
            const network = { sandbox: { network: { connections: { "*": "deny" } } } };
            // Over plain HTTP, which the suite's other cases don't use.
            const ctx = await setup({ tls: false, project: filtered ? network : {} });
            ctx.git(ctx.source, "remote", "set-head", "origin", "main");
            const answer = join(ctx.dir, "answer");
            const ask = `curl -s -o /dev/null -w '%{http_code}' --noproxy '*' --max-time 5 ${ctx.url("app.git")}`;
            writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), `#!/bin/sh\n${ask} > ${answer}\nexit 0\n`, { mode: 0o755 });
            await withDaemon(ctx, async () => {
                const created = await create(ctx, "one");
                assert.equal(created.code, 0, created.err);
                assert.ok(ctx.server.requests().some((r) => r.endsWith(LOGIN)), "the daemon fetched");
                assert.equal(readFileSync(answer, "utf8"), filtered ? "000" : "401", "what a hook gets from the same server");
            });
        }
    },

    async "a push goes where it should, once, and only when the project's hook agrees"() {
        const ctx = await setup();
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        ctx.remote("fork.git");
        const hook = join(ctx.source, ".git/hooks/pre-push");
        await withDaemon(ctx, async () => {
            writeFileSync(hook, "#!/bin/sh\necho 'the tests fail' >&2\nexit 1\n", { mode: 0o755 });
            assert.equal((await create(ctx, "one")).code, 0);
            const clone = worker(ctx, "one");
            ctx.git(clone, "switch", "-q", "-c", "work");
            ctx.git(clone, "commit", "-q", "--allow-empty", "-m", "mine");
            const commit = ctx.git(clone, "rev-parse", "HEAD");
            const at = (name) => ctx.git(join(ctx.root, name), "for-each-ref", "--format=%(objectname)", "refs/heads/work");
            assert.match(await push(ctx, clone, "work", commit), /^Err\(Hook \{ said: "the tests fail" \}\)$/);
            assert.equal(at("app.git"), "", "nothing was sent");
            const kept = await cli(ctx, ["worker", "delete", clone, "--json"]);
            assert.notEqual(kept.code, 0, "unpushed work is still told");

            // To another address than it fetches from, and the server hangs up after taking it.
            rmSync(join(clone, ".git/hooks/pre-push"));
            ctx.git(ctx.source, "config", "remote.origin.pushurl", ctx.url("fork.git"));
            confirm(ctx);
            ctx.server.forget();
            await ctx.server.drop("POST /fork.git/git-receive-pack");
            assert.match(await push(ctx, clone, "work", commit), /^Ok\(Pushed \{ already: false, not_recorded: None \}\)$/);
            assert.deepEqual([at("fork.git"), at("app.git")], [commit, ""]);
            const deleted = await cli(ctx, ["worker", "delete", clone, "--json"]);
            assert.equal(deleted.code, 0, deleted.err);
        });
    },

    async "a transfer that stalls is given up, for a fetch and a push"() {
        const ctx = await setup();
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        await withDaemon(ctx, async () => {
            assert.equal((await create(ctx, "one")).code, 0);
            const clone = worker(ctx, "one");
            ctx.git(clone, "switch", "-q", "-c", "work");
            ctx.git(clone, "commit", "-q", "--allow-empty", "-m", "mine");
            // Something new to fetch. Both look at the remote's branches first, which is answered: only the transfers stall.
            ctx.commit("newer");
            const transfers = ["POST /app.git/git-receive-pack", "POST /app.git/git-upload-pack command=fetch"];
            ctx.server.forget();
            await ctx.server.silent(transfers.map((transfer) => `^${transfer}$`).join("|"));
            const [created, pushed] = await Promise.all([
                create(ctx, "two"),
                push(ctx, clone, "work", ctx.git(clone, "rev-parse", "HEAD")),
            ]);
            assert.match(created.err, /connection to 127\.0\.0\.1 failed, tried 3 times: no data for 30s/);
            assert.match(pushed, /Connection \{ host: "127\.0\.0\.1", attempts: 3, reason: "no data for 30s" \}/);
            assert.equal(ctx.git(join(ctx.root, "app.git"), "branch", "--list", "work"), "");
            assert.ok(!existsSync(worker(ctx, "two")));
            assert.deepEqual(ctx.server.stalled().sort(), transfers.flatMap((transfer) => [transfer, transfer, transfer]));
            await ctx.server.silent();
        });
    },

    async "what a submodule's own settings say is never asked"() {
        const ctx = await setup();
        for (const name of ["lib", "deep"]) {
            ctx.remote(`${name}.git`);
            ctx.git(ctx.dir, "clone", "-q", join(ctx.root, `${name}.git`), name);
        }
        const commit = (name, file) => {
            writeFileSync(join(ctx.dir, name, file), file);
            ctx.git(join(ctx.dir, name), "add", ".");
            ctx.git(join(ctx.dir, name), "commit", "-q", "-m", file);
            ctx.git(join(ctx.dir, name), "push", "-q", "origin", "HEAD:main");
        };
        commit("deep", "one");
        ctx.git(join(ctx.dir, "lib"), "submodule", "--quiet", "add", ctx.url("deep.git"), "deep");
        commit("lib", "one");
        ctx.git(ctx.upstream, "submodule", "--quiet", "add", ctx.url("lib.git"), "lib");
        ctx.commit("with-lib");
        ctx.git(ctx.source, "pull", "-q", join(ctx.root, "app.git"), "main");
        ctx.git(ctx.source, "submodule", "--quiet", "update", "--init", "--recursive");
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        const elsewhere = ctx.url("elsewhere.git");
        for (const module of ["lib", "lib/modules/deep"]) ctx.git(join(ctx.source, ".git/modules", module), "config", "remote.origin.url", elsewhere);
        const take = (outer, inner) => ctx.git(join(outer, inner), "pull", "-q", join(ctx.root, `${inner}.git`), "main");
        await withDaemon(ctx, async () => {
            commit("lib", "two");
            take(ctx.upstream, "lib");
            ctx.commit("newer-lib");
            ctx.server.forget();
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.ok(ctx.server.requests().some((r) => r.startsWith("POST /lib.git") && r.endsWith(LOGIN)));

            // One inside it, which the checkout needs: no address can be trusted, so it says what to do.
            commit("deep", "two");
            take(join(ctx.dir, "lib"), "deep");
            commit("lib", "three");
            take(ctx.upstream, "lib");
            ctx.commit("newest-lib");
            ctx.git(ctx.source, "config", "submodule.recurse", "true");
            const refused = await create(ctx, "two");
            assert.notEqual(refused.code, 0);
            assert.match(refused.err, /submodule lib\/deep needs a commit.*git submodule update/s);
            assert.ok(!ctx.server.requests().some((r) => /elsewhere|deep/.test(r)), ctx.server.requests().join("\n"));

            // What the message says to do, as it says it.
            const said = JSON.parse(`"${/\`(git submodule foreach .*?get-url origin\)\\"')\`/s.exec(refused.err)[1]}"`);
            const shown = () => execFileSync("/bin/sh", ["-c", said], { cwd: ctx.source, env: ctx.env }).toString().trim().split("\n");
            assert.deepEqual(shown(), [`lib ${elsewhere}`, `lib/deep ${elsewhere}`]);
            ctx.git(join(ctx.source, "lib"), "remote", "set-url", "origin", ctx.url("lib.git"));
            ctx.git(join(ctx.source, "lib/deep"), "remote", "set-url", "origin", ctx.url("deep.git"));
            // One stays wrong when a setting rewrites it, until that's gone.
            const deep = join(ctx.source, "lib/deep");
            ctx.git(deep, "config", `url.${elsewhere}.insteadOf`, ctx.url("deep.git"));
            assert.deepEqual(shown(), [`lib ${ctx.url("lib.git")}`, `lib/deep ${elsewhere}`]);
            assert.ok(refused.err.includes("git config --show-origin --get-regexp '^url[.]'"), refused.err);
            const [, rewrite] = /\t(\S+) /.exec(ctx.git(deep, "config", "--show-origin", "--get-regexp", "^url[.]"));
            ctx.git(deep, "config", "--unset", rewrite);
            assert.deepEqual(shown(), [`lib ${ctx.url("lib.git")}`, `lib/deep ${ctx.url("deep.git")}`]);
            ctx.git(ctx.source, "fetch", "-q", "--recurse-submodules=yes");
            const retried = await create(ctx, "two");
            assert.equal(retried.code, 0, retried.err);
            assert.ok(!ctx.server.requests().some((r) => r.includes("elsewhere")));
        });
    },

    async "large files come and go with the daemon's login"() {
        if (!lfs) return console.log("     skipped: no git-lfs installed, nor in cli/target/git-lfs/");
        const ctx = await setup({ large: true });
        ctx.git(ctx.source, "remote", "set-head", "origin", "main");
        ctx.git(ctx.upstream, "remote", "set-url", "origin", ctx.url("app.git"));
        ctx.git(ctx.upstream, "lfs", "track", "*.bin");
        const file = "large ".repeat(50_000);
        ctx.commit("one.bin", file);
        const receives = () => ctx.server.requests().filter((r) => r.includes("/large/") || r.includes("/info/lfs"));
        await withDaemon(ctx, async () => {
            ctx.server.forget();
            const created = await create(ctx, "one");
            assert.equal(created.code, 0, created.err);
            assert.equal(readFileSync(join(worker(ctx, "one"), "one.bin"), "utf8"), file);
            assert.equal(receives().filter((r) => r.startsWith("GET")).length, 1, receives().join("\n"));

            const clone = worker(ctx, "one");
            ctx.git(clone, "switch", "-q", "-c", "work");
            writeFileSync(join(clone, "two.bin"), file + "mine");
            ctx.git(clone, "add", ".");
            ctx.git(clone, "commit", "-q", "-m", "two");
            ctx.server.forget();
            assert.match(await push(ctx, clone, "work", ctx.git(clone, "rev-parse", "HEAD")), /^Ok/);
            assert.deepEqual(receives().filter((r) => r.startsWith("PUT")).length, 1);

            // Another file, from checkouts that leave pointers.
            const settings = readFileSync(join(ctx.home, ".gitconfig"), "utf8");
            writeFileSync(join(ctx.home, ".gitconfig"), settings.replace("filter-process", "filter-process --skip"));
            writeFileSync(join(clone, "skipped.bin"), file + "skipped");
            ctx.git(clone, "add", ".");
            ctx.git(clone, "commit", "-q", "-m", "skipped");
            ctx.server.forget();
            assert.match(await push(ctx, clone, "work", ctx.git(clone, "rev-parse", "HEAD")), /^Ok/);
            assert.equal(receives().filter((r) => r.startsWith("PUT")).length, 1, receives().join("\n"));
            writeFileSync(join(ctx.home, ".gitconfig"), settings);

            // To a fork that has none of them: the branch's files go there too, also the one the project had.
            ctx.remote("fork.git");
            ctx.git(ctx.source, "config", "remote.origin.pushurl", ctx.url("fork.git"));
            confirm(ctx);
            ctx.server.forget();
            assert.match(await push(ctx, clone, "work", ctx.git(clone, "rev-parse", "HEAD")), /^Ok/);
            assert.equal(receives().filter((r) => r.startsWith("PUT /large/fork.git/")).length, 3, receives().join("\n"));
            ctx.git(ctx.source, "config", "--unset", "remote.origin.pushurl");
            confirm(ctx);

            // One the server doesn't give: nothing is made, and the checkout doesn't try by itself.
            const oid = ctx.git(ctx.upstream, "rev-parse", ctx.commit("three.bin", file + "3") + ":three.bin");
            const pointer = ctx.git(ctx.upstream, "cat-file", "blob", oid);
            const lost = /sha256:(\w+)/.exec(pointer)[1];
            await ctx.server.lose(lost);
            ctx.server.forget();
            const refused = await create(ctx, "two");
            assert.notEqual(refused.code, 0);
            assert.match(refused.err, /missing/);
            assert.ok(!receives().some((r) => r.includes(lost)), "it wasn't there to get");
            assert.ok(!existsSync(worker(ctx, "two")), "no checkout was left to try by itself");

            // An address the project commits: only with the user's word.
            await ctx.server.lose();
            ctx.commit(".lfsconfig", `[lfs]\n\turl = ${ctx.server.url}/elsewhere.git/info/lfs\n`);
            ctx.server.forget();
            const named = await create(ctx, "three");
            assert.notEqual(named.code, 0);
            assert.ok(!ctx.server.requests().some((r) => r.includes("elsewhere")));
            // What the message says to do, as it says it.
            const [, address, record] = /`git config lfs\.url '(\S+)'`.* remove (\S+address\.json)/.exec(named.err);
            cpSync(join(ctx.root, "large/app.git"), join(ctx.root, "large/elsewhere.git"), { recursive: true });
            ctx.git(ctx.source, "config", "lfs.url", address);
            rmSync(record);
            const confirmed = await create(ctx, "three");
            assert.equal(confirmed.code, 0, confirmed.err);
            assert.equal(readFileSync(join(worker(ctx, "three"), "three.bin"), "utf8"), file + "3");
            assert.ok(ctx.server.requests().some((r) => r.includes("/large/elsewhere.git/")));
        });
    },
};

const only = process.argv.slice(2);
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    if (only.length && !only.some((part) => name.includes(part))) continue;
    console.log(`run  ${name}`);
    const started = performance.now();
    try {
        await test();
        console.log(`ok   ${name} (${Math.round(performance.now() - started)} ms)`);
    } catch (error) {
        failed++;
        console.error(`FAIL ${name}\n     ${error.stack}`);
    } finally {
        made.splice(0).forEach(cleanUp);
    }
}
process.exit(failed ? 1 : 0);
