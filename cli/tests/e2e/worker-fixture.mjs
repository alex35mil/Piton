// What worker.mjs and worker-host.mjs share: a source checkout with an origin, the debug daemon, `piton` against the
// test's configuration, a view client that answers worker questions, the agent channel, and the loop that runs each test
// against a daemon of its own.
import { spawn, execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, mkdirSync, writeFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

import { asParts, liveSession, piton, pitonArgs, testEnv, writeConfig } from "./config.mjs";
import { startDaemon, withDaemon } from "./cases.mjs";
import { answering } from "./questions.mjs";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { stdio: "pipe" }).toString().trim();

/// Holds the making of a worker at its checkout, in the project's own hook: `reached()` says whether one waits there, and
/// `release()` lets it and later ones go on. It waits half a minute at most, also when nobody is left to release it. Each
/// call holds the ones after it, on its own.
let pauses = 0;
export function pausedCheckout(ctx, source = ctx.source) {
    const n = pauses++;
    const [paused, released] = ["paused", "released"].map((name) => join(ctx.dir, `checkout-${name}-${n}`));
    const wait = `i=0; while [ ! -e '${released}' ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i + 1)); done`;
    mkdirSync(join(source, ".git/hooks"), { recursive: true });
    writeFileSync(join(source, ".git/hooks/post-checkout"), `#!/bin/sh\ntouch '${paused}'\n${wait}\n`, { mode: 0o755 });
    return { reached: () => existsSync(paused), release: () => writeFileSync(released, "") };
}

function setup(dir) {
    const agent = join(dir, "agent");
    mkdirSync(agent);
    // Source checkout with an origin, workflow artifacts, sandbox grants, and a skipped editor index.
    const origin = join(dir, "origin.git");
    const source = join(dir, "repo");
    mkdirSync(source);
    execFileSync("git", ["init", "-q", "--bare", "-b", "main", origin]);
    git(source, "init", "-q", "-b", "main");
    git(source, "config", "user.email", "t@t");
    git(source, "config", "user.name", "t");
    writeFileSync(join(source, ".gitignore"), "/apps/.build\n/.piton/.local\n");
    mkdirSync(join(source, ".piton"));
    writeFileSync(
        join(source, ".piton/config.toml"),
        '[workers.clone]\nskipped_paths = ["apps/.build/index-build"]\n[sandbox.filesystem]\n"/source-grant" = "write"\n',
    );
    git(source, "add", ".");
    git(source, "commit", "-q", "-m", "init");
    git(source, "remote", "add", "origin", origin);
    git(source, "push", "-q", "-u", "origin", "main");
    git(source, "remote", "set-head", "origin", "main");
    mkdirSync(join(source, ".piton/.local"), { recursive: true });
    mkdirSync(join(source, "apps/.build/index-build"), { recursive: true });

    // The daemon's state folder is its socket's: apart from pi's agent directory, which a sandbox may write.
    mkdirSync(join(dir, "state"));
    const socket = join(dir, "state/piton.sock");
    const log = join(dir, "piton.log");
    writeConfig(dir, {
        host: {
            projects: { folders: [dir] },
            development: { socket },
            logging: { file: log },
            pi: { args: ["-e", ext, "--model", "faux/faux-1"] },
            integrations: { mise: { enabled: false }, tailscale: { enabled: false } },
        },
        // The apps' `session.create` (used to watch a session's dialogs) takes checkouts under a root.
        project: { sandbox: { presets: ["rust"], filesystem: { "/global-grant": "write" } } },
    });
    const env = testEnv({ PI_CODING_AGENT_DIR: agent });
    return { dir, source, log, env };
}

export function cli(ctx, args, cwd) {
    return new Promise((res) => {
        const p = spawn(piton, pitonArgs(ctx.dir, args), { env: ctx.env, cwd: cwd ?? ctx.source, stdio: ["ignore", "pipe", "pipe"] });
        let out = "";
        let err = "";
        p.stdout.on("data", (d) => (out += d));
        p.stderr.on("data", (d) => (err += d));
        p.on("exit", (code) => res({ code, out, err, json: args.includes("--json") && out.trim() ? JSON.parse(out) : undefined }));
    });
}

/// A `view` client that watches one session and answers its questions.
export function viewClient(socketPath) {
    const sock = net.connect(socketPath);
    const c = { lines: [], waiters: [], n: 0 };
    let buf = "";
    sock.on("data", (chunk) => {
        buf += chunk;
        let nl;
        while ((nl = buf.indexOf("\n")) >= 0) {
            const line = buf.slice(0, nl);
            buf = buf.slice(nl + 1);
            if (!line.trim()) continue;
            const msg = JSON.parse(line);
            c.lines.push(msg);
            for (const w of [...c.waiters]) if (w.pred(msg)) { c.waiters.splice(c.waiters.indexOf(w), 1); w.resolve(msg); }
        }
    });
    sock.write(JSON.stringify({ protocol: "view", version: 1, client: "test", device: "mac" }) + "\n");
    c.wait = (pred, ms = 20000) => {
        const hit = c.lines.find(pred);
        if (hit) return Promise.resolve(hit);
        return new Promise((res, rej) => {
            const timer = setTimeout(() => {
                c.waiters.splice(c.waiters.indexOf(waiter), 1);
                rej(new Error(`timeout; last ${JSON.stringify(c.lines.slice(-3)).slice(0, 600)}`));
            }, ms);
            const waiter = { pred, resolve: (msg) => { clearTimeout(timer); res(msg); } };
            c.waiters.push(waiter);
        });
    };
    c.waitNew = (pred, ms) => {
        const from = c.lines.length;
        return c.wait((m) => c.lines.indexOf(m) >= from && pred(m), ms);
    };
    c.reqRaw = async (type, args = {}, ms) => {
        const id = `t-${++c.n}`;
        sock.write(JSON.stringify({ id, type, ...asParts(type, args) }) + "\n");
        return c.wait((m) => m.type === "reply" && m.id === id, ms);
    };
    c.req = async (type, args = {}) => {
        const reply = await c.reqRaw(type, args);
        if (!reply.ok) throw new Error(`${type}: ${reply.error}`);
        return reply.data;
    };
    /// The next question that shows whose id starts with `prefix` (a worker question by default).
    c.question = async (prefix = "piton:worker:") => {
        const shown = (q) => q?.id.startsWith(prefix) && !c.answered.has(q.id);
        const st = await c.wait((m) => m.type === "change" && m.change.op === "state" && shown(m.change.state.question));
        return st.change.state.question;
    };
    c.answered = new Set();
    /// Answers `question` with `kind`, and what it shows.
    c.answer = async (session, question, kind, more) => {
        c.answered.add(question.id);
        await c.req("session.answer", { session, question: question.id, answer: answering(question, kind, more) });
    };
    c.close = () => sock.end();
    return c;
}

/// One request on the agent socket; `onSent` gets the open socket (to close it early).
export function agentRequest(socket, token, request, onSent) {
    return new Promise((resolve, reject) => {
        const sock = net.connect(socket);
        let buf = "";
        sock.on("data", (chunk) => (buf += chunk));
        sock.on("close", () => {
            try {
                resolve(buf.trim() ? JSON.parse(buf) : null);
            } catch (e) {
                reject(e);
            }
        });
        sock.on("error", reject);
        sock.write(JSON.stringify({ token, request }) + "\n");
        onSent?.(sock);
    });
}

/// Starts a session in `workspace` (a checkout: the source or a clone) through the creation route, on the host unless
/// `runtime` says otherwise, its first prompt `env`, and returns its key, pi's token, and the relays that send as pi and as a
/// process pi started.
export async function piSession(c, workspace, checkout = "source", runtime = "host") {
    const session = await liveSession(c, workspace, { prompt: "env", checkout, runtime });
    assert.equal(session.state, "live", JSON.stringify(session));
    const key = session.key;
    await c.req("session.watch", { session: key });
    // The prompt's tool call may have finished before the watch: in the snapshot, or in a change after it. The run must
    // have settled too: a question asked during it would end with it.
    const lines = () => c.lines.filter((l) => l.session === key);
    const doneTool = () =>
        lines()
            .flatMap((l) => (l.type === "snapshot" ? l.items : l.change?.item ? [l.change.item] : []))
            .find((i) => i?.type === "tool" && i.status === "done");
    const status = () => lines().map((l) => (l.type === "snapshot" ? l.state?.status : l.change?.op === "state" ? l.change.state.status : undefined)).filter(Boolean).at(-1);
    await c.wait(() => doneTool() !== undefined && status() === "idle");
    const tool = doneTool();
    const { token, relay, childRelay } = JSON.parse((await c.req("session.tool_output", { session: key, call_id: tool.call_id })).content[0].text);
    return { key, token, relay, childRelay };
}


/// Each worker test gets its own daemon and source. A restart never overlaps the previous process.
export async function runWorker(test, dir) {
    await withDaemon(setup(dir), async (ctx) => {
        ctx.restart = async (meanwhile, signal = "SIGTERM") => {
            ctx.daemon.kill(signal);
            await ctx.daemon.exited;
            meanwhile?.();
            ctx.daemon = await startDaemon(ctx);
        };
        await test(ctx);
    });
}

/// The host, project-app and browser suites stay serial.
export async function runTests(tests) {
    let failed = 0;
    for (const [name, test] of Object.entries(tests)) {
        console.log(`run  ${name}`);
        const start = performance.now();
        const dir = realpathSync(mkdtempSync(join(tmpdir(), "piton-worker-")));
        try {
            await runWorker(test, dir);
        } catch (error) {
            failed++;
            console.error(`FAIL ${name}\n     ${error.stack}`);
            continue;
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
        console.log(`ok   ${name} (${Math.round(performance.now() - start)} ms)`);
    }
    process.exit(failed ? 1 : 0);
}
