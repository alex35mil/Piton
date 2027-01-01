// End-to-end tests of whose settings a sandboxed session follows: a project's local files, by whether Git has them, and
// the settings of folders above the project, by whether they're in a Git repository. Real pi in the real sandbox with
// Piton's pi package and the faux extension, as in blocks.mjs. Folders above a project count only below the user's home
// folder, so those tests make a folder there and remove it.
//
// Usage (in cli/): cargo build && node tests/e2e/trust-host.mjs, or `mise run cli:test:host`. Sandboxes don't nest, so
// in a sandbox (`piton sandbox inside`) it fails at once, naming the group.
import { execFileSync, spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

import { configHome, piton, pitonArgs } from "./config.mjs";
import { attach, away, decline, runSuite, setup } from "./sandboxed.mjs";
import { sleep, viewClient } from "./worker-fixture.mjs";

const NETWORK = /^Let .* connect to /;
/// A public host no entry of the tests' own allows.
const HOST = "www.iana.org";

const git = (cwd, ...args) =>
    execFileSync("git", ["-C", cwd, "-c", "user.name=T", "-c", "user.email=t@example.org", ...args], { encoding: "utf8" });

function write(path, text) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
}

const grant = (path) => `[sandbox.filesystem]\n"${path}" = "write"\n`;
const mcp = (host) => JSON.stringify({ mcpServers: { docs: { url: `https://${host}/mcp`, enabled: false } } });
const commit = (cwd) => (git(cwd, "add", "-f", "."), git(cwd, "commit", "-qm", "settings"));

/// Runs this checkout's `piton`: its exit code and output.
function run(ctx, ...args) {
    const out = spawnSync(piton, pitonArgs(ctx.dir, args), { cwd: ctx.ws, env: ctx.env, encoding: "utf8" });
    return { code: out.status, text: out.stdout + out.stderr };
}

/// Starts a session and says why it didn't.
const refused = (ctx) => run(ctx, "start", ctx.ws, "--source", "--title", "t", "--prompt", "hi");

/// A folder of the test's own outside every grant, and whether a session can write there.
let folders = 0;
function closed() {
    const folder = join(away(), `closed-${++folders}`);
    mkdirSync(folder);
    return folder;
}
async function writes(session, folder) {
    await session.bash(`bash touch '${folder}/written'; echo done`);
    const written = existsSync(join(folder, "written"));
    rmSync(join(folder, "written"), { force: true });
    return written;
}

const curl = `bash curl -s -o /dev/null -w 'code=%{http_code}' --max-time 10 http://${HOST}/; echo " exit=$?"`;

/// Connecting to `HOST` asks the user, who denies it.
async function asks(session) {
    const asked = session.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""), 15000);
    const done = session.bash(curl);
    const question = await asked.catch(() => undefined);
    if (question) await session.deny(question, "not in this test");
    const out = await done;
    assert.ok(question, `no question: ${out}`);
}

/// A bare `origin` for the project, which workers are made from.
function withOrigin(ctx) {
    const origin = join(ctx.dir, "origin.git");
    execFileSync("git", ["clone", "-q", "--bare", ctx.ws, origin]);
    git(ctx.ws, "remote", "add", "origin", origin);
    git(ctx.ws, "fetch", "-q");
    git(ctx.ws, "remote", "set-head", "origin", "-a");
    return origin;
}

/// A worker Piton makes of the project: its path.
function madeWorker(ctx, name) {
    const made = run(ctx, "worker", "create", name, "--json");
    assert.equal(made.code, 0, made.text);
    return JSON.parse(made.text.slice(made.text.indexOf("{"))).worker.path;
}

/// Moves the project into `<a folder below home>/above/project`: `above` holds settings for the projects below it.
function below(ctx) {
    ctx.home = mkdtempSync(join(userInfo().homedir, ".piton-test-"));
    ctx.above = join(ctx.home, "above");
    ctx.ws = join(ctx.above, "project");
    mkdirSync(ctx.ws, { recursive: true });
    git(ctx.ws, "init", "-q");
}

const prepare = () => {
    const ctx = setup("trust");
    rmSync(join(ctx.ws, ".git"), { recursive: true });
    git(ctx.ws, "init", "-q");
    return ctx;
};

const tests = {
    async "a local file Git doesn't have applies without a question"(ctx) {
        const folder = closed();
        write(join(ctx.ws, ".piton/config.local.toml"), grant(folder));
        const a = await attach(ctx);
        assert.ok(await writes(a, folder));
        await a.close();
    },

    async "a local file Git has needs the project's trust"(ctx) {
        const folder = closed();
        write(join(ctx.ws, ".piton/config.local.toml"), grant(folder));
        commit(ctx.ws);
        const start = refused(ctx);
        assert.equal(start.code, 1, start.text);
        assert.match(start.text, /needs your trust/);
        assert.equal(run(ctx, "trust", "deny").code, 0);
        const a = await attach(ctx);
        assert.ok(!(await writes(a, folder)), "declined");
        await a.close();
    },

    async "an answer about a local file holds after Git lets go of it"(ctx) {
        const folder = closed();
        const file = join(ctx.ws, ".piton/config.local.toml");
        write(file, grant(folder));
        commit(ctx.ws);
        assert.equal(run(ctx, "trust", "deny").code, 0);
        const a = await attach(ctx);
        const out = await a.bash(
            "bash git rm -q --cached .piton/config.local.toml && git -c user.name=T -c user.email=t@example.org commit -qm x; echo exit=$?",
        );
        assert.match(out, /exit=0/, out);
        await a.close();
        assert.equal(git(ctx.ws, "ls-files", ".piton"), "", "the session took it out of Git");
        assert.equal(git(ctx.ws, "ls-tree", "-r", "--name-only", "HEAD"), "", "and out of the last commit");
        assert.equal(run(ctx, "stop", "--session", String(a.key)).code, 0);
        appendFileSync(file, '[sessions.defaults]\nruntime = "host"\n');
        const next = refused(ctx);
        assert.equal(next.code, 1, next.text);
        assert.match(next.text, /`sessions\.defaults\.runtime` can't be set there/);
        writeFileSync(file, grant(folder));
        const b = await attach(ctx);
        assert.ok(!(await writes(b, folder)));
        await b.close();
    },

    async "a folder above in no repository applies without a question"(ctx) {
        below(ctx);
        const folder = closed();
        write(join(ctx.above, ".piton/config.toml"), grant(folder));
        const a = await attach(ctx);
        assert.ok(await writes(a, folder));
        await a.close();
    },

    async "a folder above in a repository needs trust of its own"(ctx) {
        below(ctx);
        const folder = closed();
        write(join(ctx.above, ".piton/config.toml"), grant(folder));
        git(ctx.above, "init", "-q");
        git(ctx.above, "add", ".piton");
        git(ctx.above, "commit", "-qm", "settings");
        const start = refused(ctx);
        assert.equal(start.code, 1, start.text);
        assert.match(start.text, /need your trust/);
        assert.equal(run(ctx, "trust", "deny", "--folder", ctx.above).code, 0);
        const a = await attach(ctx);
        assert.ok(!(await writes(a, folder)), "declined");
        await a.close();
        assert.equal(run(ctx, "stop", "--session", String(a.key)).code, 0);
        assert.equal(run(ctx, "trust", "allow", "--folder", ctx.above).code, 0);
        const b = await attach(ctx);
        assert.ok(await writes(b, folder), "trusted");
        await b.close();
    },

    async "an app answers a new project's question about the folder above it"(ctx) {
        below(ctx);
        write(join(ctx.above, ".piton/config.toml"), grant(closed()));
        git(ctx.above, "init", "-q");
        git(ctx.above, "add", ".piton");
        git(ctx.above, "commit", "-qm", "settings");
        appendFileSync(join(configHome(ctx.dir), "config.host.toml"), `\n[projects]\nfolders = ["${ctx.home}"]\n`);
        const c = viewClient(join(ctx.dir, "state/piton.sock"));
        // The daemon follows its host file as it changes.
        const open = async () => {
            for (let i = 0; i < 200; i++) {
                const reply = await c.reqRaw("project.open", { project: ctx.ws });
                if (reply.ok) return reply.data;
                await sleep(50);
            }
            assert.fail("the project folder isn't taken");
        };
        const asked = await open();
        assert.equal(asked.state, "trust_needed", JSON.stringify(asked));
        const { needed } = asked;
        assert.deepEqual([needed.about, needed.source], ["folder", ctx.above]);
        const answer = { workspace: ctx.ws, about: needed.about, source: needed.source, decision: "declined", repository: needed.repository, grants: needed.grants };
        const other = await c.reqRaw("trust.decide", { ...answer, source: ctx.home });
        assert.equal(other.ok, false, "not what it asked about");
        assert.match(other.error, /isn't what .* asks about/);
        assert.equal((await open()).state, "trust_needed", "nothing was recorded");
        assert.equal((await c.req("trust.decide", answer)).trust.state, "declined");
        assert.equal((await open()).state, "ready");
        c.close();
    },

    async "settings above that link into a repository need trust, and so do cloned skills"(ctx) {
        below(ctx);
        const folder = closed();
        const dotfiles = join(ctx.home, "dotfiles");
        write(join(dotfiles, "piton/config.toml"), grant(folder));
        git(dotfiles, "init", "-q");
        symlinkSync(join(dotfiles, "piton"), join(ctx.above, ".piton"));
        assert.match(refused(ctx).text, /need your trust/);
        assert.equal(run(ctx, "trust", "deny", "--folder", ctx.above).code, 0);
        const a = await attach(ctx);
        assert.ok(!(await writes(a, folder)), "declined");
        await a.close();
        assert.equal(run(ctx, "stop", "--session", String(a.key)).code, 0);

        // Trusted, it's for the very repository the link leads to.
        assert.equal(run(ctx, "trust", "allow", "--folder", ctx.above).code, 0);
        const grants = () => run(ctx, "config", "get", "sandbox").text.includes(folder);
        assert.ok(grants(), "trusted");
        renameSync(dotfiles, join(ctx.home, "first"));
        write(join(dotfiles, "piton/config.toml"), grant(folder));
        git(dotfiles, "init", "-q");
        assert.ok(!grants(), "another one at its path");
        assert.match(refused(ctx).text, /isn't the repository you answered for before/);
        rmSync(join(dotfiles, ".git"), { recursive: true });
        writeFileSync(join(dotfiles, ".git"), "gitdir: nowhere\n");
        assert.ok(!grants(), "one nobody can tell");
        assert.match(run(ctx, "trust", "status", "--folder", ctx.above).text, /nobody can tell which repository/);
        assert.equal(run(ctx, "trust", "allow", "--folder", ctx.above).code, 1);
        const b = await attach(ctx);
        assert.ok(!(await writes(b, folder)));
        await b.close();
        assert.equal(run(ctx, "stop", "--session", String(b.key)).code, 0);
        rmSync(dotfiles, { recursive: true });
        renameSync(join(ctx.home, "first"), dotfiles);
        assert.ok(grants(), "the first one is back");

        rmSync(join(ctx.above, ".piton"));
        assert.equal(run(ctx, "trust", "reset", "--folder", ctx.above).code, 1, "nothing in a repository is left");
        write(join(ctx.above, ".agents/skills/one/SKILL.md"), "---\nname: one\ndescription: d\n---\n");
        const skills = () => run(ctx, "config", "get", "instructions").text.includes(join(ctx.above, ".agents/skills"));
        assert.ok(skills(), "the user's own");
        git(join(ctx.above, ".agents/skills"), "init", "-q");
        assert.ok(!skills());
        const status = () => JSON.parse(run(ctx, "trust", "status", "--folder", ctx.above, "--json").text).trust.state;
        assert.equal(status(), "needed");
        for (const [decision, state] of [["allow", "trusted"], ["deny", "declined"], ["reset", "needed"]]) {
            assert.equal(run(ctx, "trust", decision, "--folder", ctx.above).code, 0);
            assert.deepEqual([status(), skills()], [state, state === "trusted"], decision);
        }
    },

    async "a command the project allows on the host runs there from a worker Piton made, not from another"(ctx) {
        const folder = closed();
        const command = (name) => `touch '${folder}/${name}'`;
        const granted = ["made", "other"].map((name) => `[[sandbox.commands]]\nmatch = "bash(${command(name)})"\nruntime = "host"\n`);
        write(join(ctx.ws, ".piton/config.toml"), granted.join("\n"));
        commit(ctx.ws);
        const origin = withOrigin(ctx);
        assert.equal(run(ctx, "trust", "allow").code, 0);
        const source = ctx.ws;
        const made = madeWorker(ctx, "made");
        const other = join(`${source}.workers`, "other");
        execFileSync("git", ["clone", "-q", origin, other]);
        git(other, "config", "agent.source", source);
        for (const [path, name, allowed] of [[made, "made", true], [other, "other", false]]) {
            ctx.ws = path;
            let asked = 0;
            const session = await attach(ctx, { worker: true, onRecord: (rec, c) => (asked += decline(rec, c)) });
            const out = await session.bash(`bash ${command(name)}`);
            assert.deepEqual([existsSync(join(folder, name)), asked > 0], [allowed, !allowed], `${name}: ${out}`);
            await session.close();
        }
    },

    async "the network gate stops trusting a local file once Git has it"(ctx) {
        appendFileSync(join(configHome(ctx.dir), "config.toml"), '\n[sandbox]\nprofile = "strict"\n');
        const file = join(ctx.ws, ".piton/mcp.local.json");
        write(file, mcp(HOST));
        const a = await attach(ctx);
        assert.match(await a.bash(curl), /code=(200|30\d)/, "the user's own");
        commit(ctx.ws);
        await asks(a);
        git(ctx.ws, "rm", "-q", "--cached", ".piton/mcp.local.json");
        git(ctx.ws, "commit", "-qm", "gone");
        writeFileSync(file, mcp(HOST) + "\n");
        await asks(a);
        await a.close();
    },

    async "a running session asks again once Git has the file that allowed a call"(ctx) {
        write(join(ctx.ws, ".piton/config.local.toml"), '[tools.permissions]\nallow = ["bash(echo mine*)"]\ndefault_mode = "ask"\n');
        const questions = [];
        const a = await attach(ctx, {
            onRecord(rec, c) {
                if (decline(rec, c)) questions.push(rec.title);
            },
        });
        assert.match(await a.bash("bash echo mine"), /mine\\n/);
        assert.deepEqual(questions, [], "allowed");
        commit(ctx.ws);
        await a.bash("bash echo mine");
        assert.equal(questions.length, 1, "asked");
        await a.close();
    },

    async "the network gate asks about a host only an unreadable file above names, asked about or not"(ctx) {
        below(ctx);
        appendFileSync(join(configHome(ctx.dir), "config.toml"), '\n[sandbox]\nprofile = "strict"\n');
        const servers = { docs: { url: `https://${HOST}/mcp`, enabled: false } };
        const file = join(ctx.above, ".piton/mcp.local.json");
        write(file, JSON.stringify({ mcpServers: servers, unknown: 1 }));
        git(ctx.above, "init", "-q");
        const a = await attach(ctx);
        await asks(a);
        writeFileSync(file, mcp(HOST));
        await asks(a);
        await a.close();
    },

    async "the network gate asks in a worker about a host only its .agents names"(ctx) {
        appendFileSync(join(configHome(ctx.dir), "config.toml"), '\n[sandbox]\nprofile = "strict"\n');
        git(ctx.ws, "commit", "-q", "--allow-empty", "-m", "x");
        withOrigin(ctx);
        ctx.ws = madeWorker(ctx, "one");
        write(join(ctx.ws, ".agents/mcp.local.json"), mcp(HOST));
        const a = await attach(ctx, { worker: true });
        await asks(a);
        await a.close();
    },

    async "the network gate asks about a host only a file in .agents names"(ctx) {
        appendFileSync(join(configHome(ctx.dir), "config.toml"), '\n[sandbox]\nprofile = "strict"\n');
        write(join(ctx.ws, ".agents/mcp.local.json"), mcp(HOST));
        const a = await attach(ctx);
        await asks(a);
        await a.close();
    },
};

await runSuite("trust-host.mjs", tests, {
    prepare,
    cleanup: (ctx) => ctx.home && rmSync(ctx.home, { recursive: true, force: true }),
});
