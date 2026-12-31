// What the open-files suites share: a daemon given a low limit, what the programs it starts were given, and how many files it
// has open.
import { execFileSync } from "node:child_process";
import { chmodSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { configHome } from "./config.mjs";
import { cli, sleep } from "./worker-fixture.mjs";

const RUN = `[app_runs.limit]\nstart = 'ulimit -Sn > app-run-limit'\nstop = 'true'\nonce_per = "mac"\n`;

/// Starts the test's daemon again with `openFiles` as its limits (`startDaemon`), and with a pi that first writes down the
/// limit it was given: Node raises its own as it starts.
export async function limited(ctx, openFiles) {
    ctx.openFiles = openFiles;
    await ctx.restart(() => {
        const pi = join(ctx.dir, "pi-with-limit");
        writeFileSync(pi, `#!/bin/sh\nulimit -Sn >> pi-limit\nexec pi "$@"\n`);
        chmodSync(pi, 0o755);
        const host = join(configHome(ctx.dir), "config.host.toml");
        const text = readFileSync(host, "utf8");
        assert.ok(text.includes("[pi]\n"), text);
        writeFileSync(host, text.replace("[pi]\n", `[pi]\ncommand = [${JSON.stringify(pi)}]\n`));
        writeFileSync(join(ctx.source, ".piton/config.local.toml"), RUN);
    });
    const trusted = await cli(ctx, ["trust", "allow"]);
    assert.equal(trusted.code, 0, trusted.err);
}

/// The limits written to `name` in the source, one a line.
export const written = (ctx, name) => readFileSync(join(ctx.source, name), "utf8").trim().split("\n");

/// How many files the daemon has open.
export function openFiles(ctx) {
    const out = execFileSync("lsof", ["-nP", "-a", "-p", String(ctx.daemon.pid), "-d", "0-99999"], { encoding: "utf8" });
    return out.trim().split("\n").length - 1;
}

/// The number once it's the same for a second: what a start or an end opens for a moment is closed.
export async function settledFiles(ctx) {
    let last = openFiles(ctx);
    for (let same = 0; same < 4; ) {
        await sleep(250);
        const now = openFiles(ctx);
        same = now === last ? same + 1 : 0;
        last = now;
    }
    return last;
}
