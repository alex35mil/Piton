// End-to-end tests of the limit of open files in the real sandbox (cli/src/processes/open_files.rs): a sandboxed session's pi,
// its commands, and its project apps get the limit the daemon was given, and an ended command leaves no file open in the daemon.
// Usage (in cli/): cargo build && node tests/e2e/open-files-host.mjs, or `mise run cli:test:host`. A sandboxed session's
// commands run through the daemon; a host session's don't (open-files.mjs has its pi and its project apps).
import { connect } from "node:net";
import { join } from "node:path";
import assert from "node:assert/strict";

import { piton, requireHost } from "./config.mjs";
import { limited, openFiles, settledFiles, written } from "./open-files-fixture.mjs";
import { agentRequest, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

requireHost(piton, "open-files-host.mjs", "sandboxes don't nest");

/// Runs `command` through the daemon, as Piton's pi package does for a sandboxed session: its exit code and what it printed.
function bash(ctx, session, command) {
    return new Promise((resolve, reject) => {
        const sock = connect(session.relay);
        let buf = "";
        sock.on("data", (chunk) => (buf += chunk));
        sock.on("error", reject);
        sock.on("close", () => {
            const lines = buf.trim().split("\n").map((line) => JSON.parse(line));
            const end = lines.find((line) => line.type === "exit");
            if (!end) return reject(new Error(`${command}: ${buf}`));
            const output = lines.filter((line) => line.type === "output").map((line) => Buffer.from(line.data, "base64"));
            resolve({ code: end.code, output: Buffer.concat(output).toString().trim() });
        });
        const request = { type: "run", origin: { kind: "typed", command }, cwd: ctx.source };
        sock.write(JSON.stringify({ token: session.token, request }) + "\n");
    });
}

await runTests({
    async "a sandboxed session, its commands, and its project apps get the limit the daemon was given"(ctx) {
        const given = 40;
        await limited(ctx, { soft: given });
        const c = await viewClient(join(ctx.dir, "state/piton.sock"));
        const before = await settledFiles(ctx);
        const session = await piSession(c, ctx.source, "source", "sandbox");
        assert.deepEqual(written(ctx, "pi-limit"), [String(given)]);
        const run = await agentRequest(session.relay, session.token, { type: "project_app", op: { kind: "start", name: "limit" } });
        assert.equal(run.run?.state.kind, "ready", JSON.stringify(run));
        assert.deepEqual(written(ctx, "app-limit"), [String(given)]);

        const idle = await settledFiles(ctx);
        for (let i = 0; i < 40; i++) assert.deepEqual(await bash(ctx, session, "ulimit -Sn"), { code: 0, output: String(given) });
        assert.equal(await settledFiles(ctx), idle, "ended commands leave no file open");

        const running = bash(ctx, session, "sleep 2");
        await sleep(1000);
        console.log(`     files: ${idle - before} for an idle sandboxed session, ${openFiles(ctx) - idle} more for a running command`);
        assert.equal((await running).code, 0);
        await c.req("session.stop", { session: session.key });
        assert.equal(await settledFiles(ctx), before, "an ended session leaves no file open");
        c.close();
    },
});
