// End-to-end tests of `piton mcp` as an MCP client starts it: the real binary over stdio, against a scratch global tier
// and repository, outside any session (no daemon). The in-session write is covered by view.mjs (`config_set`).
// Usage (in cli/): cargo build && node tests/e2e/mcp.mjs, or `mise run cli:test`.
import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import assert from "node:assert/strict";

import { configHome, pitonArgs, testEnv } from "./config.mjs";

const root = resolve(import.meta.dirname, "../..");
const piton = join(root, "target/debug/piton");

function setup() {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "piton-mcp-")));
    const repo = join(dir, "repo");
    mkdirSync(join(repo, ".git"), { recursive: true });
    mkdirSync(join(repo, ".piton"), { recursive: true });
    mkdirSync(configHome(dir), { recursive: true });
    writeFileSync(join(repo, ".piton/config.toml"), "# mine\n[chats.project]\nidle_gap = \"1h\"\n");
    writeFileSync(join(configHome(dir), "config.toml"), "[chats.project]\nidle_gap = \"30m\"\n");
    return { dir, repo };
}

/// A `piton mcp` process and a client for it: `req(method, params)` resolves with the result or rejects with the error.
function server(ctx) {
    const child = spawn(piton, pitonArgs(ctx.dir, ["mcp", "--workspace", ctx.repo]), {
        env: testEnv({ HOME: ctx.dir }),
        stdio: ["pipe", "pipe", "inherit"],
    });
    let buf = "";
    let next = 1;
    const waiting = new Map();
    child.stdout.on("data", (chunk) => {
        buf += chunk;
        let at;
        while ((at = buf.indexOf("\n")) >= 0) {
            const line = JSON.parse(buf.slice(0, at));
            buf = buf.slice(at + 1);
            const w = waiting.get(line.id);
            if (!w) continue;
            waiting.delete(line.id);
            if (line.error) w.reject(Object.assign(new Error(line.error.message), { code: line.error.code }));
            else w.resolve(line.result);
        }
    });
    const req = (method, params = {}) =>
        new Promise((resolve, reject) => {
            const id = next++;
            waiting.set(id, { resolve, reject });
            child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
        });
    const call = async (name, args) => (await req("tools/call", { name, arguments: args })).structuredContent;
    const exited = new Promise((resolve) => child.on("exit", resolve));
    const close = async () => {
        child.stdin.end();
        return exited;
    };
    return { req, call, close };
}

const tests = {
    async "initializes, lists tools and the docs, and exits when stdin closes"(ctx) {
        const s = server(ctx);
        const init = await s.req("initialize", { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "t", version: "1" } });
        assert.equal(init.serverInfo.name, "piton");
        assert.equal(init.protocolVersion, "2025-11-25");
        const tools = (await s.req("tools/list")).tools.map((t) => t.name);
        assert.deepEqual(tools, ["schema", "explain", "get", "check", "set", "search_docs"]);
        const resources = (await s.req("resources/list")).resources;
        const trust = resources.find((r) => r.uri === "piton://docs/daemon/configuration/repository-trust");
        assert.ok(trust, JSON.stringify(resources.map((r) => r.uri)));
        const read = await s.req("resources/read", { uri: trust.uri });
        assert.match(read.contents[0].text, /reconfirm/);
        await assert.rejects(s.req("nope"), (e) => e.code === -32601);
        assert.equal(await s.close(), 0);
    },

    async "reads: the schema's meanings, where a value comes from, the resolved value, the check"(ctx) {
        const s = server(ctx);
        await s.req("initialize", { protocolVersion: "2025-11-25", capabilities: {} });
        const schema = await s.call("schema", { key: "chats.project.idle_gap" });
        assert.match(schema.schema.description, /gap since the last message/);
        const explained = await s.call("explain", { key: "chats.project.idle_gap" });
        assert.deepEqual(explained.set_in.map((x) => [x.level, x.value]), [["global", "30m"], ["repository", "1h"]]);
        assert.deepEqual(explained.effective, { state: "value", value: "1h" });
        const got = await s.call("get", { part: "chats", key: "project.idle_gap" });
        assert.equal(got.value, "1h");
        const check = await s.call("check", {});
        assert.equal(check.valid, true, JSON.stringify(check));
        const hits = (await s.call("search_docs", { query: "sandbox profile yolo" })).hits;
        assert.ok(hits.length > 0);
        await s.close();
    },

    async "writes outside a session: refused by default, then only what the host file allows"(ctx) {
        const s = server(ctx);
        await s.req("initialize", { protocolVersion: "2025-11-25", capabilities: {} });
        const file = join(ctx.repo, ".piton/config.toml");
        const before = readFileSync(file, "utf8");
        const refused = await s.call("set", { changes: { "chats.project.timestamps": false }, level: "repository" });
        assert.equal(refused.outcome, "refused");
        assert.match(refused.reason, /\[mcp_server\] allow_configuration_changes/);
        assert.equal(readFileSync(file, "utf8"), before);

        writeFileSync(join(configHome(ctx.dir), "config.host.toml"), '[mcp_server]\nallow_configuration_changes = true\n');
        const applied = await s.call("set", { changes: { "chats.project.timestamps": false }, level: "repository" });
        assert.equal(applied.outcome, "applied", JSON.stringify(applied));
        assert.match(readFileSync(file, "utf8"), /^# mine\n[\s\S]*stamps = false/);
        const sandbox = await s.call("set", { changes: { "sandbox.profile": "yolo" }, level: "repository" });
        assert.equal(sandbox.outcome, "refused");
        assert.doesNotMatch(readFileSync(file, "utf8"), /yolo/);
        await s.close();
    },
};

let failed = 0;
for (const [name, fn] of Object.entries(tests)) {
    console.log(`run  ${name}`);
    try {
        await fn(setup());
        console.log(`ok   ${name}`);
    } catch (e) {
        failed++;
        console.log(`FAIL ${name}\n     ${e.stack?.split("\n").slice(0, 6).join("\n     ")}`);
    }
}
process.exit(failed ? 1 : 0);
