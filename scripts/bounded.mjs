#!/usr/bin/env node
// Runs a test command that can't hang forever.
//
//   node scripts/bounded.mjs <minutes> [--idle <minutes>] -- <command> [args...]
//
// When the command runs longer than <minutes>, or prints nothing for the idle minutes (default: 5), it says which tests
// had started and not finished and what still runs, then ends every process the command started and exits 124. Ctrl-C
// and SIGTERM end them all too. Otherwise it exits as the command does, except that a Swift test process that ended
// before its run did (a test ended it) fails the command: `swift test` passes when that process exits 0.
//
// Progress lines (a test started or passed, a file compiled) are read, not shown: the output is failures and summaries.
import { spawn, spawnSync } from "node:child_process";
import { constants, tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const MINUTE = 60_000;
/// The exit code of a command that ran out of time, as timeout(1)'s.
const TIMED_OUT = 124;
/// How many tests and output lines the report shows.
const SHOWN = 20;

/// What a line of output says about a test, or a test process's whole run, by the runner that prints it. `show`: whether
/// the line is passed on.
const LINES = [
    // Swift Testing's run, one per test process. Its end may follow what a test printed without a line break.
    { pattern: /^\S+\s+Test run started\.$/, event: "runStarted", show: false },
    { pattern: /Test run with \d+ tests? .*(?:passed|failed) after /, event: "runFinished", show: true },
    // Swift Testing, after its symbol: `◇ Test "name" started.`, `✔ Test name() passed after 0.1 seconds.`;
    // one with arguments finishes as `Test name(x:) with 3 test cases passed after …`.
    { pattern: /^\S+\s+Test (?!run |case )(.+?) started\.$/, event: "started", show: false },
    { pattern: /^\S+\s+Test (?!run |case )(.+?)(?: with \d+ test cases?)? passed after /, event: "finished", show: false },
    { pattern: /^\S+\s+Test (?!run |case )(.+?)(?: with \d+ test cases?)? (?:failed after |skipped)/, event: "finished", show: true },
    { pattern: /^\S+\s+(?:Suite .+ (?:started\.|passed after .*)|Test case passing .* (?:started\.|passed after .*))$/, event: "progress", show: false },
    { pattern: /^\S+\s+(?:Testing Library Version|Target Platform): /, event: "progress", show: false },
    // XCTest's suites, one inside another: the outermost is its process's run, and each start has its end.
    { pattern: /^Test Suite '.+' started at /, event: "runStarted", show: false },
    { pattern: /Test Suite '.+' passed at /, event: "runFinished", show: false },
    { pattern: /Test Suite '.+' failed at /, event: "runFinished", show: true },
    // Its tests, and the measurements of its performance tests.
    { pattern: /^Test Case '(.+)' started\.$/, event: "started", show: false },
    { pattern: /^Test Case '(.+)' passed /, event: "finished", show: false },
    { pattern: /^Test Case '(.+)' (?:failed|skipped) /, event: "finished", show: true },
    { pattern: /^\s+Executed \d+ tests?, with 0 failures | measured \[.+performanceMetricID:/, event: "progress", show: false },
    // SwiftPM's build.
    { pattern: /^(?:\[(?:\d+ ?\/ ?\d+|Planning deferred tasks)\]|Building for |Build complete!)/, event: "progress", show: false },
    // Rust's libtest: it names a test when it finishes, or once it has run for 60 seconds.
    { pattern: /^test (.+?) has been running for over 60 seconds$/, event: "started", show: true },
    { pattern: /^test (.+?) \.\.\. (?:ok|ignored.*)$/, event: "finished", show: false },
    { pattern: /^test (.+?) \.\.\. FAILED$/, event: "finished", show: true },
    // This repository's Node e2e suites and Neovim tests.
    { pattern: /^run {2}(.+)$/, event: "started", show: false },
    { pattern: /^(?:ok|FAIL) {2,}(.+?)(?: \(\d+ ms\))?$/, event: "finished", show: true },
    { pattern: /^FAIL (.+)$/, event: "finished", show: true },
];

const { limit, idle, command } = parse(process.argv.slice(2));
const start = performance.now();
/// The tests that started and didn't finish, in the order they started.
const unfinished = new Set();
/// How many test processes' runs started and didn't finish (XCTest's suites each count).
let openRuns = 0;
const last = [];

// A session of its own: Ctrl-C reaches this script alone, which then ends everything.
// Swift's test runner keeps its output to itself until its buffer is full unless told not to: a hung run would show
// nothing.
const child = spawn(command[0], command.slice(1), {
    detached: true,
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, NSUnbufferedIO: "YES" },
});
child.on("error", (e) => {
    console.error(`bounded: can't start ${command[0]}: ${e.message}`);
    process.exit(127);
});

let ending = false;
let idleTimer;
const quiet = () => {
    clearTimeout(idleTimer);
    idleTimer = setTimeout(() => timedOut(`it printed nothing for ${idle / MINUTE} min`), idle);
};
quiet();
setTimeout(() => timedOut(`it ran for ${limit / MINUTE} min`), limit);
for (const [from, to] of [
    [child.stdout, process.stdout],
    [child.stderr, process.stderr],
]) {
    createInterface({ input: from, crlfDelay: Infinity }).on("line", (line) => {
        quiet();
        if (read(line)) to.write(`${line}\n`);
        last.push(line);
        if (last.length > SHOWN) last.shift();
    });
}

for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(signal, async () => {
        if (ending) return;
        ending = true;
        await endAll();
        process.exit(128 + constants.signals[signal]);
    });
}

child.on("exit", (code, signal) => {
    const exit = () => {
        if (ending) return;
        const status = code ?? 128 + constants.signals[signal];
        if (command[1]?.startsWith("tests/e2e/")) {
            console.log(`timed ${command[1]} (${Math.round(performance.now() - start)} ms)`);
        }
        if (openRuns === 0) process.exit(status);
        console.error("\nbounded: a test process ended before its tests finished: a test may have ended it.");
        sayUnfinished();
        process.exit(status || 1);
    };
    // Its last lines; a background process that kept the pipes open doesn't hold the result.
    child.on("close", exit);
    setTimeout(exit, 1000);
});

/// Follows the tests through `line`. Returns whether to show it.
function read(line) {
    // Without colors.
    const text = line.replace(/\x1b\[[0-9;]*m/g, "");
    for (const { pattern, event, show } of LINES) {
        const match = pattern.exec(text);
        if (!match) continue;
        switch (event) {
            case "started":
                unfinished.add(match[1]);
                break;
            case "finished":
                unfinished.delete(match[1]);
                break;
            case "runStarted":
                openRuns++;
                break;
            case "runFinished":
                openRuns--;
                break;
            case "progress":
                break;
        }
        return show;
    }
    return true;
}

/// Names the tests that started and didn't finish.
function sayUnfinished() {
    if (unfinished.size === 0) {
        console.error("\nNo test it names was running.");
        return;
    }
    console.error(`\nTests that started and didn't finish (${unfinished.size}), the first started first:`);
    for (const name of [...unfinished].slice(0, SHOWN)) console.error(`  ${name}`);
    if (unfinished.size > SHOWN) console.error(`  and ${unfinished.size - SHOWN} more`);
}

async function timedOut(why) {
    if (ending) return;
    ending = true;
    const running = tree(child.pid);
    const say = (text = "") => console.error(text);
    say(`\nbounded: stopped \`${command.join(" ")}\`: ${why}.`);
    sayUnfinished();
    say("\nStill running:");
    for (const pid of running) say(`  ${describe(pid)}`);
    say(`\nIts last output:`);
    for (const line of last) say(`  ${line}`);
    // Where the deepest process is stuck. macOS refuses it in a sandbox.
    const deepest = running.at(-1);
    if (deepest !== undefined) {
        const file = join(tmpdir(), `piton-hung-${deepest}.txt`);
        const sampled = spawnSync("/usr/bin/sample", [String(deepest), "1", "-file", file], { stdio: "ignore", timeout: 30_000 });
        if (sampled.status === 0) say(`\nWhere process ${deepest} is stuck: ${file}`);
    }
    await endAll();
    process.exit(TIMED_OUT);
}

/// `root` and every process that descends from it, parents first.
function tree(root) {
    const found = [root];
    for (let i = 0; i < found.length; i++) {
        for (const pid of pgrep(["-P", String(found[i])])) if (!found.includes(pid)) found.push(pid);
    }
    return found.filter(alive);
}

function pgrep(args) {
    // It exits 1 when nothing matches.
    return (spawnSync("/usr/bin/pgrep", args, { encoding: "utf8" }).stdout ?? "").split("\n").filter(Boolean).map(Number);
}

function describe(pid) {
    const line = (spawnSync("/usr/bin/pgrep", ["-fl", "."], { encoding: "utf8" }).stdout ?? "")
        .split("\n")
        .find((l) => l.startsWith(`${pid} `));
    return (line ?? String(pid)).slice(0, 200);
}

function alive(pid) {
    try {
        process.kill(pid, 0);
        return true;
    } catch (e) {
        return e.code === "EPERM";
    }
}

/// Ends every process the command started: they're found before any ends, since a child whose parent ended no longer
/// says whose it was.
async function endAll() {
    const known = new Set();
    for (let tries = 0; tries < 40; tries++) {
        for (const pid of tree(child.pid)) known.add(pid);
        for (const pid of [...known]) for (const below of tree(pid)) known.add(below);
        const left = [...known].filter(alive);
        if (left.length === 0) return;
        for (const pid of left) {
            try {
                process.kill(pid, "SIGKILL");
            } catch {
                // It ended meanwhile, or can't be ended: reported below.
            }
        }
        await new Promise((r) => setTimeout(r, 50));
    }
    console.error(`bounded: couldn't end ${[...known].filter(alive).map(describe).join("; ")}`);
}

function parse(args) {
    const split = args.indexOf("--");
    const options = args.slice(0, split);
    const minutes = (text) => {
        const value = Number(text);
        return Number.isFinite(value) && value > 0 ? value * MINUTE : undefined;
    };
    const limit = minutes(options[0]);
    const idle = options.length === 1 ? 5 * MINUTE : options[1] === "--idle" ? minutes(options[2]) : undefined;
    const command = args.slice(split + 1);
    if (split < 0 || limit === undefined || idle === undefined || command.length === 0) {
        console.error("usage: node scripts/bounded.mjs <minutes> [--idle <minutes>] -- <command> [args...]");
        process.exit(2);
    }
    return { limit, idle, command };
}
