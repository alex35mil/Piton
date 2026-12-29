// End-to-end tests of the browser for web pages in a sandboxed session, in the real sandbox: what it may reach, and what
// it may not. A script stands in for Chrome; that Chrome itself runs there is checked by hand (docs/development.md). The
// rest is browser.mjs.
// Usage (in cli/): cargo build && node tests/e2e/browser-host.mjs, or `mise run cli:test:host`.
//
// Sandboxes don't nest: inside a sandbox (`piton sandbox inside`) nothing here can apply one, so this fails at once
// there, naming the group.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { browserConnection, putBrowser, sessionAt } from "./browser-fixture.mjs";
import { piton, requireHost } from "./config.mjs";
import { runTests } from "./worker-fixture.mjs";

requireHost(piton, "browser-host.mjs", "it runs a browser's stand-in in the real sandbox, and sandboxes don't nest");

await runTests({
    async "a sandboxed session's browser has a command's access and its own folder"(ctx) {
        const [login, state] = [join(ctx.dir, "agent/auth.json"), join(ctx.dir, "state/state.db")];
        writeFileSync(login, "{}");
        const can = (name, command) => `${command} 2>/dev/null && ${name}=true || ${name}=false`;
        putBrowser(
            ctx,
            [
                can("project", `cat "${ctx.source}/.git/HEAD" >/dev/null`),
                can("own", 'touch "$TMPDIR/x"'),
                can("logins", `cat "${login}" >/dev/null`),
                can("state", `cat "${state}" >/dev/null`),
                can("change", 'touch "$0.x"'),
                `printf '{"project":%s,"own":%s,"logins":%s,"state":%s,"change":%s}\\0' $project $own $logins $state $change >&4`,
                "exec cat <&3 >&4",
            ].join("\n"),
        );
        const session = await sessionAt(ctx, "sandbox");
        const browser = await browserConnection(session);
        assert.equal((await browser.next()).type, "browser_ready");
        assert.deepEqual(await browser.next(), { project: true, own: true, logins: false, state: false, change: false });
        browser.close();
    },
});
