#!/usr/bin/env node
// The test groups, by what each needs, and the runner the mise test tasks use.
//
//   node scripts/tests.mjs need <task>      exit 0 when <task> can run here; otherwise print why and exit 1
//   node scripts/tests.mjs run <task>...    run each group that can run here, skip the rest, then list both
//
// Needs: `none`; `sockets`, connecting to a Unix socket the test creates in the temp folder, which a sandbox refuses
// unless a grant opens it; `host`, not inside a sandbox (real sandboxes don't nest, and `log` refuses inside one).
// See docs/development.md.
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import net from "node:net";
import { availableParallelism, constants, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { runPool } from "./test-pool.mjs";

const root = resolve(import.meta.dirname, "..");
const piton = join(root, "cli/target/debug/piton");

/// Every test group: its mise task and what it needs.
export const GROUPS = {
    "pi:test:unit": "none",
    "pi:test:sockets": "sockets",
    "cli:test:unit": "none",
    "cli:test:sockets": "sockets",
    "cli:test:host": "host",
    "apps:test:unit": "none",
    "apps:test:e2e": "sockets",
    "nvim:test": "none",
    "relay:test": "none",
};

/// What each need is, how to check it here, and where a group with that need runs when this place doesn't meet it.
const NEEDS = {
    none: { what: "nothing", probe: async () => ({ kind: "met" }), whereToRun: (task) => `run ${howToRun(task)}` },
    sockets: {
        what: "local Unix sockets",
        probe: probeSockets,
        // A sandbox entry matches only the exact command (a pipe into a safe filter keeps it), so chaining (`&&`, `;`),
        // a redirect, a wrapper, or a pipe into anything else loses its grant.
        whereToRun: (task) =>
            `run exactly \`${howToRun(task)}\`, alone in its own call with no \`&&\`, \`;\`, redirect, or wrapper, in a sandbox whose per-command entry grants $TMPDIR sockets (docs/development.md#test-groups), or on the host`,
    },
    host: {
        what: "the host, outside any sandbox",
        probe: probeHost,
        whereToRun: (task) => `run \`${howToRun(task)}\` on the host`,
    },
};

/// Listens on a socket in a fresh temp folder and connects to it, within 2 s.
async function probeSockets() {
    const dir = mkdtempSync(join(tmpdir(), "piton-probe-"));
    const socket = join(dir, "probe.sock");
    const server = net.createServer((c) => c.end("ok"));
    try {
        return await new Promise((done) => {
            const timer = setTimeout(() => done({ kind: "unmet", reason: "a connection to a test socket timed out" }), 2000);
            const finish = (outcome) => {
                clearTimeout(timer);
                done(outcome);
            };
            server.on("error", (e) => finish({ kind: "unmet", reason: `can't create a test socket (${e.code ?? e.message})` }));
            server.listen(socket, () => {
                const client = net.connect(socket);
                client.on("data", () => {
                    client.destroy();
                    finish({ kind: "met" });
                });
                client.on("error", (e) => finish({ kind: "unmet", reason: `this environment refuses connections to test sockets (${e.code ?? e.message})` }));
            });
        });
    } finally {
        server.close();
        rmSync(dir, { recursive: true, force: true });
    }
}

/// Asks this checkout's build whether this process runs inside a sandbox, as the kernel says.
async function probeHost() {
    let out;
    try {
        out = execFileSync(piton, ["sandbox", "inside"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
    } catch (e) {
        return { kind: "error", reason: `can't ask ${piton} whether this is a sandbox (build it: mise run cli:build): ${e.message.split("\n")[0]}` };
    }
    switch (out) {
        case "false":
            return { kind: "met" };
        case "true":
            return { kind: "unmet", reason: "this runs inside a sandbox, and sandboxes don't nest" };
        default:
            return { kind: "error", reason: `\`piton sandbox inside\` answered ${JSON.stringify(out)}` };
    }
}

function groupOf(task) {
    const need = GROUPS[task];
    if (need === undefined) {
        console.error(`tests: no test group ${task}; groups: ${Object.keys(GROUPS).join(", ")}`);
        process.exit(2);
    }
    return need;
}

async function check(task) {
    const need = groupOf(task);
    return { need, outcome: await NEEDS[need].probe() };
}

function howToRun(task) {
    return `mise run ${task}`;
}

async function need(task) {
    const { need, outcome } = await check(task);
    switch (outcome.kind) {
        case "met":
            return 0;
        case "unmet":
            console.error(`${task} needs ${NEEDS[need].what}: ${outcome.reason}; ${NEEDS[need].whereToRun(task)}`);
            return 1;
        case "error":
            console.error(`${task}: ${outcome.reason}`);
            return 1;
    }
}

// One SwiftPM invocation at a time. The real-pi streams, host tests and Cargo's build tree get the
// machine to themselves. Only the full aggregate puts the Swift units beside the smaller Node groups.
export function schedule(tasks, cores) {
    const alongside = new Set(["pi:test:unit", "pi:test:sockets", "nvim:test", "relay:test"]);
    const batches = [];
    for (const task of tasks) {
        const previous = batches.at(-1);
        if (cores >= 12 && previous?.[0] === "apps:test:unit" && alongside.has(task)) previous.push(task);
        else batches.push([task]);
    }
    return batches;
}

/// Wait for the child even on cancellation: mise forwards the signal to bounded.mjs, which reaps the tree.
export function launch(command, args, env, signal) {
    return new Promise((resolve, reject) => {
        signal.throwIfAborted();
        const child = spawn(command, args, { cwd: root, stdio: "inherit", env });
        const cancel = () => child.kill(signal.reason);
        signal.addEventListener("abort", cancel, { once: true });
        child.once("error", reject);
        child.once("close", (code, killed) => {
            signal.removeEventListener("abort", cancel);
            if (code === 0) resolve();
            else reject(new Error(`${command} exited with ${killed ?? code}`));
        });
    });
}

export async function runGroups(batches, probe, execute, signal) {
    const results = [];
    for (const batch of batches) {
        signal.throwIfAborted();
        const settled = await runPool(batch, 2, async (task) => {
            signal.throwIfAborted();
            const { need, outcome } = await probe(task);
            switch (outcome.kind) {
                case "met": {
                    const start = performance.now();
                    try {
                        await execute(task, batch.length > 1);
                        return { task, kind: "passed" };
                    } finally {
                        console.log(`timed ${task} (${((performance.now() - start) / 1000).toFixed(2)} s)`);
                    }
                }
                case "unmet":
                    console.log(`skip  ${task}: needs ${NEEDS[need].what} (${outcome.reason})`);
                    return { task, kind: "skipped", need };
                case "error":
                    throw new Error(outcome.reason);
            }
        });
        signal.throwIfAborted();
        for (const [index, result] of settled.entries()) {
            if (result.status === "fulfilled") results.push(result.value);
            else {
                console.error(`${batch[index]}: ${result.reason}`);
                results.push({ task: batch[index], kind: "failed" });
            }
        }
    }
    return results;
}

async function run(tasks) {
    const controller = new AbortController();
    for (const name of ["SIGINT", "SIGTERM", "SIGHUP"]) process.once(name, () => controller.abort(name));
    const { signal } = controller;
    const cores = availableParallelism();
    const execute = (task, shared) => {
        const env = { ...process.env };
        if (shared) env.PITON_NODE_JOBS = String(Math.min(8, Math.floor(cores / 2)));
        // Every aggregate has already built cli:build. Don't overwrite its signed binary mid-run.
        return launch("mise", ["run", "--skip-deps", task], env, signal);
    };
    let results;
    try {
        results = await runGroups(schedule(tasks, cores), check, execute, signal);
    } catch (error) {
        if (signal.aborted) return 128 + constants.signals[signal.reason];
        throw error;
    }
    const of = (kind) => results.filter((r) => r.kind === kind);
    console.log(`\ntest groups: ${of("passed").length} passed, ${of("failed").length} failed, ${of("skipped").length} skipped`);
    for (const r of of("failed")) console.log(`  failed:  ${r.task}`);
    for (const r of of("skipped")) console.log(`  skipped: ${r.task} (needs ${NEEDS[r.need].what}); ${NEEDS[r.need].whereToRun(r.task)}`);
    return of("failed").length ? 1 : 0;
}

if (realpathSync(process.argv[1]) === import.meta.filename) {
    const [command, ...args] = process.argv.slice(2);
    switch (command) {
        case "need":
            if (args.length !== 1) break;
            process.exit(await need(args[0]));
        case "run":
            if (args.length === 0) break;
            for (const task of args) groupOf(task);
            process.exit(await run(args));
    }
    console.error("usage: node scripts/tests.mjs need <task> | run <task>...");
    process.exit(2);
}
