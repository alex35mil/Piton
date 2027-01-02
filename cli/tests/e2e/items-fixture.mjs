// What a sandboxed session's agent gets of the user's items (`cli/src/daemon/own_work.rs`), for sandbox.mjs: two projects in
// one daemon, whose items have the same numbers. Nothing creates items yet, so their rows are put in by hand.
import { execFileSync } from "node:child_process";
import { mkdirSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { liveSession } from "./config.mjs";
import { attach, decline, sleep, trust } from "./sandboxed.mjs";
import { agentRequest, cli, git, viewClient } from "./worker-fixture.mjs";

/// In every text of the other project's items.
const THEIRS = "piton-marker-theirs";
const OURS = "piton-marker-ours";
/// Places in a project's order (`work::Rank`).
const [FIRST, SECOND] = ["5000000000", "5000000001"];

/// A command's own request on the agents' channel, with the token and socket the daemon gave it.
const ASK = `use IO::Socket::UNIX; my $s = IO::Socket::UNIX->new(Peer => $ENV{PITON_AGENT_SOCKET}) or die "no socket: $!";
print $s qq({"token":"$ENV{PITON_AGENT_TOKEN}","request":$ARGV[0]}\\n); print while <$s>;
`;

async function until(read, ok, what, ms = 60000) {
    const deadline = Date.now() + ms;
    let last;
    while (Date.now() < deadline) {
        last = await read();
        if (ok(last)) return last;
        await sleep(100);
    }
    assert.fail(`${what}: ${JSON.stringify(last)?.slice(0, 600)}`);
}

function repository(path) {
    mkdirSync(path, { recursive: true });
    git(path, "init", "-q");
    git(path, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", path);
}

/// The relays and token of session `key`'s pi, from the newest of at least `count` finished `env` calls.
async function channel(c, key, count = 1) {
    await c.req("session.watch", { session: key });
    const tools = () => {
        const byId = new Map();
        for (const m of c.lines.filter((m) => m.session === key)) {
            const items = m.type === "snapshot" ? m.items : m.change?.item ? [m.change.item] : [];
            for (const i of items) if (i?.type === "tool" && i.status === "done") byId.set(i.call_id, i);
        }
        return [...byId.values()];
    };
    const tool = (await until(tools, (found) => found.length >= count, "no env tool")).at(-1);
    await c.req("session.unwatch", { session: key });
    const output = await c.req("session.tool_output", { session: key, call_id: tool.call_id });
    return JSON.parse(output.content[0].text);
}

const ask = (pi, request) => agentRequest(pi.relay, pi.token, request);
const item = (pi, op) => ask(pi, { type: "item", op });
const read = (pi, name) => item(pi, { kind: "read", item: name });

export async function itemsTest(ctx) {
    git(ctx.ws, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "ours");
    const other = join(ctx.dir, "other");
    repository(other);
    await trust(ctx);
    const c = viewClient(join(ctx.dir, "state/piton.sock"));
    const live = async (project) => {
        const session = await liveSession(c, project, { runtime: "sandbox", prompt: "env" });
        assert.equal(session.state, "live", JSON.stringify(session));
        return session.key;
    };
    const [key, theirKey] = [await live(ctx.ws), await live(other)];
    const [pi, theirPi] = [await channel(c, key), await channel(c, theirKey)];

    const db = (query) =>
        execFileSync("sqlite3", ["-cmd", ".timeout 5000", join(ctx.dir, "state/piton.db"), query]).toString().trim();
    const projectOf = (session) => Number(db(`SELECT project FROM sessions WHERE id = ${session}`));
    const [ours, theirs] = [projectOf(key), projectOf(theirKey)];
    assert.ok(ours && theirs && ours !== theirs, `${ours} ${theirs}`);
    const row = (id, project, number, title, state, rank, parent = "NULL") =>
        `INSERT INTO items (id, project, number, kind, title, text, state, rank, parent, created_at, updated_at)
         VALUES (${id}, ${project}, ${number}, 'task', '${title}', '${title} text', '${state}', '${rank}', ${parent}, 1, 1);
         INSERT INTO comments (item, author, text, created_at) VALUES (${id}, 'user', '${title} comment', 1);`;
    const plan = (attempt, project, text) =>
        `INSERT INTO attempts (id, item, project, number, stage, started_at) VALUES (${attempt}, ${attempt}, ${project}, 1, 'planning', 1);
         INSERT INTO documents (id, item, project, attempt, path, shown) VALUES (${attempt}, ${attempt}, ${project}, ${attempt}, 'plan.md', 1);
         INSERT INTO document_revisions (document, number, text, by, at) VALUES (${attempt}, 1, '${text} plan', 'folder', 1);`;
    db(`BEGIN;
        ${row(1, ours, 7, `${OURS} seven`, "in_progress", FIRST)} ${row(2, ours, 8, `${OURS} eight`, "todo", SECOND, 1)}
        ${row(3, theirs, 7, `${THEIRS} seven`, "in_progress", FIRST)} ${row(4, theirs, 9, `${THEIRS} nine`, "todo", SECOND, 3)}
        ${plan(1, ours, OURS)} ${plan(3, theirs, THEIRS)}
        INSERT INTO blockers (item, by_item) VALUES (1, 4), (1, 2);
        COMMIT;`);

    /// An answer that has nothing of the other project.
    const clean = (answer, what) => {
        assert.ok(answer, `${what}: no answer`);
        assert.ok(!JSON.stringify(answer).includes(THEIRS), `${what}: ${JSON.stringify(answer)}`);
        return answer;
    };
    const elsewhere = (hold) => [{ kind: "another_project", hold }, { kind: "item", item: "P-8", hold: "waits" }];

    // The same names are each project's own: what the other agent gets shows that there's something to get.
    const list = clean(await item(pi, { kind: "list" }), "list");
    assert.deepEqual(list.items.map((i) => i.item), ["P-7", "P-8"], JSON.stringify(list));
    const seven = clean(await read(pi, "P-7"), "P-7").item;
    assert.equal(seven.text, `${OURS} seven text`);
    assert.equal(seven.comments[0].text, `${OURS} seven comment`);
    assert.deepEqual(seven.attempts, [{ number: 1, documents: ["plan.md"] }]);
    assert.deepEqual(seven.blockers, elsewhere("waits"));
    assert.equal(clean(await read(pi, "P-8"), "P-8").item.parent, "P-7");
    const document = (path, attempt = 1, name = "P-7") => item(pi, { kind: "document", item: name, attempt, path });
    assert.equal(clean(await document("plan.md"), "document").text, `${OURS} plan`);
    assert.equal((await read(theirPi, "P-7")).item.text, `${THEIRS} seven text`);
    assert.ok(JSON.stringify(await item(theirPi, { kind: "list" })).includes(THEIRS));

    // The other project's, by its number there and on the host, is as unknown as one nobody has.
    for (const name of ["P-9", "P-3", "P-4", "P-99"]) {
        const refused = clean(await read(pi, name), name);
        assert.deepEqual(refused, { type: "item_refused", message: `this project has no item ${name}` });
        assert.deepEqual(clean(await document("plan.md", 1, name), name), refused);
    }
    for (const name of ["4", "#4", "P-7 OR 1=1", `${theirs}:P-7`, ""]) {
        assert.equal(clean(await read(pi, name), name).type, "item_refused", name);
    }
    for (const op of [{ kind: "read", item: 4 }, { kind: "read", item: "P-7", project: theirs }, { kind: "list", project: theirs }]) {
        assert.equal(clean(await item(pi, op), JSON.stringify(op)).type, "refused");
    }
    for (const [path, attempt] of [["../P-9/plan.md", 1], [join(other, "plan.md"), 1], ["other.md", 1], ["plan.md", 3]]) {
        assert.equal(clean(await document(path, attempt), path).type, "item_refused", path);
    }
    // How its blocker stands is all it learns.
    for (const state of ["done", "canceled"]) {
        db(`UPDATE items SET state = '${state}', closed_at = 2 WHERE id = 4`);
        assert.deepEqual(clean(await read(pi, "P-7"), state).item.blockers, elsewhere("finished"));
    }

    // Its agents are out of reach too, to write to and to read.
    const agent = { kind: "session", session: theirKey };
    const sent = await ask(pi, { type: "message_send", kind: "send", to: { kind: "agent", agent }, text: "x" });
    assert.equal(sent.refusal?.kind, "other_project", JSON.stringify(sent));
    for (const op of [{ kind: "read", agent }, { kind: "search", agent, query: "env" }]) {
        const answer = await ask(pi, { type: "agent_conversation", op });
        assert.equal(answer.refusal?.kind, "other_project", JSON.stringify(answer));
    }

    // Only pi itself reads items: not a program it started, nor a command. Both get the session's facts as before.
    const child = (request) => agentRequest(pi.childRelay, pi.token, request);
    assert.equal((await child({ type: "facts" })).type, "facts");
    assert.match((await child({ type: "item", op: { kind: "list" } })).message, /a process pi started can't send item/);
    writeFileSync(join(ctx.ws, "ask.pl"), ASK);
    const a = await attach(ctx, { onRecord: decline });
    try {
        const command = (request) => a.bash(`bash perl ask.pl '${JSON.stringify(request)}' | cut -c1-200`);
        assert.match(await command({ type: "facts" }), /type\W+facts/);
        assert.match(await command({ type: "item", op: { kind: "list" } }), /a bash call can't send item/);
        const file = join(ctx.dir, "state/piton.db");
        assert.match(await a.bash(`bash cat ${file} | wc -c`), /Operation not permitted/);
    } finally {
        await a.close();
    }

    // The Assistant's agent works for no project.
    const app = { kind: "app" };
    const { chat } = await c.req("chat.open", { subject: app });
    await c.req("chat.send", { chat, message_id: "env", text: "env" });
    const settled = await until(
        () => c.req("chat.open", { subject: app }),
        (its) => its.session?.state === "live" && its.session.status === "idle",
        "the Assistant didn't settle",
    );
    const assistant = await channel(c, settled.session.key);
    for (const op of [{ kind: "list" }, { kind: "read", item: "P-7" }]) {
        assert.match(clean(await item(assistant, op), "the Assistant").message, /works for no project/);
    }

    // The project is moved, and its session goes on there with the same items.
    const entry = async (session) => (await c.req("sessions.list")).sessions.find((s) => s.key === session);
    for (const session of [key, a.key]) {
        await c.req("session.stop", { session });
        await until(() => entry(session), (its) => its.state === "stopped", "it didn't stop");
    }
    const source = ctx.ws;
    ctx.ws = join(ctx.dir, "moved");
    renameSync(source, ctx.ws);
    const moved = await cli(ctx, ["project", "move", source, ctx.ws], ctx.dir);
    assert.equal(moved.code, 0, moved.err);
    await trust(ctx);
    // Another project is where it was.
    repository(source);
    await c.req("session.resume", { session: key });
    const resumed = await until(() => entry(key), (its) => ["live", "failed"].includes(its.state), "it didn't resume");
    assert.equal(resumed.state, "live", JSON.stringify(resumed));
    await c.req("session.send", { session: key, message_id: "env-again", text: "env" });
    const again = await channel(c, key, 2);
    assert.equal(clean(await read(again, "P-7"), "moved").item.text, `${OURS} seven text`);

    // Another repository takes its folder while it runs: the session stays its own project's.
    renameSync(ctx.ws, join(ctx.dir, "away"));
    repository(ctx.ws);
    assert.equal(clean(await read(again, "P-7"), "replaced").item.text, `${OURS} seven text`);
    c.close();
}
