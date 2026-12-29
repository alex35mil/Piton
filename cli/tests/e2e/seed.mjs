// The `questions` seed (seeds/questions.toml), which the user tries the question card with: each of its sessions asks what
// it's named for. The sessions run on the host here, so the kinds only a sandboxed session is asked are dev.mjs's, which
// starts the whole seed.
// Usage (in cli/): cargo build && node tests/e2e/seed.mjs, or `mise run cli:test:sockets`.
import { existsSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { asksAsSeeded, said, seeded } from "./questions.mjs";
import { checks, startSeed } from "./seed-fixture.mjs";

const run = await startSeed("questions");
const project = run.seed.projects[0];
const titles = run.seed.projects.flatMap((p) => p.sessions.map((s) => s.title));
const suite = checks();

suite.check("every session of the seed says what it asks", async () => {
    assert.deepEqual(titles.filter((title) => !(title in seeded)), ["Worker with work"], "that one asks nothing");
    assert.deepEqual(Object.keys(seeded).filter((title) => !titles.includes(title)), []);
});

for (const session of project.sessions) {
    const { title } = session;
    if (seeded[title]?.sandbox) continue;
    if (title === "Delete worker, losing its work") await suite.flush();
    suite.check(`asked: ${title}`, async () => {
        const key = await run.start(project, session);
        const asked = () => run.asked(key, (question) => asksAsSeeded(title, question));
        if (title === "Worker with work") {
            const draft = join(`${run.folder(project)}.workers`, session.checkout.name, "draft.md");
            await run.c.wait(() => existsSync(draft) && run.status(key) === "idle", 30000);
        } else {
            await asked();
        }
        // Why each is asked, which the user reads: a rule of theirs, or none.
        const why = { "Your rule asks about a command": /Your rule asks first/, "No rule allows these commands": /No rule allows/ }[title];
        if (why) assert.match(said(run.question(key)), why);
        if (title !== "Pick one") return;
        // `again` asks it once more.
        const first = run.question(key);
        await run.answer(key, first, "dismiss");
        await run.c.wait((l) => l.session === key && l.change?.op === "state" && l.change.state.status === "idle");
        await run.send(key, "again");
        assert.notEqual((await asked()).id, first.id);
    });
}

await suite.flush();
await run.stop(suite.failed);
process.exit(suite.failed ? 1 : 0);
