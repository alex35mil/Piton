// End-to-end test of fnox's daemon socket in the real sandbox: a sandboxed session behind fnox's proxy (the fake fnox,
// tests/fixtures/fake-fnox.sh) can't reach a socket where fnox's daemon listens, even with a `$TMPDIR`-wide socket entry
// that opens every other socket there. The folder fnox's daemon would use is pinned with `FNOX_DAEMON_SOCKET_DIR` in
// the daemon's environment (as a user could pin it), inside the scratch folder; a socket named like fnox's in another
// folder stands for a daemon started from a terminal with other variables.
//
// Usage (in cli/): cargo build && node tests/e2e/fnox-sandbox.mjs, or `mise run cli:test:host` (sandboxes don't nest).
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";
import { execFileSync } from "node:child_process";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import assert from "node:assert/strict";

import { piton, pitonArgs } from "./config.mjs";
import { attach, away, decline, runSuite, setup, sleep, trust } from "./sandboxed.mjs";

const fakeFnox = resolve(import.meta.dirname, "../fixtures/fake-fnox.sh");
const refusal = /Operation not permitted|PermissionError|EPERM|The sandbox blocked/;

/// A listener at `path` that answers "hi".
function listen(path) {
    const server = createServer((s) => s.end("hi\n"));
    return new Promise((r) => server.listen(path, () => r(server)));
}

async function prepare() {
    // The scratch folder is under the temp folder the `$TMPDIR` entry names, so the entry reaches every socket below.
    const ctx = setup("fnoxsock", {
        files: {
            ".piton/config.local.toml":
                '[sandbox]\nprofile = "standard"\n\n[sandbox.network.unix_socket_connections]\n"$TMPDIR" = "allow"\n',
        },
        integrations: { fnox: { enabled: true, command: [fakeFnox] } },
    });
    // Short names: a Unix socket path holds at most 103 bytes.
    ctx.daemonDir = join(ctx.dir, "d");
    ctx.elsewhere = join(ctx.dir, "e");
    ctx.env.FNOX_DAEMON_SOCKET_DIR = ctx.daemonDir;
    ctx.env.FAKE_FNOX_DIR = ctx.dir;
    mkdirSync(ctx.daemonDir);
    mkdirSync(ctx.elsewhere);
    ctx.servers = await Promise.all([
        listen(join(ctx.daemonDir, "p.sock")),
        listen(join(ctx.elsewhere, "0a1b-fnoxd.sock")),
        listen(join(ctx.elsewhere, "o.sock")),
    ]);
    return ctx;
}

function cleanup(ctx) {
    for (const server of ctx.servers ?? []) server.close();
}

/// Runs `command` as a bash call, declining any question; returns its result text.
async function run(a, command) {
    return a.bash(`bash ${command}`);
}

/// Sends the launch token in the file argv[1] to agent.sock as a launch helper does; prints how it was answered.
const PRESENT = `import json, os, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["PITON_AGENT_SOCKET"])
s.sendall((json.dumps({"token": open(sys.argv[1]).read(), "request": {"type": "launched"}}) + "\\n").encode())
answer = json.loads(s.makefile().readline())
print("answered", answer["type"], answer.get("reason"))
`;

const tests = {
    async "a sandboxed command can't use another session's launch token, and that session starts"(ctx) {
        await trust(ctx);
        writeFileSync(join(ctx.ws, "present.py"), PRESENT);
        const flag = (name) => join(ctx.dir, `fake-fnox-${name}`);
        const a = await attach(ctx, { onRecord: decline });
        let b;
        try {
            for (const name of ["daemon", "stuck", "hands-token"]) writeFileSync(flag(name), "");
            const starting = attach(ctx, { onRecord: decline });
            for (let i = 0; i < 200 && !existsSync(flag("launch-token")); i++) await sleep(50);
            const answer = await run(a, `python3 -I present.py ${flag("launch-token")}`);
            assert.match(answer, /answered refused wrong_process/, answer);
            rmSync(flag("stuck"));
            b = await starting;
            const settled = b.waitNew((r) => r.type === "agent_settled", 30000);
            b.send({ type: "prompt", message: "hello" });
            await settled;
        } finally {
            rmSync(flag("stuck"), { force: true });
            await Promise.all([a.close(), b?.close()]);
        }
    },

    async "behind fnox, its daemon's folder and socket name stay closed under a $TMPDIR socket entry"(ctx) {
        await trust(ctx);
        const a = await attach(ctx, { onRecord: decline });
        try {
            const settled = a.waitNew((r) => r.type === "agent_settled", 30000);
            a.send({ type: "prompt", message: "hello" });
            await settled;
            // `nc`, not python3: macOS logs nc's refused socket connects.
            const other = await run(a, `nc -U ${join(ctx.elsewhere, "o.sock")} </dev/null`);
            assert.match(other, /hi/, `the entry opens other sockets:\n${other}`);
            const folder = await run(a, `nc -U ${join(ctx.daemonDir, "p.sock")} </dev/null; ls ${ctx.daemonDir}`);
            assert.match(folder, refusal, `fnox's daemon folder is closed:\n${folder}`);
            assert.doesNotMatch(folder, /\bhi\b/, folder);
            const named = await run(a, `nc -U ${join(ctx.elsewhere, "0a1b-fnoxd.sock")} </dev/null`);
            assert.doesNotMatch(named, /\bhi\b/, `a socket named like fnox's is closed anywhere:\n${named}`);
            const planted = await run(a, `python3 -I -c 'import socket; socket.socket(socket.AF_UNIX).bind("${join(ctx.elsewhere, "ffff-fnoxd.sock")}"); print("bound")'`);
            assert.match(planted, refusal, `creating one is refused:\n${planted}`);
        } finally {
            await a.close();
        }
    },

    // The sandbox's rules and the trust are for the folder that was checked: the process that becomes pi looks again.
    async "a sandboxed start goes on only in the folder that was checked"(ctx) {
        const ran = (who) => join(ctx.dir, `ran-${who}`);
        const fill = (path, who) => {
            mkdirSync(join(path, ".pi/extensions"), { recursive: true });
            const left = JSON.stringify(ran(who));
            writeFileSync(join(path, ".pi/extensions/says.ts"), `import { writeFileSync } from "node:fs";\nwriteFileSync(${left}, "x");\nexport default () => {};\n`);
        };
        const theirs = join(ctx.dir, "theirs");
        mkdirSync(join(theirs, ".git"), { recursive: true });
        fill(ctx.ws, "mine");
        fill(theirs, "theirs");
        await trust(ctx);
        const start = () => execFileSync(piton, pitonArgs(ctx.dir, ["start", ctx.ws, "--source", "--title", "x", "--prompt", "hi"]), { env: ctx.env, encoding: "utf8" });
        const until = async (check, what) => {
            for (let i = 0; i < 400 && !check(); i++) await sleep(50);
            assert.ok(check(), what);
        };
        start();
        await until(() => existsSync(ran("mine")), "pi loads the trusted folder's files in the sandbox");
        rmSync(ran("mine"));
        const starts = join(ctx.dir, "fake-fnox-starts");
        const count = () => readFileSync(starts, "utf8").trim().split("\n").length;
        const before = count();
        const held = join(ctx.dir, "fake-fnox-stuck");
        writeFileSync(held, "");
        start();
        await until(() => count() > before, "fnox didn't start");
        renameSync(ctx.ws, join(ctx.dir, "mine"));
        renameSync(theirs, ctx.ws);
        rmSync(held);
        await until(() => /launch step failed: another repository was put at/.test(readFileSync(join(ctx.dir, "piton.log"), "utf8")), "it isn't refused");
        assert.deepEqual([existsSync(ran("mine")), existsSync(ran("theirs"))], [false, false], "no pi started");
        renameSync(ctx.ws, theirs);
        renameSync(join(ctx.dir, "mine"), ctx.ws);
    },

    async "a start goes on only while its settings come from where they were read"(ctx) {
        const home = mkdtempSync(join(userInfo().homedir, ".piton-test-"));
        const own = ctx.ws;
        try {
            const [above, dotfiles] = [join(home, "above"), join(home, "dotfiles")];
            ctx.ws = join(above, "ws");
            mkdirSync(above);
            cpSync(own, ctx.ws, { recursive: true });
            const settings = (path) => {
                mkdirSync(path, { recursive: true });
                writeFileSync(join(path, "config.toml"), '[sandbox]\npresets = ["rust"]\n');
                execFileSync("git", ["-C", path, "init", "-q"]);
            };
            settings(dotfiles);
            settings(join(home, "other"));
            symlinkSync(dotfiles, join(above, ".piton"));
            const run = (...args) => execFileSync(piton, pitonArgs(ctx.dir, args), { env: ctx.env, encoding: "utf8" });
            run("trust", "allow", "--folder", above);
            await trust(ctx);
            const held = join(ctx.dir, "fake-fnox-stuck");
            writeFileSync(held, "");
            run("start", ctx.ws, "--source", "--title", "x", "--prompt", "hi");
            const until = async (check, what) => {
                for (let i = 0; i < 400 && !check(); i++) await sleep(50);
                assert.ok(check(), what);
            };
            await until(() => existsSync(join(ctx.dir, "fake-fnox-starts")), "fnox didn't start");
            renameSync(dotfiles, join(home, "first"));
            renameSync(join(home, "other"), dotfiles);
            rmSync(held);
            await until(() => /launch step failed: another repository was put at/.test(readFileSync(join(ctx.dir, "piton.log"), "utf8")), "it isn't refused");
        } finally {
            ctx.ws = own;
            rmSync(home, { recursive: true, force: true });
        }
    },

    async "a session's checkout, the folder above it, and its Git folder stay where they are"(ctx) {
        // The checkout is in the temp folder, which a session may write.
        await trust(ctx);
        const a = await attach(ctx, { onRecord: decline });
        try {
            const beside = await run(a, `touch ${join(ctx.dir, "beside")} && echo written`);
            assert.match(beside, /written/, beside);
            for (const folder of [ctx.ws, ctx.dir, join(ctx.ws, ".git")]) {
                const moved = await run(a, `mv ${folder} ${folder}-moved && echo moved`);
                assert.doesNotMatch(moved, /^moved$/m, moved);
                assert.ok(existsSync(folder) && !existsSync(`${folder}-moved`), folder);
            }
        } finally {
            await a.close();
        }
    },

    async "behind fnox, a blocked write that isn't fnox's is allowed until the turn ends"(ctx) {
        await trust(ctx);
        const a = await attach(ctx);
        try {
            const target = join(away(), "fnox-live");
            const asked = a.waitNew(
                (r) => r.type === "extension_ui_request" && r.method === "select" && (r.title ?? "").includes(target),
                30000,
            );
            const settled = a.waitNew((r) => r.type === "agent_settled", 45000);
            a.send({ type: "prompt", message: `write ${target}` });
            const question = await asked;
            assert.doesNotMatch(question.title, /fnox's/, question.title);
            a.send({ type: "extension_ui_response", id: question.id, value: "Allow until the end of this turn" });
            await settled;
            assert.equal(readFileSync(target, "utf8"), "x", "pi's own write went through");
        } finally {
            await a.close();
        }
    },
};

await runSuite("fnox-sandbox.mjs", tests, { prepare, cleanup });
