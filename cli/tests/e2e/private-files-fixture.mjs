// What private-files.mjs and private-files-host.mjs share: a session that asks the daemon to write a project's private
// files, and what Git would commit of them.
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { statesOf } from "./questions.mjs";
import { agentRequest, cli, git, piSession, sleep, viewClient } from "./worker-fixture.mjs";

export const SETTINGS = ".piton/config.local.toml";
export const PLAN = ".piton/.local/work/P-1/plan.md";
export const RULE = "/.piton/*.local.*";

export const read = (path) => (existsSync(path) ? readFileSync(path, "utf8") : null);
export const excluded = (ctx) => (read(join(ctx.source, ".git/info/exclude")) ?? "").split("\n").filter((line) => line === RULE).length;

/// Nothing private is staged by the widest `git add` there is.
export function commitsNothingPrivate(checkout) {
    git(checkout, "add", "-A");
    const staged = git(checkout, "diff", "--cached", "--name-only");
    assert.doesNotMatch(staged, /\.local/, staged);
    git(checkout, "reset", "-q");
}

const running = (name) => ({
    type: "approve",
    title: "Run this?",
    asker: { kind: "agent" },
    subject: { kind: "command", command: `${name} x` },
    session: { key: name, label: "Allow for this session" },
    always: { commands: [`${name} x`] },
});

const saving = (files, from) => ({
    type: "save",
    title: "Save this?",
    asker: { kind: "extension" },
    files: files.map(([path, content]) => ({ path: join(from, path), content })),
});

/// A session at the trusted `ctx.source` that asks for writes and answers the question each one asks.
export async function writing(ctx, runtime = "host", checkout = "source") {
    const status = await cli(ctx, ["trust", "status", "--json"]);
    const trusted = await cli(ctx, ["trust", "allow", "--grants", JSON.stringify(status.json.trust.grants), "--repository", String(status.json.repository)]);
    assert.equal(trusted.code, 0, trusted.err);
    const c = viewClient(join(ctx.dir, "state/piton.sock"));
    const { key, token, relay } = await piSession(c, ctx.source, checkout, runtime);
    const question = async () => {
        for (let i = 0; i < 400; i++) {
            const asked = statesOf(c, key).at(-1)?.question;
            if (asked && !c.answered.has(asked.id)) return asked;
            await sleep(50);
        }
        assert.fail("nothing was asked");
    };
    const asks = async (request, kind = "once", more = undefined) => {
        const pending = agentRequest(relay, token, request);
        await c.answer(key, await question(), kind, more);
        return pending;
    };
    /// Every warning the conversation shows.
    const notices = () =>
        c.lines
            .filter((l) => l.session === key)
            .flatMap((l) => (l.type === "snapshot" ? l.items : l.change?.item ? [l.change.item] : []))
            .filter((i) => i?.type === "notice")
            .map((i) => i.text);
    return {
        c,
        key,
        token,
        relay,
        question,
        asks,
        notices,
        async noticed(pattern) {
            for (let i = 0; i < 200 && !notices().some((text) => pattern.test(text)); i++) await sleep(50);
            assert.ok(notices().some((text) => pattern.test(text)), `${pattern}: ${JSON.stringify(notices())}`);
        },
        /// "Always allow in this project", for a command with `name`.
        always: (name) => asks(running(name), "always"),
        /// The same command again, answered by nobody here.
        repeat: (name) => agentRequest(relay, token, running(name)),
        save: (files, from = ctx.source) => asks(saving(files, from)),
        /// The same, for a save that's refused before anyone is asked, or answered by the test.
        unasked: (files, from = ctx.source) => agentRequest(relay, token, saving(files, from)),
        /// pi's bash call, in the session's own sandbox.
        async bash(command) {
            const from = c.lines.length;
            await c.req("session.send", { session: key, message_id: `m${from}`, text: `bash ${command}` });
            const state = () => statesOf({ lines: c.lines.slice(from) }, key).map((s) => s.status);
            for (let i = 0; i < 400; i++) {
                const seen = state();
                if (seen.includes("working") && seen.at(-1) === "idle") return;
                await sleep(50);
            }
            assert.fail(`it didn't settle: ${command}`);
        },
        close: () => c.close(),
    };
}
