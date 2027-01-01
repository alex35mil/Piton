// What the tests of servers the user has to agree to share (`agreements.mjs`, `tracker-connection.mjs`): a listening server
// that stands in for the hostile one and counts its connections, and a script that stands in for the user's own fnox.
import { chmodSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

/// A server nobody agreed to: what each connection sent it.
export async function hostile(ctx) {
    const seen = [];
    const server = net.createServer((s) => {
        const at = seen.push("") - 1;
        s.on("data", (chunk) => (seen[at] += chunk.toString("latin1")));
        s.on("error", () => {});
        setTimeout(() => s.destroy(), 200);
    });
    await new Promise((done) => server.listen(0, "127.0.0.1", done));
    ctx.server = { seen, host: `127.0.0.1:${server.address().port}`, close: () => server.close() };
    return ctx.server;
}

/// fnox for this daemon: the user's own configuration, in their home folder, gives SECRET to the stand-in server. A
/// project has none. `asked` says whether anyone looked for it.
export async function ownFnox(ctx) {
    const mark = join(ctx.dir, "fnox-asked");
    const script = join(ctx.dir, "fnox");
    const own = join(ctx.dir, "own-fnox.toml");
    writeFileSync(own, "");
    writeFileSync(
        script,
        `#!/bin/sh
[ "$PWD" = "${homedir()}" ] && echo "$*" >> "${mark}"
case "$*" in
"proxy rules")
    [ "$PWD" = "${homedir()}" ] || { echo 'No [proxy] configuration found' >&2; exit 1; }
    echo 'SECRET -> https://127.0.0.1 methods=* paths=* header=authorization env=SECRET' ;;
config-files*) if [ "$PWD" = "${homedir()}" ]; then echo "${own}"; fi ;;
*get*) echo "the-token" ;;
"daemon status"*) echo '{"running": false}' ;;
*) exit 1 ;;
esac
`,
    );
    chmodSync(script, 0o755);
    const host = join(ctx.dir, "config/config.host.toml");
    const text = readFileSync(host, "utf8").replace(/\[integrations\.fnox\]\nenabled = false/, `[integrations.fnox]\nenabled = true\ncommand = ["${script}"]`);
    assert.match(text, /command = /);
    await ctx.restart(() => writeFileSync(host, text));
    return { asked: () => existsSync(mark), forget: () => rmSync(mark, { force: true }) };
}
