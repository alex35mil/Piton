// What the browser's test files share: a stand-in for Chrome, and the connection pi's process has to it.
import { mkdirSync, writeFileSync } from "node:fs";
import net from "node:net";
import { join } from "node:path";
import assert from "node:assert/strict";

import { cli, piSession, viewClient } from "./worker-fixture.mjs";

/// Puts a browser in the daemon's folder that runs `script`: DevTools' messages come on 3 and go on 4, a zero byte after each.
/// Chrome's releases were just looked at, so nothing is downloaded.
export function putBrowser(ctx, script) {
    const folder = join(ctx.dir, "state/browser/159.0.0.1");
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, "chrome-headless-shell"), `#!/bin/sh\n${script}\n`, { mode: 0o755 });
    writeFileSync(join(ctx.dir, "state/browser/checked"), "");
}

/// A session at the test's source, on the host or in the sandbox.
export async function sessionAt(ctx, runtime) {
    const trusted = await cli(ctx, ["trust", "allow"]);
    assert.equal(trusted.code, 0, trusted.err);
    return piSession(await viewClient(join(ctx.dir, "state/piton.sock")), ctx.source, "source", runtime);
}

/// Opens `session`'s browser as its pi does: `next` is the next line, `send` a message.
export async function browserConnection(session) {
    const sock = net.connect(session.relay);
    const [lines, waiting] = [[], []];
    let buf = "";
    sock.setEncoding("utf8");
    sock.on("data", (chunk) => {
        buf += chunk;
        for (let end; (end = buf.indexOf("\n")) >= 0; buf = buf.slice(end + 1)) {
            const line = JSON.parse(buf.slice(0, end));
            const next = waiting.shift();
            next ? next(line) : lines.push(line);
        }
    });
    sock.on("error", () => {});
    const send = (message) => sock.write(JSON.stringify(message) + "\n");
    send({ token: session.token, request: { type: "browser_open" } });
    const next = () =>
        new Promise((resolve, reject) => {
            if (lines.length > 0) return resolve(lines.shift());
            const late = setTimeout(() => reject(new assert.AssertionError({ message: "no answer in 15 s" })), 15_000);
            waiting.push((line) => (clearTimeout(late), resolve(line)));
        });
    return { send, next, close: () => sock.destroy() };
}
