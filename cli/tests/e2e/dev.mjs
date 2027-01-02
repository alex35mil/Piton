// End-to-end tests of the dev instance (`piton dev`, src/dev/): each committed seed started on this checkout's daemon in
// a folder of its own, with real pi on the faux model. Host only (`cli:test:host`): the instance refuses to start in a
// sandbox, since its sessions run in sandboxes of their own.
// Usage (in cli/): cargo build && node tests/e2e/dev.mjs
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import assert from "node:assert/strict";

import { piton, requireHost, testEnv } from "./config.mjs";
import { answerAll, asksAsSeeded, seeded } from "./questions.mjs";
import { viewClient } from "./worker-fixture.mjs";

requireHost(piton, "dev.mjs", "the dev instance starts sandboxes, and they don't nest");

function setup() {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "pd-")));
    const agent = join(dir, "agent");
    mkdirSync(agent);
    // The daemon starts from a login shell's environment: a stand-in without the user's own setup.
    const shell = join(dir, "shell");
    writeFileSync(shell, '#!/bin/sh\nexec /bin/sh -c "$3"\n');
    chmodSync(shell, 0o755);
    const root = join(dir, "dev");
    // The user's global tier, whose sandbox presets and Tailscale settings the instance takes: one of the test's own.
    // Tailscale is off, so a test never listens on the port a real dev instance serves the phone on.
    const xdg = join(dir, "xdg");
    mkdirSync(join(xdg, "piton"), { recursive: true });
    writeFileSync(join(xdg, "piton/config.toml"), '[sandbox]\npresets = ["node"]\nprofile = "yolo"\n');
    writeFileSync(join(xdg, "piton/config.host.toml"), "[integrations.tailscale]\nenabled = false\n");
    const env = testEnv({ PI_CODING_AGENT_DIR: agent, SHELL: shell, XDG_CONFIG_HOME: xdg });
    return { dir, root, socket: join(root, "state/piton.sock"), env };
}

function dev(ctx, ...args) {
    const out = spawnSync(piton, ["dev", ...args, "--root", ctx.root], { env: ctx.env, encoding: "utf8" });
    return { code: out.status, out: out.stdout, err: out.stderr };
}

/// The sessions, once they're as `expected`. A seed starts many at once, and on a busy Mac pi can need longer than the daemon
/// waits for it. It's still starting then, and a retry goes on with the same pi, as in `seed-fixture.mjs`. Any other failure
/// stays one.
async function listed(c, expected) {
    const until = Date.now() + 120_000;
    while (Date.now() < until) {
        const { sessions } = await c.req("sessions.list");
        if (expected(sessions)) return sessions;
        for (const slow of sessions.filter((s) => s.state === "failed" && s.message === "pi didn't name its session file")) {
            console.log(`slow ${slow.title}: pi is still starting`);
            await c.req("session.retry", { session: slow.key });
        }
        await new Promise((r) => setTimeout(r, 50));
    }
    throw new Error(`not listed: ${JSON.stringify((await c.req("sessions.list")).sessions).slice(0, 2000)}`);
}

const tests = {
    async "a seed's sessions are listed, one resumes, and a new start replaces them"(ctx) {
        const up = dev(ctx, "up", "--seed", "many-sessions");
        assert.equal(up.code, 0, up.err);
        const config = readFileSync(join(ctx.root, "config/config.toml"), "utf8");
        assert.match(config, /presets = \["node"\]/);
        assert.doesNotMatch(config, /yolo/, "only the presets are the user's");
        const c = viewClient(ctx.socket);
        const sessions = await listed(c, (all) => all.length === 42 && all.every((s) => s.state === "stopped" || s.status === "idle"));
        assert.equal(sessions.filter((s) => s.state === "live").length, 13);
        const inWorker = sessions.find((s) => s.title === "Fix the login redirect");
        assert.deepEqual(inWorker.checkout, { kind: "worker", name: "fix-login" });
        assert.ok(existsSync(join(inWorker.workspace, "src/main.rs")));

        const project = join(ctx.root, "projects/app");
        const created = spawnSync(
            piton,
            ["--config-home", join(ctx.root, "config"), "worker", "create", "extra", "--source", project],
            { env: ctx.env, encoding: "utf8" },
        );
        assert.equal(created.status, 0, created.stderr);
        await c.req("session.resume", { session: inWorker.key });
        const resumed = (all) => all.find((s) => s.key === inWorker.key);
        const live = resumed(await listed(c, (all) => resumed(all)?.state === "live" && resumed(all).status === "idle"));
        assert.equal(live.title, inWorker.title);
        await c.req("session.watch", { session: inWorker.key });
        const shown = await c.wait((m) => m.type === "snapshot" && m.session === inWorker.key && m.items.length > 0);
        assert.match(JSON.stringify(shown.items), /The redirect now keeps the query string/);
        c.close();

        const again = dev(ctx, "up");
        assert.equal(again.code, 0, again.err);
        const fresh = viewClient(ctx.socket);
        assert.equal((await fresh.req("sessions.list")).sessions.length, 0);
        assert.ok(existsSync(join(ctx.root, "projects/scratch/.git")));
        assert.ok(!existsSync(project));
        fresh.close();
    },

    async "an invalid seed changes nothing"(ctx) {
        assert.equal(dev(ctx, "up").code, 0);
        const seed = join(ctx.dir, "bad.toml");
        writeFileSync(seed, '[[projects]]\nname = "app"\ncolour = "red"\n');
        const refused = dev(ctx, "up", "--seed", seed);
        assert.equal(refused.code, 2);
        assert.match(refused.err, /colour/);
        const c = viewClient(ctx.socket);
        await c.req("sessions.list");
        c.close();
    },

    async "live sessions reach the states they were written for"(ctx) {
        const up = dev(ctx, "up", "--seed", "live");
        assert.equal(up.code, 0, up.err);
        const c = viewClient(ctx.socket);
        const status = (all, title) => all.find((s) => s.title === title)?.status;
        await listed(
            c,
            (all) =>
                status(all, "Working") === "working" &&
                status(all, "Waiting for an answer") === "needs_input" &&
                status(all, "Idle in a worker") === "idle" &&
                all.find((s) => s.title === "Stopped")?.state === "stopped",
        );
        c.close();
    },

    // What the user tries the question card with: every session asks what it's named for.
    async "the questions seed asks every kind of question"(ctx) {
        const up = dev(ctx, "up", "--seed", "questions");
        assert.equal(up.code, 0, up.err);
        const c = viewClient(ctx.socket);
        const titles = Object.keys(seeded);
        const sessions = await listed(c, (all) => titles.every((title) => all.some((s) => s.title === title && s.state === "live")));
        const missing = [];
        for (const title of titles) {
            const { key } = sessions.find((s) => s.title === title);
            await c.req("session.watch", { session: key });
            const shown = (m) => (m.session !== key ? undefined : m.type === "snapshot" ? m.state : m.change?.op === "state" ? m.change.state : undefined);
            await c.wait((m) => asksAsSeeded(title, shown(m)?.question), 60000).catch(() => {
                missing.push([title, c.lines.map((m) => shown(m)?.question).filter(Boolean).at(-1)?.title]);
            });
        }
        assert.deepEqual(missing, []);
        c.close();
    },

    // Project setup in a real sandbox: it keeps its answers itself, and the daemon saves the files.
    async "the project-setup seed's setup is done from a sandboxed session"(ctx) {
        const up = dev(ctx, "up", "--seed", "project-setup");
        assert.equal(up.code, 0, up.err);
        const c = viewClient(ctx.socket);
        const sessions = await listed(c, (all) => all.some((s) => s.title === "New on GitHub" && s.state === "live"));
        const { key, workspace } = sessions.find((s) => s.title === "New on GitHub");
        await c.req("session.watch", { session: key });
        await c.wait((m) => m.session === key && JSON.stringify(m).includes("Where do you keep work"), 60000);
        const titles = await answerAll(c, key);
        assert.equal(titles.at(-1), "Save this setup?");
        for (const file of [".piton/config.toml", ".piton/config.local.toml"]) assert.ok(existsSync(join(workspace, file)), file);
        assert.ok(!existsSync(join(workspace, ".git/piton/project-setup.json")), "setup is done");
        c.close();
    },
};

let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    const ctx = setup();
    console.log(`run  ${name}`);
    try {
        await test(ctx);
        const stopped = dev(ctx, "stop");
        assert.equal(stopped.code, 0, stopped.err);
        assert.match(stopped.out, /dev daemon stopped/);
        assert.match(dev(ctx, "stop").out, /no dev daemon was running/);
        console.log(`ok   ${name}`);
    } catch (e) {
        failed++;
        console.log(`FAIL ${name}\n     ${e.stack}`);
        try {
            console.log(execFileSync("tail", ["-30", join(ctx.root, "logs/daemon/current.log")], { encoding: "utf8" }));
        } catch {}
    } finally {
        dev(ctx, "stop");
        rmSync(ctx.dir, { recursive: true, force: true });
    }
}
process.exit(failed ? 1 : 0);
