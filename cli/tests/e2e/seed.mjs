// The `questions` seed (seeds/questions.toml), which the user tries the question card with: each of its sessions asks what
// it's named for. The sessions run on the host here, so the kinds only a sandboxed session is asked are dev.mjs's, which
// starts the whole seed.
// Usage (in cli/): cargo build && node tests/e2e/seed.mjs, or `mise run cli:test:sockets`.
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";

import { liveSession, pitonArgs, testEnv, writeConfig } from "./config.mjs";
import { answering, asksAsSeeded, said, seeded } from "./questions.mjs";
import { cli, git, piton, sleep, viewClient } from "./worker-fixture.mjs";

const cliRoot = resolve(import.meta.dirname, "../..");
const seed = JSON.parse(execFileSync(piton, ["dev", "check", "questions", "--json"], { encoding: "utf8" }));
const dir = realpathSync(mkdtempSync(join(tmpdir(), "ps-")));
const project = seed.projects[0];
const source = join(dir, "projects", project.name);
const ctx = { dir, source, env: testEnv({ PI_CODING_AGENT_DIR: join(dir, "agent") }) };

/// The project as `piton dev up` plants it: its files in one commit, and a bare origin workers are made from.
function plant() {
    const origin = join(dir, "origin.git");
    for (const folder of [source, join(dir, "agent"), join(dir, "state")]) mkdirSync(folder, { recursive: true });
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
    git(source, "init", "-q", "-b", "main");
    for (const [path, text] of Object.entries(project.files)) {
        mkdirSync(dirname(join(source, path)), { recursive: true });
        writeFileSync(join(source, path), text);
    }
    git(source, "config", "user.email", "t@t");
    git(source, "config", "user.name", "t");
    git(source, "add", "--all", "--force");
    git(source, "commit", "-q", "-m", "Seed");
    git(source, "remote", "add", "origin", origin);
    git(source, "push", "-q", "-u", "origin", "main");
    git(source, "remote", "set-head", "origin", "main");
}

plant();
// With the real pi package and the permissions a dev instance has (src/dev/instance.rs).
writeConfig(dir, {
    host: {
        projects: { folders: [join(dir, "projects")] },
        development: { socket: join(dir, "state/piton.sock") },
        logging: { file: join(dir, "piton.log") },
        pi: { package: join(cliRoot, "../pi"), args: ["-e", join(cliRoot, "tests/fixtures/faux-extension.ts"), "--model", "faux/faux-1"] },
        integrations: { mise: { enabled: false }, tailscale: { enabled: false } },
    },
    project: { tools: { permissions: { allow: ["faux_*", "bash(sleep *)"] } } },
});
const daemon = spawn(piton, pitonArgs(dir, ["daemon"]), { env: ctx.env, stdio: ["ignore", "ignore", "pipe"] });
let log = "";
daemon.stderr.on("data", (chunk) => (log += chunk));
for (let i = 0; i < 200 && !log.includes("listening"); i++) await sleep(50);

const titles = seed.projects.flatMap((p) => p.sessions.map((s) => s.title));
let failed = 0;
async function check(name, body) {
    console.log(`run  ${name}`);
    try {
        await body();
        console.log(`ok   ${name}`);
    } catch (e) {
        failed++;
        console.log(`FAIL ${name}\n     ${e.stack?.split("\n").slice(0, 6).join("\n     ")}`);
    }
}

await check("every session of the seed says what it asks", async () => {
    assert.deepEqual(titles.filter((title) => !(title in seeded)), ["Worker with work"], "that one asks nothing");
    assert.deepEqual(Object.keys(seeded).filter((title) => !titles.includes(title)), []);
});

const c = viewClient(join(dir, "state/piton.sock"));
const question = (key) =>
    c.lines
        .filter((l) => l.session === key && (l.type === "snapshot" || l.change?.op === "state"))
        .map((l) => (l.type === "snapshot" ? l.state : l.change.state)?.question)
        .at(-1);
async function asked(key, title) {
    for (let i = 0; i < 600; i++) {
        if (asksAsSeeded(title, question(key))) return question(key);
        await sleep(50);
    }
    throw new Error(`asked ${JSON.stringify(question(key))}`);
}

for (const session of project.sessions) {
    if (seeded[session.title]?.sandbox) continue;
    await check(`asked: ${session.title}`, async () => {
        const { checkout } = session;
        if (checkout.kind === "worker") {
            const made = await cli(ctx, ["worker", "create", checkout.name, "--json"]);
            assert.equal(made.code, 0, made.err);
        }
        const live = await liveSession(c, source, {
            prompt: session.state.prompt,
            title: session.title,
            checkout: checkout.kind === "worker" ? { worker: checkout.name } : "source",
        });
        assert.equal(live.state, "live", JSON.stringify(live));
        await c.req("session.watch", { session: live.key });
        if (session.title in seeded) await asked(live.key, session.title);
        // Why each is asked, which the user reads: a rule of theirs, or none.
        const why = { "Your rule asks about a command": /Your rule asks first/, "No rule allows these commands": /No rule allows/ }[session.title];
        if (why) assert.match(said(question(live.key)), why);
        if (session.title !== "Pick one") return;
        // `again` asks it once more.
        const first = question(live.key);
        await c.req("session.answer", { session: live.key, question: first.id, answer: answering(first, "dismiss") });
        await c.wait((l) => l.session === live.key && l.change?.op === "state" && l.change.state.status === "idle");
        await c.req("session.send", { session: live.key, message_id: "again", text: "again" });
        assert.notEqual((await asked(live.key, session.title)).id, first.id);
    });
}

c.close();
daemon.kill("SIGTERM");
await new Promise((done) => daemon.on("exit", done));
if (failed) console.log(log.split("\n").slice(-30).join("\n"));
rmSync(dir, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
