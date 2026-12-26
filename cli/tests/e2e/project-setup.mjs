// Guided project setup in a real session: the `project-setup` seed's sessions (seeds/project-setup.toml), answered as the
// user would by sending every form as it opens. GitHub and Linear are in memory; the daemon's questions, the approvals, and
// the saved files are real. The forms' own logic is tested in pi/tests/workflow-guided-setup.test.ts.
// Usage (in cli/): cargo build && node tests/e2e/project-setup.mjs, or `mise run cli:test:sockets`.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

import { answerAll, said } from "./questions.mjs";
import { checks, startSeed } from "./seed-fixture.mjs";
import { git, sleep } from "./worker-fixture.mjs";

const run = await startSeed("project-setup");
const suite = checks();
const TOOLS = "Where do you keep work for this project?";

const through = (key, given) => answerAll(run.c, key, given);

/// Whether setup got to its end: it forgets the answers it kept.
const done = (source) => !existsSync(join(source, ".piton/.local/project-setup.json"));

const project = (name) => run.seed.projects.find((p) => p.name === name);
const opens = (question) => question?.title === TOOLS;
const start = async (name) => {
    const key = await run.start(project(name), project(name).sessions[0]);
    await run.asked(key, opens);
    return key;
};

await suite.check("a new project on GitHub, every form sent as it opens", async () => {
    const source = run.folder(project("setup-github"));
    const key = await start("setup-github");
    const titles = await through(key);
    assert.deepEqual(titles, [
        TOOLS,
        "Use this setup?",
        "Which labels should Piton use?",
        "Create this on GitHub?",
        "Set the default status on GitHub",
        "What may agents do on GitHub without asking?",
        "Any rules for how agents work here?",
        "Save this setup?",
    ]);
    assert.ok(done(source));
    assert.match(readFileSync(join(source, ".piton/config.toml"), "utf8"), /name = "bug"/);
    assert.match(readFileSync(join(source, ".piton/config.local.toml"), "utf8"), /issue_write/);
    assert.match(readFileSync(join(source, ".gitignore"), "utf8"), /^node_modules\/\n\/\.piton\/\.local$/m);
    // Personal files and kept answers never show in Git.
    const changed = git(source, "status", "--porcelain", "-uall").split("\n").map((line) => line.trim().split(/\s+/).at(-1));
    assert.deepEqual(changed.sort(), [".gitignore", ".piton/config.toml"]);

    // Once more: it opens on the sheet, and nothing is left to create.
    await run.send(key, "again");
    const again = await run.asked(key, (question) => question?.title === "Use this setup?");
    assert.doesNotMatch(said(again), /needs/);
    const unchanged = await through(key);
    assert.deepEqual(unchanged, ["Use this setup?", "Which labels should Piton use?", "Any rules for how agents work here?"]);
    assert.ok(done(source));
});

await suite.check("a new project on Linear, with the one status that needs a choice", async () => {
    const source = run.folder(project("setup-linear"));
    const key = await start("setup-linear");
    const linear = { tools: { tracker: { option: "linear" }, forge: { option: "github" } } };
    await run.answer(key, run.question(key), "send", { fields: linear });
    const sheet = await run.asked(key, (question) => /Linear statuses/.test(question?.title));
    const issues = sheet.fields.find((field) => field.id === "issues");
    assert.deepEqual(issues.settings.filter((s) => !s.chosen).map((s) => s.id), ["inReview"]);
    const chosen = Object.fromEntries(issues.settings.map((s) => [s.id, s.chosen ?? { own: "Review" }]));
    await run.answer(key, sheet, "send", { fields: { issues: chosen } });
    await run.asked(key, (question) => question && question.id !== sheet.id);
    assert.ok((await through(key)).includes("Create this on Linear?"));
    assert.match(readFileSync(join(source, ".piton/config.toml"), "utf8"), /in_review = "Review"/);
});

await suite.check("a missing server is registered with its own approval first", async () => {
    const source = run.folder(project("setup-connect"));
    const key = await start("setup-connect");
    const titles = await through(key, { [TOOLS]: { tools: { tracker: { option: "github" }, forge: { option: "github" } } } });
    assert.deepEqual(titles.slice(0, 4), [TOOLS, "Connect GitHub", "Add the GitHub server?", "Use this setup?"]);
    assert.equal(titles.at(-1), "Save this setup?");
    assert.ok(existsSync(join(source, ".piton/mcp.local.json")));
});

await suite.check("a failure halfway is gone on from, and nothing is made twice", async () => {
    const key = await start("setup-fails");
    assert.equal((await through(key)).at(-1), "Create this on GitHub?");
    await run.send(key, "again");
    await run.asked(key, (question) => question);
    const titles = await through(key);
    assert.equal(titles[0], "Create this on GitHub?");
    assert.equal(titles.at(-1), "Save this setup?");
    assert.ok(done(run.folder(project("setup-fails"))));
});

// A real session reloads for a new server. This one is told it did, and sent the command setup sends itself.
await suite.check("after the reload, setup goes on by itself", async () => {
    const key = await start("setup-adopt");
    await run.answer(key, run.question(key), "dismiss");
    for (let i = 0; i < 200 && run.status(key) !== "idle"; i++) await sleep(50);
    const kept = join(run.folder(project("setup-adopt")), ".piton/.local/project-setup.json");
    mkdirSync(dirname(kept), { recursive: true });
    writeFileSync(kept, JSON.stringify({ step: "sheet", private: false, reloading: true }));
    await run.send(key, "/piton-setup-reload");
    await run.c.wait((l) => l.session === key && JSON.stringify(l).includes("session reloaded: go on"), 30000);
    assert.equal(JSON.parse(readFileSync(kept, "utf8")).reloading, undefined, "said once");
});

await run.stop(suite.failed);
process.exit(suite.failed ? 1 : 0);
