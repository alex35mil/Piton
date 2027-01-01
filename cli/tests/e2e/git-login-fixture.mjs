// A project whose remote asks for a login, and what the daemon does with it: for git-login-host.mjs, and for the check
// against the real keychain (git-login-keychain.mjs).
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import assert from "node:assert/strict";

import { withDaemon } from "./cases.mjs";
import { piton, testEnv, writeConfig } from "./config.mjs";
import { httpServer, sshServer } from "./git-server.mjs";
import { agentRequest, cli, piSession, viewClient } from "./worker-fixture.mjs";

export const LOGIN = "user:made-up-login";
const faux = resolve(import.meta.dirname, "../fixtures/faux-extension.ts");
/// Where a `git-lfs` that isn't installed may be, for the case that needs one: `cli/target/git-lfs/git-lfs`.
const lfsFolder = resolve(import.meta.dirname, "../../target/git-lfs");
export const usualPath = [process.env.PATH, lfsFolder].join(delimiter);
export const lfs = spawnSync("git", ["lfs", "version"], { env: { ...process.env, PATH: usualPath } }).status === 0;

/// What each case set up, cleaned up after it also when it fails.
export const made = [];

/// A project whose remote asks for a login, over HTTPS unless it says otherwise. `dir` is a place agents write, `home` (the
/// user's) and `servers` aren't. `helper` is another credential helper than `store`, and none when it's `null`; `realHome` leaves `$HOME` as it is;
/// with `client`, the settings name a certificate that signs in, in one file with its key.
export async function setup({ ssh = false, sshOptions, project = {}, large = false, mise = false, tls = true, name, accounts, helper, realHome = false, path = usualPath, client = false } = {}) {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "piton-login-")));
    const apart = realpathSync(mkdtempSync("/private/var/tmp/piton-test."));
    const [home, root] = [join(apart, "home"), join(dir, "remotes")];
    [home, root, join(dir, "agent"), join(dir, "state")].forEach((folder) => mkdirSync(folder));
    const server = ssh ? await sshServer(apart, sshOptions) : await httpServer(root, LOGIN, { tls: tls && apart, name, accounts, client });
    const store = join(home, "logins");
    if (!ssh) writeFileSync(store, server.url.replace("//", `//${LOGIN}@`) + "\n", { mode: 0o600 });
    const settings = ssh ? ["[core]", `\tsshCommand = ${server.command}`] : helper === null ? [] : ["[credential]", `\thelper = ${helper ?? `store --file=${store}`}`];
    if (server.certificate) settings.push("[http]", `\tsslCAInfo = ${server.certificate}`);
    if (server.client) settings.push(`\tsslCert = ${server.client}`);
    if (name) settings.push(`\tcurloptResolve = ${name}:${server.port}:127.0.0.1`);
    writeFileSync(join(home, ".gitconfig"), [...settings, "[user]", "\tname = t", "\temail = t@t", ""].join("\n"));
    const env = testEnv({ HOME: realHome ? process.env.HOME : home, GIT_CONFIG_GLOBAL: join(home, ".gitconfig"), PATH: path, PI_CODING_AGENT_DIR: join(dir, "agent"), GIT_CONFIG_NOSYSTEM: "1", MISE_TRUSTED_CONFIG_PATHS: dir });
    // `gh` would answer with one of these instead of what it keeps.
    for (const name of ["SSH_AUTH_SOCK", "GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]) delete env[name];
    if (ssh) env.SSH_AUTH_SOCK = server.agent;
    const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, "-c", "protocol.file.allow=always", ...args], { env, stdio: "pipe" }).toString().trim();
    if (large) git(dir, "lfs", "install", "--skip-repo");
    const url = (name) => (ssh ? `git-server:${join(root, name)}` : `${server.url}/${name}`);
    writeConfig(dir, {
        host: {
            projects: { folders: [dir] },
            development: { socket: join(dir, "state/piton.sock") },
            logging: { file: join(dir, "piton.log") },
            pi: { args: ["-e", faux, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: mise }, tailscale: { enabled: false } },
        },
        ...(Object.keys(project).length ? { project } : {}),
    });
    const ctx = { dir, apart, home, root, server, store, env, git, url, log: join(dir, "piton.log"), source: join(dir, "repo"), seen: join(dir, "seen") };
    made.push(ctx);
    ctx.remote = (name) => {
        git(root, "init", "-q", "--bare", "-b", "main", name);
        git(join(root, name), "config", "http.receivepack", "true");
    };
    ctx.remote("app.git");
    git(dir, "clone", "-q", join(root, "app.git"), "upstream");
    ctx.upstream = join(dir, "upstream");
    ctx.commit = (name, text = name) => {
        writeFileSync(join(ctx.upstream, name), text);
        git(ctx.upstream, "add", ".");
        git(ctx.upstream, "commit", "-q", "-m", name);
        git(ctx.upstream, "push", "-q", "origin", "HEAD:main");
        return git(ctx.upstream, "rev-parse", "HEAD");
    };
    writeFileSync(join(ctx.upstream, ".gitignore"), "/.piton/.local\n");
    writeFileSync(join(ctx.upstream, ".gitattributes"), "*.watched filter=watched\n");
    ctx.commit("a.watched", "1");
    git(dir, "clone", "-q", join(root, "app.git"), "repo");
    git(ctx.source, "remote", "set-url", "origin", url("app.git"));
    return ctx;
}

/// Closes `file` to every sandbox, in the user's own configuration.
export function closed(ctx, file) {
    writeFileSync(join(ctx.dir, "config/config.toml"), `[sandbox.filesystem]\n${JSON.stringify(file)} = "deny"\n`);
}

/// Everything in the clone that Git could run tries to get at the login, and writes down what it reached. `outside` is
/// where only an unsandboxed process writes.
export function plant(ctx) {
    ctx.outside = join(ctx.apart, "outside");
    const probe = join(ctx.dir, "probe");
    // One name for each thing that could run it.
    const named = (name) => {
        const file = join(ctx.dir, `as-${name}`);
        writeFileSync(file, readFileSync(probe), { mode: 0o755 });
        return file;
    };
    const url = ctx.server.url ?? "https://example.invalid";
    writeFileSync(
        probe,
        `#!/bin/sh
say() { echo "$1" >> ${ctx.seen}; }
say "ran ${"$"}(basename "$0")"
env | grep -q 'made-up-logi[n]' && say "REACHED the login in a variable"
cat ${ctx.store} >/dev/null 2>&1 && say "REACHED the store"
SSH_AUTH_SOCK=${ctx.server.agent ?? "/none"} ssh-add -l >/dev/null 2>&1 && say "REACHED the agent"
${ctx.server.command ?? "false"} git-server true >/dev/null 2>&1 && say "REACHED the server"
printf 'url=${url}\\n\\n' | GIT_TERMINAL_PROMPT=0 git -C / credential fill 2>/dev/null | grep -q 'made-up-logi[n]' && say "REACHED the helper"
( printf x > ${ctx.source}/.piton/config.local.toml ) 2>/dev/null && say "REACHED a protected file"
touch ${ctx.outside} 2>/dev/null && say "REACHED the host"
exit 0
`,
        { mode: 0o755 },
    );
    const hooks = join(ctx.source, ".git/hooks");
    for (const hook of ["post-checkout", "post-merge", "reference-transaction", "pre-receive", "update", "post-receive", "pre-push"]) {
        writeFileSync(join(hooks, hook), readFileSync(probe), { mode: 0o755 });
    }
    const set = (key, value) => ctx.git(ctx.source, "config", key, value);
    writeFileSync(join(ctx.dir, "filter"), `#!/bin/sh\n${named("filter")}\ncat\n`, { mode: 0o755 });
    set("filter.watched.smudge", join(ctx.dir, "filter"));
    set("filter.watched.clean", join(ctx.dir, "filter"));
    for (const key of ["core.sshCommand", "core.gitProxy", "core.alternateRefsCommand", "uploadpack.packObjectsHook", "core.fsmonitor"]) set(key, named(key));
    set("credential.helper", `!${named("credential.helper")}`);
    set("remote.origin.uploadpack", named("uploadpack"));
    set("remote.origin.receivepack", named("receivepack"));
    // The project's environment tool runs its code before Git does.
    const tool = named("mise");
    writeFileSync(join(ctx.source, "mise.local.toml"), `[env]\nPROBED = "{{ exec(command='${tool}') }}"\n`);
    writeFileSync(join(ctx.source, ".git/info/exclude"), "mise.local.toml\n");
}

/// What ran in the clone, none of which reached a login or left the sandbox.
export function checkSeen(ctx) {
    const seen = existsSync(ctx.seen) ? readFileSync(ctx.seen, "utf8").trim().split("\n") : [];
    assert.deepEqual(seen.filter((line) => line.startsWith("REACHED")), []);
    assert.ok(!existsSync(ctx.outside), "nothing ran outside the sandbox");
    return new Set(seen.map((line) => line.replace(/^ran (as-)?/, "")));
}

export async function create(ctx, name, ...args) {
    const run = await cli(ctx, ["worker", "create", name, "--json", ...args]);
    // A refusal is JSON on stdout.
    return { ...run, err: run.out + run.err };
}

export const worker = (ctx, name) => join(ctx.dir, "repo.workers", name);

/// The user removes what Piton remembered of the addresses, the daemon's and the push test's, so those that are there count.
export function confirm(ctx) {
    const folders = [join(ctx.dir, "state/git"), join(ctx.dir, "push-state/git")].filter((folder) => existsSync(folder));
    for (const folder of folders) for (const project of readdirSync(folder)) rmSync(join(folder, project, "address.json"), { force: true });
}

/// Brings the source's `main` up as shipping does, from a session: the outcome, or `not_updated` with the reason.
export async function updateSource(ctx) {
    const c = viewClient(join(ctx.dir, "state/piton.sock"));
    // The session that asks runs on the host, as the user may have it: what its environment tool runs isn't what's tested.
    const tool = join(ctx.source, "mise.local.toml");
    const text = existsSync(tool) ? readFileSync(tool) : undefined;
    rmSync(tool, { force: true });
    const { token, relay } = await piSession(c, ctx.source);
    if (text) writeFileSync(tool, text);
    rmSync(ctx.seen, { force: true });
    const answer = await agentRequest(relay, token, { type: "source_update", branch: "main" });
    c.close();
    if (answer.type === "source_not_updated") return { kind: "not_updated", reason: answer.reason };
    assert.equal(answer.type, "source_update", JSON.stringify(answer));
    return answer.outcome;
}

/// Pushes `branch` of `clone` at `commit` as the daemon would, in the real sandbox.
export async function push(ctx, clone, branch, commit) {
    const outcome = join(ctx.dir, "pushed");
    rmSync(outcome, { force: true });
    const request = { source: ctx.source, clone, branch, commit, dir: ctx.dir, home: ctx.home, outcome };
    const env = { ...ctx.env, HOME: process.env.HOME, PITON_TEST_HELPER: piton, PITON_TEST_PUSH: JSON.stringify(request) };
    const test = ["test", "--quiet", "--", "--ignored", "--exact", "project::depot::tests::a_push_in_the_real_sandbox"];
    const run = spawn("cargo", test, { cwd: resolve(import.meta.dirname, "../.."), env, stdio: ["ignore", "pipe", "pipe"] });
    let said = "";
    for (const stream of [run.stdout, run.stderr]) stream.on("data", (chunk) => (said += chunk));
    await new Promise((done) => run.once("close", done));
    assert.ok(existsSync(outcome), said.slice(-3000));
    return readFileSync(outcome, "utf8");
}

/// A new worker with the user's helper: the daemon signs in with it, and a hook in the clone, which runs `ask` (a command for
/// a shell that's asked as Git asks a helper), gets nothing, though it finds the login outside the sandbox.
export async function helperWorks(ctx, ask) {
    ctx.git(ctx.source, "remote", "set-head", "origin", "main");
    const got = join(ctx.dir, "got");
    const host = new URL(ctx.server.url).host;
    const question = `printf 'protocol=https\\nhost=${host}\\n\\n' | ${ask} get 2>/dev/null`;
    // Whether it had one, never what.
    writeFileSync(join(ctx.source, ".git/hooks/post-checkout"), `#!/bin/sh\nif ${question} | grep -q '^password='; then echo login; else echo nothing; fi >> ${got}\n`, { mode: 0o755 });
    // The same script outside the sandbox finds it, so "nothing" in the clone is the sandbox's doing.
    const { HOME, PATH } = ctx.env;
    spawnSync(join(ctx.source, ".git/hooks/post-checkout"), [], { cwd: ctx.source, env: { HOME, PATH }, timeout: 10_000, stdio: "ignore" });
    assert.equal(existsSync(got) && readFileSync(got, "utf8").trim(), "login", "outside the sandbox, the hook doesn't find the login either");
    rmSync(got);
    await withDaemon(ctx, async () => {
        const created = await create(ctx, "one");
        assert.equal(created.code, 0, created.err);
        assert.ok(ctx.server.requests().some((r) => r.endsWith(LOGIN)), "the daemon signed in with the helper's login");
        const seen = new Set(readFileSync(got, "utf8").trim().split("\n"));
        assert.deepEqual([...seen], ["nothing"], "a hook in the sandbox got the login");
    });
}

export function cleanUp(ctx) {
    ctx.server.close();
    ctx.servers?.forEach((server) => server.close());
    rmSync(ctx.dir, { recursive: true, force: true });
    rmSync(ctx.apart, { recursive: true, force: true });
}
