// End-to-end tests of the browser for web pages (`browser_open`, cli/src/agent/browser.rs) through the daemon: who may ask
// for one, its messages, and its end with the connection. A script stands in for Chrome: no test downloads anything.
// Usage (in cli/): cargo build && node tests/e2e/browser.mjs, or `mise run cli:test:sockets`.
//
// The session runs on the host here. The browser's sandbox needs the host: browser-host.mjs.
import { existsSync, readdirSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { browserConnection, putBrowser, sessionAt } from "./browser-fixture.mjs";
import { agentRequest, runTests, sleep } from "./worker-fixture.mjs";

const until = async (done, what) => {
    for (let tries = 0; !done(); tries++) {
        assert.ok(tries < 100, what);
        await sleep(50);
    }
};

await runTests({
    async "pi's messages reach the browser and back, and it ends with their connection"(ctx) {
        // Says who it is and what it was started with, then gives every message back.
        putBrowser(ctx, `printf '{"pid":%s,"home":"%s","token":"%s"}\\0' $$ "$HOME" "$PITON_AGENT_TOKEN" >&4; exec cat <&3 >&4`);
        const session = await sessionAt(ctx, "host");
        const browser = await browserConnection(session);
        assert.deepEqual(await browser.next(), { type: "browser_ready", version: "159.0.0.1" });
        const { pid, home, token } = await browser.next();
        assert.ok(home, "it has a home folder");
        assert.equal(token, "", "and none of the session's variables");
        browser.send({ id: 1, method: "a", text: "é\n" });
        browser.send({ id: 2, method: "b".repeat(300_000) });
        assert.deepEqual(await browser.next(), { id: 1, method: "a", text: "é\n" });
        assert.equal((await browser.next()).method.length, 300_000);
        const runs = join(ctx.dir, "state/browser/runs");
        assert.equal(readdirSync(runs).length, 1);
        browser.close();
        const alive = () => {
            try {
                return process.kill(pid, 0);
            } catch {
                return false;
            }
        };
        await until(() => !alive() && readdirSync(runs).length === 0, "it ends, and its folder goes");
    },

    async "a browser that ends says why, and nobody but pi may open one"(ctx) {
        putBrowser(ctx, "echo 'FATAL: no display' >&2; exit 1");
        const session = await sessionAt(ctx, "host");
        const browser = await browserConnection(session);
        assert.equal((await browser.next()).type, "browser_ready");
        assert.deepEqual(await browser.next(), { type: "browser_ended", message: "FATAL: no display" });
        const refused = await agentRequest(join(ctx.dir, "state/agent.sock"), "not a token", { type: "browser_open" });
        assert.equal(refused.type, "refused");
        assert.ok(existsSync(join(ctx.dir, "state/browser/159.0.0.1")), "the version stays");
    },
});
