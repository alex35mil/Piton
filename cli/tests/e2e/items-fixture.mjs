// What a sandboxed session's agent gets of the user's items, and what it changes (`cli/src/daemon/own_work.rs`,
// `own_work_changes.rs`), for sandbox.mjs: two projects in one daemon, whose items have the same numbers. Their rows are put in
// by hand, so that each has its known number on the host too.
import { execFileSync } from "node:child_process";
import { appendFileSync, mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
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
const read = async (pi, name) => {
    const { type, answer, message } = await item(pi, { action: "read", item: name });
    return type === "item_answer" ? answer : { type, message };
};
const refusal = (message) => ({ type: "item_refused", message });

/// Every kind of change, by an agent of our project (`pi`), with names of the other one's: `P-9`, which only they have, as
/// `P-99`, which nobody has. `theirRows` reads all they have.
async function foreignNames(pi, theirRows, ourRows) {
    const [theirsBefore, oursBefore] = [theirRows(), ourRows()];
    const ops = (name) => [
        { action: "read", item: name },
        { action: "find", parent: name },
        { action: "create", title: "x", kind: "chore", parent: name },
        { action: "create", title: "x", kind: "chore", blocked_by: ["P-7", name] },
        { action: "change", item: name, state: "canceled" },
        { action: "change", item: name, priority: "Urgent", on_users_word: true },
        // Each with something that could be done.
        { action: "change", item: "P-8", state: "canceled", parent: name },
        { action: "change", item: "P-8", state: "canceled", add_blocked_by: [name] },
        { action: "change", item: "P-8", state: "canceled", place: { side: "above", item: name } },
        { action: "comment", item: name, text: "x" },
        { action: "edit_comment", item: name, comment: 1, version: "x", text: "x" },
        { action: "stage", item: name, stage: "ready" },
        { action: "stage", item: name, attempt: 1, stage: "ready" },
        { action: "waive", item: name, on_users_word: true },
    ];
    for (const name of ["P-9", "P-99"]) {
        for (const op of ops(name)) {
            assert.deepEqual(await item(pi, op), refusal(`this project has no item ${name}`), JSON.stringify(op));
        }
    }
    // P-7 waits for their P-9, and that can't be named either.
    for (const name of ["P-9", "P-99", "4", "another_project", "github:o/r#1"]) {
        const answer = await item(pi, { action: "change", item: "P-7", remove_blocked_by: [name] });
        assert.match(answer.message, /^P-7 has no blocker/, JSON.stringify(answer));
    }
    const comment = await item(pi, { action: "edit_comment", item: "P-7", comment: 3, version: "x", text: "x" });
    assert.deepEqual(comment, refusal("P-7 has no comment 3"));
    assert.equal(theirRows(), theirsBefore);
    assert.equal(ourRows(), oursBefore);
}

/// A tracker's settings, as setup writes them: a plan gate, a group that allows one label, and Priorities with odd names.
const TRACKER = `
[tracker]
provider = "github"
mcp_server = "github"
repository = { owner = "o", repo = "r" }
project = { owner = "o", owner_type = "user", number = 2 }
[tracker.fields.status]
field = "Status"
values = { backlog = "Backlog", todo = "Todo", in_progress = "In Progress", in_review = "In Review", done = "Done", canceled = "Canceled" }
[tracker.fields.priority]
scope = "project"
field = "Priority"
values = ["Now", "none", "Later "]
[tracker.labels.groups.gate]
applies_to = ["deliverable"]
cardinality = "zeroOrMore"
values = { plan = { name = "Gate: Plan", color = "#1D76DB", description = "" } }
[tracker.labels.groups.size]
applies_to = ["deliverable"]
cardinality = "exactlyOne"
values = { s = { name = "Small", color = "#1D76DB", description = "" }, l = { name = "Large", color = "#1D76DB", description = "" } }
`;

/// The registered tools, called by real pi in the sandbox (`a`), with no tracker: what each changes, and what the daemon
/// refuses before it changes anything.
async function changesThroughTools(ctx, a, db) {
    const call = async (name, input) => {
        const ended = a.waitNew((r) => r.type === "tool_execution_end" && r.toolName === name, 60000);
        a.send({ type: "prompt", message: `call ${name} ${JSON.stringify(input)}` });
        const { result, isError } = await ended;
        await a.waitNew((r) => r.type === "agent_settled", 30000).catch(() => {});
        return { text: result.content.map((part) => part.text).join("\n"), answer: result.structuredContent, isError };
    };
    const done = async (name, input) => {
        const result = await call(name, input);
        assert.ok(!result.isError, `${name}: ${result.text}`);
        return result;
    };
    const refused = async (name, input, why) => {
        const result = await call(name, input);
        assert.ok(result.isError, `${name}: ${result.text}`);
        assert.match(result.text, why);
    };
    const created = await done("create_item", { title: "Made here", kind: "bugfix", text: "Why.", state: "todo", priority: "High", blocked_by: ["P-8"] });
    assert.match(created.text, /^Created P-10 Made here: bugfix, todo, High, waits/);
    const name = "P-10";
    await refused("change_item", { item: name, title: "No version" }, /read_item gives it/);
    await done("change_item", { item: name, version: /Version: (\S+)/.exec(created.text)[1], title: "Renamed", parent: "P-7", place: { side: "above", item: "P-8" } });
    await done("comment_on_item", { item: name, text: "Seen." });
    const whole = (await done("read_item", { item: name })).text;
    for (const part of ["Renamed", "under P-7", "P-8 (waits)", "Why.", "Comment 1, by an agent", "Seen."]) assert.ok(whole.includes(part), whole);
    const version = /by an agent \(version (\w+)\)/.exec(whole)[1];
    await done("edit_item_comment", { item: name, comment: 1, version, text: "Seen again." });
    await refused("edit_item_comment", { item: "P-7", comment: 1, version, text: "x" }, /can't edit the user's comment/);
    assert.equal(db("SELECT text || written_with FROM comments WHERE text LIKE 'Seen%'"), 'Seen again.{"harness":"Pi","model":"faux/faux-1"}');
    await refused("waive_item_blockers", { item: name, on_users_word: false }, /only the user/);
    assert.match((await done("waive_item_blockers", { item: name, on_users_word: true })).text, /P-8 \(waived\)/);
    assert.match((await done("find_items", { query: "renamed" })).text, /^P-10 Renamed/);

    // What the project's settings name, from the next call on.
    appendFileSync(join(ctx.ws, ".piton/config.local.toml"), TRACKER);
    const labels = () => db("SELECT coalesce(group_concat(l.name), '') FROM item_labels il JOIN labels l ON l.id = il.label JOIN items i ON i.id = il.item WHERE i.number = 10");
    const gate = { item: name, add_labels: ["Gate: Plan"] };
    await refused("change_item", gate, /only the user changes the label "Gate: Plan"/);
    await refused("change_item", { ...gate, on_users_word: false }, /pass on_users_word/);
    assert.equal(labels(), "");
    const gated = await done("change_item", { ...gate, on_users_word: true });
    assert.match(gated.text, /no label of the group size yet: add one of Small, Large/);
    assert.doesNotMatch(gated.text, /Version/, "the agent hasn't read the words it could write over");
    await refused("change_item", { item: name, remove_labels: ["Gate: Plan"] }, /only the user/);
    assert.equal(labels(), "Gate: Plan");
    await done("change_item", { item: name, remove_labels: ["Gate: Plan"], on_users_word: true });
    await refused("change_item", { item: name, priority: "Now", add_labels: ["Small", "Large"] }, /only one of these labels/);
    assert.equal(labels(), "");
    const asking = { title: "Waits for you", kind: "chore", labels: ["Gate: Plan", "Small"] };
    await refused("create_item", asking, /only the user/);
    assert.match((await done("create_item", { ...asking, on_users_word: true })).text, /Labels: Gate: Plan, Small/);
    for (const priority of ["none", "Later "]) {
        await done("change_item", { item: name, priority });
        assert.ok((await done("read_item", { item: name })).text.includes(`: bugfix, todo, ${priority}, under`), priority);
    }
    await done("change_item", { item: name, priority: "not set" });
    assert.match((await done("read_item", { item: name })).text, /: bugfix, todo, under/);

    // The files of P-7, which the agent reads by the path it's given.
    const folder = join(ctx.ws, ".piton/.local/work/P-7");
    writeFileSync(join(ctx.ws, ".git/info/exclude"), "/.piton/.local\n");
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, "plan.md"), "the plan as it is");
    writeFileSync(join(folder, "notes.md"), "the newest notes");
    const listed = /files in (\S+)\n- (\S+)/.exec((await done("read_item", { item: "P-7" })).text);
    assert.match(await a.bash(`bash cat ${listed[1]}/${listed[2]}`), /the plan as it is/);

    // A stage moves, and an item closes, only once what's in the folder is saved.
    const kept = join(ctx.dir, "state/work-files");
    const stage = () => db("SELECT stage, coalesce(json_extract(ready_content, '$.kind'), '') FROM attempts WHERE id = 1");
    rmSync(kept, { recursive: true, force: true });
    writeFileSync(kept, "no folder");
    for (const to of ["planning", "implementing", "ready"]) {
        writeFileSync(join(folder, `${to}.bin`), to);
        await refused("set_item_stage", { item: "P-7", stage: to }, /files can't be saved/);
    }
    for (const state of ["done", "canceled"]) {
        await refused("change_item", { item: "P-7", state, on_users_word: true }, /files can't be saved/);
    }
    assert.equal(stage(), "planning|");
    rmSync(kept);
    await done("set_item_stage", { item: "P-7", stage: "implementing" });
    assert.equal(stage(), "implementing|");
    assert.equal(db("SELECT r.text FROM documents d JOIN document_revisions r ON r.document = d.id AND r.number = d.shown WHERE d.attempt = 1 AND d.path = 'notes.md'"), "the newest notes");

    // Ready keeps what the branch would ship, when that's the one checked out.
    await done("set_item_stage", { item: "P-7", stage: "ready" });
    assert.equal(stage(), "ready|unread");
    git(ctx.ws, "update-ref", "refs/remotes/origin/main", "HEAD");
    git(ctx.ws, "checkout", "-q", "-b", "p-7-work");
    db("UPDATE attempts SET branch = 'p-7-work', start = 'main', target = 'main' WHERE id = 1");
    await done("set_item_stage", { item: "P-7", attempt: 1, stage: "ready" });
    assert.equal(stage(), "ready|recorded");

    // With subtasks, it could be complete without a merge of its own.
    for (const item of ["P-8", name]) await done("change_item", { item, parent: "not set" });
    await refused("change_item", { item: "P-7", state: "done" }, /pass on_users_word/);
    const finished = await done("change_item", { item: "P-7", state: "done", on_users_word: true });
    assert.match(finished.text, /^Changed P-7 .*: task, done\n/);
    assert.equal(stage(), "kept|");
    assert.equal(db("SELECT became || ' ' || by FROM stage_changes WHERE item = 1 AND attempt IS NULL ORDER BY id DESC LIMIT 1"), "done user");
}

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
        UPDATE projects SET next_item = 10 WHERE id IN (${ours}, ${theirs});
        COMMIT;`);

    /// An answer that has nothing of the other project.
    const clean = (answer, what) => {
        assert.ok(answer, `${what}: no answer`);
        assert.ok(!JSON.stringify(answer).includes(THEIRS), `${what}: ${JSON.stringify(answer)}`);
        return answer;
    };
    const elsewhere = (hold) => [{ kind: "another_project", hold }, { kind: "item", item: "P-8", hold: "waits" }];

    // The same names are each project's own: what the other agent gets shows that there's something to get.
    const list = clean(await item(pi, { action: "find" }), "find").answer;
    assert.deepEqual(list.items.map((i) => i.item), ["P-7", "P-8"], JSON.stringify(list));
    const seven = clean(await read(pi, "P-7"), "P-7");
    assert.equal(seven.text, `${OURS} seven text`);
    assert.equal(seven.comments[0].text, `${OURS} seven comment`);
    const folder = ".piton/.local/work/P-7";
    assert.deepEqual(seven.attempts, [{ attempt: 1, stage: "planning", folder, documents: ["plan.md"] }]);
    assert.deepEqual(seven.blocked_by, elsewhere("waits"));
    assert.equal(clean(await read(pi, "P-8"), "P-8").parent, "P-7");
    assert.equal((await read(theirPi, "P-7")).text, `${THEIRS} seven text`);
    assert.ok(JSON.stringify(await item(theirPi, { action: "find" })).includes(THEIRS));
    assert.deepEqual(clean(await item(pi, { action: "find", query: "piton-marker" }), "search").answer.items.length, 2);

    // The other project's, by its number there and on the host, is as unknown as one nobody has.
    for (const name of ["P-9", "P-3", "P-4", "P-99"]) {
        const refused = clean(await read(pi, name), name);
        assert.deepEqual(refused, refusal(`this project has no item ${name}`));
    }
    for (const name of ["4", "#4", "P-7 OR 1=1", `${theirs}:P-7`, ""]) {
        assert.equal(clean(await read(pi, name), name).type, "item_refused", name);
    }
    for (const op of [{ action: "read", item: 4 }, { action: "read", item: "P-7", project: theirs }, { action: "find", project: theirs }]) {
        assert.equal(clean(await item(pi, op), JSON.stringify(op)).type, "refused");
    }

    const rows = (project) => () =>
        db(`SELECT * FROM items WHERE project = ${project};
            ${["comments", "blockers", "attempts", "item_labels", "stage_changes", "documents"]
                .map((table) => `SELECT * FROM ${table} WHERE item IN (SELECT id FROM items WHERE project = ${project});`)
                .join("\n")}`);
    const [ourRows, theirRows] = [rows(ours), rows(theirs)];
    await foreignNames(pi, theirRows, ourRows);
    // How its blocker stands is all it learns.
    for (const state of ["done", "canceled"]) {
        db(`UPDATE items SET state = '${state}', closed_at = 2 WHERE id = 4`);
        assert.deepEqual(clean(await read(pi, "P-7"), state).blocked_by, elsewhere("finished"));
    }

    // Its agents are out of reach too, to write to and to read.
    const agent = { kind: "session", session: theirKey };
    const sent = await ask(pi, { type: "message_send", kind: "send", to: { kind: "agent", agent }, text: "x" });
    assert.equal(sent.refusal?.kind, "other_project", JSON.stringify(sent));
    for (const op of [{ kind: "read", agent }, { kind: "search", agent, query: "env" }]) {
        const answer = await ask(pi, { type: "agent_conversation", op });
        assert.equal(answer.refusal?.kind, "other_project", JSON.stringify(answer));
    }

    // Only pi itself sends the request: not a program it started, nor a command. Both get the session's facts as before.
    const child = (request) => agentRequest(pi.childRelay, pi.token, request);
    assert.equal((await child({ type: "facts" })).type, "facts");
    const create = { type: "item", op: { action: "create", title: "x", kind: "chore" } };
    const [ourBefore, theirBefore] = [ourRows(), theirRows()];
    assert.match((await child(create)).message, /a process pi started can't send item/);
    writeFileSync(join(ctx.ws, "ask.pl"), ASK);
    const a = await attach(ctx, { onRecord: decline });
    try {
        const command = (request) => a.bash(`bash perl ask.pl '${JSON.stringify(request)}' | cut -c1-200`);
        assert.match(await command({ type: "facts" }), /type\W+facts/);
        assert.match(await command(create), /a bash call can't send item/);
        assert.equal(ourRows(), ourBefore);
        await changesThroughTools(ctx, a, db);
        assert.equal(theirRows(), theirBefore);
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
    for (const op of [{ action: "find" }, { action: "read", item: "P-7" }, create.op]) {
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
    assert.equal(clean(await read(again, "P-7"), "moved").text, `${OURS} seven text`);

    // Another repository takes its folder while it runs: the session stays its own project's.
    renameSync(ctx.ws, join(ctx.dir, "away"));
    repository(ctx.ws);
    assert.equal(clean(await read(again, "P-7"), "replaced").text, `${OURS} seven text`);
    c.close();
}
