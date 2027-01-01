// A dev seed's projects and sessions under a daemon of the test's own: with the real pi package and the permissions a dev
// instance has, on the host. What only a sandboxed session is asked is dev.mjs's, which starts a seed as the user does.
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import assert from "node:assert/strict";

import { caseJobs, runPool } from "../../../scripts/test-pool.mjs";
import { liveSession, piton, pitonArgs, startedSession, testEnv, writeConfig } from "./config.mjs";
import { answering, statesOf } from "./questions.mjs";
import { cli, git, sleep, viewClient } from "./worker-fixture.mjs";

const cliRoot = resolve(import.meta.dirname, "../..");

/// Starts the committed seed `name`'s projects, and none of its sessions yet.
export async function startSeed(name) {
    const seed = JSON.parse(execFileSync(piton, ["dev", "check", name, "--json"], { encoding: "utf8" }));
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "ps-")));
    // The seed checks what pi asks, not how long the faux model takes to spell out tool arguments.
    const env = testEnv({ PI_CODING_AGENT_DIR: join(dir, "agent"), PITON_FAUX_TPS: "0" });
    for (const folder of ["agent", "state"]) mkdirSync(join(dir, folder), { recursive: true });
    const folder = (project) => join(dir, "projects", project.name);
    for (const project of seed.projects) plant(dir, project, folder(project));
    writeConfig(dir, {
        host: {
            projects: { folders: [join(dir, "projects")] },
            development: { socket: join(dir, "state/piton.sock") },
            logging: { file: join(dir, "piton.log") },
            pi: { package: join(cliRoot, "../pi"), args: ["-e", join(cliRoot, "tests/fixtures/faux-extension.ts"), "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: false }, tailscale: { enabled: false } },
        },
        // src/dev/instance.rs
        project: { tools: { permissions: { allow: ["faux_*", "bash(sleep *)"] } } },
    });
    const daemon = spawn(piton, pitonArgs(dir, ["daemon"]), { env, stdio: ["ignore", "ignore", "pipe"] });
    let log = "";
    daemon.stderr.on("data", (chunk) => (log += chunk));
    for (let i = 0; i < 200 && !log.includes("listening"); i++) await sleep(50);
    const c = viewClient(join(dir, "state/piton.sock"));

    const question = (key) => statesOf(c, key).at(-1)?.question;
    /// The question the session asks once `fits` says it's the one.
    async function asked(key, fits) {
        for (let i = 0; i < 600; i++) {
            if (fits(question(key))) return question(key);
            await sleep(50);
        }
        throw new Error(`asked ${JSON.stringify(question(key))}`);
    }

    return {
        seed,
        c,
        folder,
        question,
        asked,
        status: (key) => statesOf(c, key).at(-1)?.status,
        /// Starts `session` of `project` with its prompt, watched: its key.
        async start(project, session) {
            const { checkout } = session;
            if (checkout.kind === "worker") {
                const made = await cli({ dir, source: folder(project), env }, ["worker", "create", checkout.name, "--json"]);
                assert.equal(made.code, 0, made.err);
            }
            let live = await liveSession(c, folder(project), {
                prompt: session.state.prompt,
                title: session.title,
                checkout: checkout.kind === "worker" ? { worker: checkout.name } : "source",
            });
            // On a busy Mac pi can need longer than the daemon waits for it. It's still starting then, and a retry goes on
            // with the same pi, as the user's would: a seed's checks are about what's asked, not how fast pi starts. Any
            // other failure, such as a pi that ended, fails the check.
            while (live.error === "pi didn't name its session file") {
                console.log(`slow ${session.title}: pi is still starting`);
                await c.req("session.retry", { session: live.entry.key });
                live = await startedSession(c, live.entry.key);
            }
            assert.equal(live.state, "live", JSON.stringify(live));
            await c.req("session.watch", { session: live.key });
            return live.key;
        },
        answer: (key, shown, kind, given) =>
            c.req("session.answer", { session: key, question: shown.id, answer: answering(shown, kind, given) }),
        send: (key, text) => c.req("session.send", { session: key, message_id: `m-${Math.random()}`, text }),
        /// Ends the daemon, and says what it logged last when a check failed.
        async stop(failed) {
            c.close();
            daemon.kill("SIGTERM");
            await new Promise((done) => daemon.on("exit", done));
            if (failed) console.log(log.split("\n").slice(-30).join("\n"));
            rmSync(dir, { recursive: true, force: true });
        },
    };
}

/// The project as `piton dev up` plants it: its files in one commit, its local settings ignored, and a bare origin workers are made from.
function plant(dir, project, source) {
    const origin = join(dir, `${project.name}.git`);
    mkdirSync(source, { recursive: true });
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
    git(source, "init", "-q", "-b", "main");
    for (const [path, text] of Object.entries(project.files)) {
        mkdirSync(dirname(join(source, path)), { recursive: true });
        writeFileSync(join(source, path), text);
    }
    git(source, "config", "user.email", "t@t");
    git(source, "config", "user.name", "t");
    writeFileSync(join(source, ".git/info/exclude"), "/.piton/*.local.*\n");
    git(source, "add", "--all", "--force", "--", ".", ":(exclude,top,glob).piton/*.local.*");
    git(source, "commit", "-q", "-m", "Seed");
    git(source, "remote", "add", "origin", origin);
    git(source, "push", "-q", "-u", "origin", "main");
    git(source, "remote", "set-head", "origin", "main");
}

/// Register independent checks (different projects or sessions). Flush before a dependent check.
export function checks() {
    const pending = [];
    return {
        failed: 0,
        check(name, body) {
            pending.push({ name, body });
        },
        async flush() {
            const results = await runPool(pending, caseJobs, async ({ name, body }) => {
                const start = performance.now();
                console.log(`run  ${name}`);
                await body();
                console.log(`ok   ${name} (${Math.round(performance.now() - start)} ms)`);
            });
            for (const [index, result] of results.entries()) {
                if (result.status === "rejected") {
                    this.failed++;
                    console.error(`FAIL ${pending[index].name}\n     ${result.reason.stack ?? result.reason}`);
                }
            }
            pending.length = 0;
        },
    };
}
