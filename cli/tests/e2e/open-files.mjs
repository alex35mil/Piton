// End-to-end tests of how many files the daemon may have open (cli/src/processes/open_files.rs): it makes room for itself,
// what it starts gets back the limit it was given, and when files run out it says so and recovers.
// Usage (in cli/): cargo build && node tests/e2e/open-files.mjs, or `mise run cli:test:sockets`.
//
// The sessions run on the host here. What a sandboxed session and its commands get: open-files-host.mjs.
import { createConnection } from "node:net";
import { join } from "node:path";
import assert from "node:assert/strict";

import { liveSession } from "./config.mjs";
import { limited, openFiles, settledFiles, written } from "./open-files-fixture.mjs";
import { agentRequest, piSession, runTests, sleep, viewClient } from "./worker-fixture.mjs";

const socket = (ctx) => join(ctx.dir, "state/piton.sock");
const PLAIN = /too many files open right now\. Try again in a moment/;

await runTests({
    async "more sessions than the limit it was given has room for, and each gets that limit"(ctx) {
        const given = 40;
        await limited(ctx, { soft: given });
        const c = await viewClient(socket(ctx));
        const before = await settledFiles(ctx);
        const sessions = [];
        for (let i = 0; i < 8; i++) sessions.push(await piSession(c, ctx.source));
        assert.ok(openFiles(ctx) > given, `${openFiles(ctx)} files`);
        assert.deepEqual(written(ctx, "pi-limit"), sessions.map(() => String(given)));

        const run = await agentRequest(sessions[0].relay, sessions[0].token, { type: "app_run", op: { kind: "start", name: "limit" } });
        assert.equal(run.run?.state.kind, "ready", JSON.stringify(run));
        assert.deepEqual(written(ctx, "app-run-limit"), [String(given)]);

        for (const { key } of sessions) await c.req("session.stop", { session: key });
        assert.equal(await settledFiles(ctx), before, "ended sessions leave no file open");
        c.close();
    },

    async "with no more room to make it still starts; full, it refuses in plain words, and recovers"(ctx) {
        const most = 64;
        await limited(ctx, { soft: most, hard: most });
        assert.match(ctx.daemon.err(), /open files: room for only 64, this process's hard limit/);
        const c = await viewClient(socket(ctx));
        assert.equal((await liveSession(c, ctx.source)).state, "live");

        const clients = [];
        while (openFiles(ctx) < most) {
            const client = createConnection(socket(ctx));
            client.on("error", () => {});
            client.write(JSON.stringify({ protocol: "view", version: 1, client: "test", device: "mac" }) + "\n");
            clients.push(client);
            assert.ok(clients.length < most * 2, `${openFiles(ctx)} files`);
            await sleep(20);
        }
        // One file more is free each time: a start fails wherever it needs the next one.
        const refused = [];
        for (;;) {
            const tried = await liveSession(c, ctx.source);
            if (tried.state === "live") break;
            refused.push(tried.error ?? JSON.stringify(tried));
            assert.ok(clients.length > 0, `it never recovered: ${refused.at(-1)}`);
            clients.pop().destroy();
            await sleep(100);
        }
        for (const message of refused) assert.match(message, PLAIN, refused.join("\n"));
        // Without Git nobody can say whose the checkout is, which is asked first, nor whose its local file is (a unit test of
        // `ownership.rs`): refused, and nobody is asked to trust it.
        const untold = /can't tell (whose checkout .* is: |whether .*config\.local\.toml is your own, because Git couldn't run)/;
        assert.ok(refused.some((m) => untold.test(m)), refused.join("\n"));
        assert.ok(!refused.some((m) => /needs your trust/.test(m)), refused.join("\n"));
        for (const client of clients) client.destroy();
        c.close();
    },
});
