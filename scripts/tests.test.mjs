// The test harness is part of the CLI unit group. No real sockets, signing or builds in these fixtures.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import { runPool } from "./test-pool.mjs";
import { launch, runGroups, schedule } from "./tests.mjs";

function scratch(t) {
    const dir = mkdtempSync(join(tmpdir(), "piton-runner-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    return dir;
}

test("the pool bounds work, runs each entry once and waits through cleanup and failure", async () => {
    for (const jobs of [1, 3]) {
        const done = [];
        let active = 0;
        let peak = 0;
        const input = [0, 1, 2, 3, 4];
        const results = await runPool(input, jobs, async (n) => {
            peak = Math.max(peak, ++active);
            try {
                if (n === 1) throw new Error("fixture");
                return n;
            } finally {
                await sleep(1);
                done.push(n);
                active--;
            }
        });
        assert.equal(peak, jobs);
        assert.equal(active, 0);
        assert.deepEqual(done.sort(), input);
        assert.deepEqual(results.map((r) => r.status === "fulfilled" ? r.value : r.reason.message), [0, "fixture", 2, 3, 4]);
    }
    await assert.rejects(runPool([1], 0, () => {}), RangeError);
});

test("constrained machines stay serial; builds, real pi and the host are barriers", () => {
    const tasks = ["cli:test:unit", "cli:test:sockets", "cli:test:host", "apps:test:unit", "pi:test:unit", "pi:test:sockets", "nvim:test", "relay:test", "apps:test:e2e"];
    assert.deepEqual(schedule(tasks, 4), tasks.map((task) => [task]));
    assert.deepEqual(schedule(tasks, 16), [
        ["cli:test:unit"], ["cli:test:sockets"], ["cli:test:host"],
        ["apps:test:unit", "pi:test:unit", "pi:test:sockets", "nvim:test", "relay:test"], ["apps:test:e2e"],
    ]);
});

test("unmet needs skip; broken probes, nonzero exits and launch errors fail without losing later groups", async (t) => {
    t.mock.method(console, "error", () => {});
    t.mock.method(console, "log", () => {});
    const signal = new AbortController().signal;
    const met = { outcome: { kind: "met" } };
    const results = await runGroups([["host", "broken", "nonzero", "missing"], ["last"]], (task) => {
        if (task === "host") return { need: "host", outcome: { kind: "unmet", reason: "fixture" } };
        if (task === "broken") return { outcome: { kind: "error", reason: "fixture" } };
        return met;
    }, (task) => {
        if (task === "missing") return launch(join(scratch(t), "missing"), [], process.env, signal);
        if (task === "nonzero") return launch(process.execPath, ["-e", "process.exit(7)"], process.env, signal);
        assert.equal(task, "last");
    }, signal);
    assert.deepEqual(results.map((r) => r.kind), ["skipped", "failed", "failed", "failed", "passed"]);
});

test("a canceled group stops its bounded process tree and starts no later group", async (t) => {
    const file = join(scratch(t), "pid");
    const controller = new AbortController();
    const started = [];
    const child = `require('node:fs').writeFileSync(${JSON.stringify(file)}, String(process.pid)); setTimeout(() => {}, 15000)`;
    const command = `require('node:child_process').spawn(process.execPath, ['-e', ${JSON.stringify(child)}]);`;
    const run = runGroups([["first"], ["next"]], () => ({ outcome: { kind: "met" } }), (task) => {
        started.push(task);
        return launch(process.execPath, ["scripts/bounded.mjs", "1", "--", process.execPath, "-e", command], process.env, controller.signal);
    }, controller.signal);
    try {
        for (let i = 0; i < 200 && !existsSync(file); i++) await sleep(25);
    } finally {
        controller.abort("SIGTERM");
        await assert.rejects(run, (reason) => reason === "SIGTERM");
    }
    const pid = Number(readFileSync(file, "utf8"));
    assert.throws(() => process.kill(pid, 0), { code: "ESRCH" });
    assert.deepEqual(started, ["first"]);
});

test("a fork reports the exact case, removes its fixture and fails even on a premature zero exit", (t) => {
    const dir = scratch(t);
    const script = join(dir, "fixture.mjs");
    const cases = new URL("../cli/tests/e2e/cases.mjs", import.meta.url).href;
    writeFileSync(script, `import { runCases } from ${JSON.stringify(cases)};
        await runCases({ short: 0, 'short name': 1, early: 2 }, async (index, dir) => {
            console.log('fixture', index, dir);
            if (index === 2) process.exit(0);
        });`);
    const result = spawnSync(process.execPath, [script], { encoding: "utf8", timeout: 10000 });
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, /FAIL early/);
    const fixtures = [...result.stdout.matchAll(/^fixture (\d+) (.+)$/gm)];
    assert.deepEqual(fixtures.map(([, index]) => index).sort(), ["0", "1", "2"]);
    assert.equal(new Set(fixtures.map(([, , path]) => path)).size, 3);
    for (const [, , path] of fixtures) assert.equal(existsSync(path), false);
});
