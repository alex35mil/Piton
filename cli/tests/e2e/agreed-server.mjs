// What the tests of servers the user has to agree to share (`agreements.mjs`, `tracker-connection.mjs`, and for the daemon's
// own tokens `fnox.mjs` and `fnox-sandbox.mjs`): a listening server that stands in for the hostile one and counts its
// connections, and a script that stands in for the user's own fnox.
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import net from "node:net";
import assert from "node:assert/strict";

import { piton, pitonArgs, projectID } from "./config.mjs";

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

/// The project's forge is a server of its own, which the user agreed to, and their fnox has `token` for it. A list, asked
/// with the view client `c`, reads that token, and then fails on the server's certificate: nothing is sent. The fake fnox
/// has to be a copy in `ctx.dir`, where it finds what steers it: for the user's own token, fnox runs with their shell's
/// environment, not the daemon's.
export async function tokenProject(ctx, c, token) {
    const file = (name) => join(ctx.dir, name);
    const server = await hostile(ctx);
    writeFileSync(file("fake-fnox-secret"), `${token}\n`);
    writeFileSync(file("fake-fnox-rules"), "S -> https://127.0.0.1 methods=* paths=* header=authorization env=SECRET\n");
    mkdirSync(file("fake-fnox-config"), { recursive: true });
    writeFileSync(file("fake-fnox-config/config.toml"), "");
    mkdirSync(join(ctx.ws, ".piton"), { recursive: true });
    writeFileSync(
        join(ctx.ws, ".piton/config.toml"),
        `[forge]\nprovider = "github"\nhost = "${server.host}"\nmcp_server = "gh"\nrepository = { owner = "acme", repo = "app" }\n`,
    );
    const registration = { url: "https://x.example/mcp", headers: { Authorization: "Bearer ${SECRET}" } };
    writeFileSync(join(ctx.ws, ".piton/mcp.json"), JSON.stringify({ mcpServers: { gh: registration } }));
    execFileSync("git", ["-C", ctx.ws, "remote", "add", "origin", `https://${server.host}/acme/app.git`]);
    const run = (...args) => execFileSync(piton, pitonArgs(ctx.dir, args), { cwd: ctx.ws, env: ctx.env, encoding: "utf8" });
    run("trust", "allow");
    const allow = () => run("agreements", "allow", JSON.parse(run("agreements", "status", "--json")).subjects[0].id);
    allow();
    const project = await projectID(c, ctx.ws);
    const list = async (why = /request to https:\/\/127\.0\.0\.1:\d+\/api\/graphql failed/) => {
        const reply = await c.reqRaw("tracker.issues", { project, list: "recent" });
        assert.equal(reply.ok, false, JSON.stringify(reply));
        assert.match(reply.error, why);
    };
    const gets = () => {
        const path = file("fake-fnox-gets");
        return existsSync(path) ? readFileSync(path, "utf8").trim().split("\n").length : 0;
    };
    return { c, file, run, allow, list, gets, server };
}

/// Every file below `folder` that has `token` in it.
export function holding(folder, token) {
    return readdirSync(folder, { recursive: true, withFileTypes: true })
        .filter((entry) => entry.isFile())
        .map((entry) => join(entry.parentPath, entry.name))
        .filter((path) => readFileSync(path).includes(token));
}
