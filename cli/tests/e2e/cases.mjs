// Cases that each own their daemon, sockets and scratch space. A process per case: a synchronous Git call in
// one mustn't stop another's client from reading the stream or answering a question before its deadline.
import { fork, spawn } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { setTimeout as sleep } from "node:timers/promises";
import { join } from "node:path";

import { caseJobs, runPool } from "../../../scripts/test-pool.mjs";

import { piton, pitonArgs } from "./config.mjs";

/// The daemon's command: with `ctx.openFiles` (`{ soft, hard }`), through a shell that sets its limits of open files. Node
/// raises its own, and what it starts inherits that.
function daemonCommand(ctx) {
    const args = pitonArgs(ctx.dir, ["daemon"]);
    if (!ctx.openFiles) return [piton, args];
    const { soft, hard } = ctx.openFiles;
    const limits = `ulimit -Sn ${soft}${hard ? ` && ulimit -Hn ${hard}` : ""}`;
    return ["/bin/sh", ["-c", `${limits} && exec "$0" "$@"`, piton, ...args]];
}

/// Register the exit listener immediately: even a startup failure must be reaped.
export async function startDaemon(ctx) {
    const daemon = spawn(...daemonCommand(ctx), { env: ctx.env, stdio: ["ignore", "ignore", "pipe"] });
    let log = "";
    daemon.stderr.on("data", (chunk) => (log += chunk));
    daemon.err = () => log;
    daemon.exited = new Promise((resolve) => daemon.once("exit", resolve));
    for (let i = 0; i < 100; i++) {
        if (log.includes("listening")) return daemon;
        if (daemon.exitCode !== null || daemon.signalCode !== null) break;
        await sleep(50);
    }
    daemon.kill("SIGKILL");
    await daemon.exited;
    throw new Error("daemon didn't start: " + log);
}

/// Tests that restart the daemon replace ctx.daemon. Always stop the current one.
export async function withDaemon(ctx, run) {
    ctx.daemon = await startDaemon(ctx);
    try {
        await run(ctx);
    } catch (error) {
        console.error("daemon:", ctx.daemon.err().slice(-1500));
        throw error;
    } finally {
        ctx.daemon.kill("SIGTERM");
        const stuck = setTimeout(() => ctx.daemon.kill("SIGKILL"), 10_000);
        await ctx.daemon.exited;
        clearTimeout(stuck);
    }
    // A failed teardown fails a passing test, but must not replace an assertion and its stack.
    if (ctx.daemon.signalCode !== null) throw new Error(`daemon ended by ${ctx.daemon.signalCode}`);
}

function isolated(name, dir) {
    return new Promise((resolve, reject) => {
        const env = { ...process.env, PITON_LOGS_DIR: join(dir, "logs") };
        const child = fork(process.argv[1], [name, dir], { env });
        let finished = false;
        child.once("message", (message) => { finished = message === "finished"; });
        child.once("error", reject);
        child.once("exit", (code, signal) => {
            if (code === 0 && finished) resolve();
            else reject(new Error(`case exited with ${signal ?? code} before completing`));
        });
    });
}

/// A fork gets an exact name, never a substring match. Even an early exit with status zero is a failure.
export async function runCases(tests, run) {
    if (process.send) {
        const name = process.argv[2];
        if (!Object.hasOwn(tests, name)) throw new Error(`unknown case: ${name}`);
        await run(tests[name], process.argv[3]);
        process.send("finished", (error) => process.exit(error ? 1 : 0));
        return;
    }
    const only = process.argv.slice(2);
    const names = Object.keys(tests).filter((name) => !only.length || only.some((part) => name.includes(part)));
    if (names.length === 0) throw new Error("no matching test cases");
    const results = await runPool(names, caseJobs, async (name) => {
        const start = performance.now();
        console.log(`run  ${name}`);
        try {
            const dir = realpathSync(mkdtempSync(join(tmpdir(), "piton-case-")));
            try {
                await isolated(name, dir);
            } finally {
                rmSync(dir, { recursive: true, force: true });
            }
            console.log(`ok   ${name} (${Math.round(performance.now() - start)} ms)`);
        } catch (error) {
            console.error(`FAIL ${name}\n     ${error}`);
            throw error;
        }
    });
    if (results.some((r) => r.status === "rejected")) process.exitCode = 1;
}
