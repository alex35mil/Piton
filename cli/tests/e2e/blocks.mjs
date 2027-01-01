// End-to-end tests of #241 and #408 on the host: a sandboxed session's bash calls run through the daemon, each in its
// own sandbox; a rerun the agent asks for is asked of the user and runs with everything but the floor; a persisted grant
// runs the next matching call without asking; a block in pi's own process is lifted in its running sandbox (until the
// run settles, for the session, or saved), and code in pi's process can ask for a lift itself.
// Real pi in sandbox mode, loading Piton's pi package (`pi/`, whose permissions extension sends bash to the daemon;
// its dependencies come from `mise run pi:install`) and the faux extension (the scripted model and its test tools).
// The test's `[tools.permissions] default_mode = "allow"` keeps the extension from asking before each call.
//
// Usage (in cli/): cargo build && node tests/e2e/blocks.mjs, or `mise run cli:test:host`. Sandboxes don't nest and
// `log` refuses inside one, so inside a sandbox (`piton sandbox inside`) it fails at once, naming the group.
//
// macOS may not report a process's first sandbox refusals for some seconds (docs/pi-findings.md), so the faux tool
// that blocks pi's own process keeps trying for 10 s until the kernel's record reaches the daemon.
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { piton, pitonArgs } from "./config.mjs";
import { attach, away, runSuite, setup, sleep } from "./sandboxed.mjs";
import { agentRequest } from "./worker-fixture.mjs";

// A command's question in either runtime.
const QUESTION = /^Run this (again )?(in a wider sandbox|on the host, outside the sandbox)\?/;

function prepare() {
    // Outside every grant: the temp folder is writable, so the blocked writes go to the run's folder under
    // /private/var/tmp, under names this test removes.
    const outside = join(away(), "blocks");
    return { ...setup("blocks"), outside };
}

const tests = {
    async "a plain call runs through the daemon in the session's sandbox"(ctx) {
        const a = await attach(ctx);
        const ok = await a.bash("bash echo inside > out.txt && cat out.txt");
        assert.match(ok, /inside/);
        assert.ok(existsSync(join(ctx.ws, "out.txt")), "the workspace is writable");
        // pi's credentials are closed to commands, and a block on them isn't asked about.
        writeFileSync(join(ctx.agent, "auth.json"), "{}");
        const auth = await a.bash(`bash cat ${join(ctx.agent, "auth.json")} 2>&1 || echo creds-closed`);
        assert.match(auth, /creds-closed/, `pi's auth.json is closed: ${auth}`);
        // A block Piton sees is asked about without the agent's `rerun`; a denial keeps the failed run and lists it.
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && QUESTION.test(r.title ?? ""));
        const done = a.bash(`bash touch ${ctx.outside}-plain`);
        const req = await dialog;
        assert.match(req.title, /What the sandbox blocked:\n- file-write-create/);
        await a.deny(req, "use the workspace");
        const blocked = await done;
        assert.match(blocked, /Operation not permitted/);
        assert.match(blocked, /The sandbox blocked: file-write-create/);
        assert.match(blocked, /declined.*use the workspace/);
        assert.ok(!existsSync(`${ctx.outside}-plain`), "outside the grants it's refused");
        await a.close();
    },

    // The request and pi's report of its call reach the daemon on two ways, so either can be read first.
    async "a call asked for before pi's report of it runs; one pi never reports doesn't"(ctx) {
        const a = await attach(ctx);
        const late = await a.bash("late-report 500 bash echo ran-late");
        assert.match(late, /ran-late/);
        assert.doesNotMatch(late, /Not run/);

        const ended = a.waitNew((r) => r.type === "tool_execution_end" && r.toolName === "faux_env");
        a.send({ type: "prompt", message: "env" });
        const { token, relay } = JSON.parse((await ended).result.content[0].text);
        const origin = { kind: "bash_call", call_id: "never-reported", command: "touch never.txt" };
        const answer = await agentRequest(relay, token, { type: "run", origin, cwd: ctx.ws });
        assert.deepEqual(answer, { type: "not_run", reason: "no such bash call is running" });
        assert.ok(!existsSync(join(ctx.ws, "never.txt")), "it never ran");
        await a.close();
    },

    async "piton asks about a blocked call itself; allowing runs it, and the rerun is the result"(ctx) {
        const a = await attach(ctx);
        const target = `${ctx.outside}-asked`;
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && QUESTION.test(r.title ?? ""));
        const done = a.bash(`bash touch ${target} && echo touched`);
        const req = await dialog;
        assert.match(req.title, /^Run this again in a wider sandbox\?/, "opens in the sandbox");
        a.send({ type: "extension_ui_response", id: req.id, value: "Allow once" });
        const result = await done;
        assert.ok(existsSync(target), "allowed once: it ran");
        assert.match(result, /Piton asked the user/);
        assert.match(result, /touched/);
        assert.doesNotMatch(result, /exited with code/, "the rerun's exit is the result's");
        await a.close();
    },

    async "a rerun is asked, runs at all, and keeps the floor"(ctx) {
        const a = await attach(ctx);
        const target = `${ctx.outside}-rerun`;
        // The floor: a protected file and pi's credentials stay closed even at `all`.
        writeFileSync(join(ctx.agent, "auth.json"), "{}");
        const command =
            `touch ${target}; touch .pi/x 2>&1 || echo floor-held; ` +
            `cat ${join(ctx.agent, "auth.json")} 2>&1 || echo creds-held`;
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && QUESTION.test(r.title));
        const done = a.bash(`rerun needs home|${command}`);
        const first = await dialog;
        assert.match(first.title, /needs home/);
        // The first option decides nothing: the same question comes back.
        assert.equal(first.options[0], "Choose an answer below");
        const again = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && r.id !== first.id);
        a.send({ type: "extension_ui_response", id: first.id, value: first.options[0] });
        const req = await again;
        assert.equal(req.title, first.title);
        a.send({ type: "extension_ui_response", id: req.id, value: "Allow once" });
        const result = await done;
        assert.ok(existsSync(target), "allowed once: it ran outside the sandbox");
        assert.match(result, /floor-held/, "a protected file stays closed");
        assert.match(result, /creds-held/, "pi's credentials stay closed");
        assert.match(result, /sandbox with everything open/, "the result says where it ran");
        await a.close();
    },

    async "a host hint opens on the host, the sandbox stays; a host run passes the floor and starts a sandbox of its own"(ctx) {
        const a = await attach(ctx);
        const target = join(ctx.ws, ".pi", "host-wrote");
        // Only a host run writes a protected file, and only a host run can start a sandbox (they don't nest). The helper
        // applies the policy in its environment: the one a launch in this workspace gets.
        const policy = `${[piton, ...pitonArgs(ctx.dir, ["sandbox", "show"])].join(" ")} | node -e 'process.stdout.write(JSON.stringify(JSON.parse(require("fs").readFileSync(0)).policy))'`;
        const command =
            `mkdir -p .pi && touch ${target} && ` +
            `PITON_SANDBOX_POLICY="$(${policy})" ${piton} sandbox-exec -- /usr/bin/true && echo nested-ok`;
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && QUESTION.test(r.title ?? ""));
        const done = a.bash(`rerun-host host tools|${command}`);
        const host = await dialog;
        assert.match(host.title, /^Run this again on the host, outside the sandbox\?/, "opens on the hinted side");
        const switched = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && r.id !== host.id);
        a.send({ type: "extension_ui_response", id: host.id, value: "Switch to: Sandbox" });
        const sandboxed = await switched;
        assert.match(sandboxed.title, /^Run this again in a wider sandbox\?/, "the sandbox side stays");
        const back = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && r.id !== sandboxed.id);
        a.send({ type: "extension_ui_response", id: sandboxed.id, value: "Switch to: Host" });
        const again = await back;
        a.send({ type: "extension_ui_response", id: again.id, value: "Allow once" });
        const result = await done;
        assert.ok(existsSync(target), "on the host: no floor");
        assert.match(result, /nested-ok/, `no sandbox around it: ${result}`);
        assert.match(result, /on the host/, "the result says where it ran");
        await a.close();
    },

    async "several files are saved with one approval, a protected one among them; Git's hooks never are"(ctx) {
        const a = await attach(ctx);
        const save = (paths) => {
            const files = paths.map((path) => ({ path, content: `${path}\n` }));
            const ended = a.waitNew((r) => r.type === "tool_execution_end" && r.toolName === "faux_save");
            a.send({ type: "prompt", message: `call faux_save ${JSON.stringify({ title: "Save these?", files })}` });
            return ended.then((r) => JSON.stringify(r.result));
        };
        const settled = a.waitNew((r) => r.type === "agent_settled");
        assert.match(await save(["notes.md", ".git/hooks/pre-commit"]), /refused/);
        await settled;
        assert.ok(!existsSync(join(ctx.ws, "notes.md")));
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && r.title?.startsWith("Save these?"));
        const saved = save(["notes.md", ".pi/notes.md"]);
        const req = await dialog;
        assert.match(req.title, /\+notes\.md/);
        assert.match(req.title, /\+\.pi\/notes\.md/);
        a.send({ type: "extension_ui_response", id: req.id, value: "Save" });
        assert.match(await saved, /saved/);
        for (const path of ["notes.md", ".pi/notes.md"]) assert.equal(readFileSync(join(ctx.ws, path), "utf8"), `${path}\n`);
        await a.close();
    },

    async "denying leaves it unrun; persisting saves a grant that later calls use"(ctx) {
        const a = await attach(ctx);
        const target = `${ctx.outside}-persist`;
        let dialog = a.waitNew((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? ""));
        let done = a.bash(`rerun x|touch ${target}`);
        let req = await dialog;
        await a.deny(req, "not there");
        assert.match(await done, /declined.*not there/);
        assert.ok(!existsSync(target));

        // Without a reason the run stops.
        dialog = a.waitNew((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? ""));
        const settled = a.waitNew((r) => r.type === "agent_settled");
        a.send({ type: "prompt", message: `rerun x|touch ${target}` });
        await a.deny(await dialog, "");
        assert.equal((await settled).aborted, true, "the run stopped");
        assert.ok(!existsSync(target));

        dialog = a.waitNew((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? ""));
        done = a.bash(`rerun x|touch ${target}`);
        req = await dialog;
        // Where it's saved, then which commands it's for: the suggested pattern, made exact here.
        const asked = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "input");
        a.send({ type: "extension_ui_response", id: req.id, value: "Always allow everywhere…" });
        const pattern = await asked;
        assert.equal(pattern.prefill, "touch *");
        a.send({ type: "extension_ui_response", id: pattern.id, value: `touch ${target}` });
        await done;
        assert.ok(existsSync(target));
        const saved = readFileSync(join(ctx.config, "config.toml"), "utf8");
        assert.match(saved, /\[\[sandbox\.commands\]\]/);
        assert.ok(saved.includes(`bash(touch ${target})`), saved);
        assert.match(saved, /runtime = "sandbox"/);
        rmSync(target);
        await a.close();

        // A new session reads the grant: the same command runs widened without asking.
        const b = await attach(ctx);
        const result = await b.bash(`bash touch ${target}`);
        assert.doesNotMatch(result, /Operation not permitted/);
        assert.ok(existsSync(target), "the grant ran it outside the sandbox");
        // Asking up front for what's granted asks nobody: the grant runs it.
        rmSync(target);
        const before = b.records.length;
        const rerun = await b.bash(`rerun x|touch ${target}`);
        assert.match(rerun, /saved per-command entry/);
        assert.ok(existsSync(target));
        assert.ok(!b.records.slice(before).some((r) => QUESTION.test(r.title ?? "")), "not asked");
        assert.ok(!b.records.some((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? "")));
        await b.close();
    },

    // The project's rules would let Git have its local settings: nothing is saved. The command stays allowed for this
    // session, as when saving failed before; pi's own process isn't lifted.
    async "an always answer that can't be saved holds for a command's session, and lifts nothing"(ctx) {
        writeFileSync(join(ctx.ws, ".gitignore"), "!/.piton/*.local.*\n");
        const target = `${ctx.outside}-unsaved`;
        const told = (a) => a.waitNew((r) => r.type === "extension_ui_request" && r.method === "notify" && /Couldn't save/.test(r.message ?? ""), 30000);
        const saved = () => existsSync(join(ctx.ws, ".piton/config.local.toml"));
        const a = await attach(ctx);
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? ""));
        const done = a.bash(`rerun x|touch ${target}`);
        const req = await dialog;
        const asked = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "input");
        a.send({ type: "extension_ui_response", id: req.id, value: "Always allow in this project…" });
        let notice = told(a);
        a.send({ type: "extension_ui_response", id: (await asked).id, value: `touch ${target}` });
        assert.match((await notice).message, /brings it back.*allowed for this session/s);
        await done;
        assert.ok(existsSync(target) && !saved(), "it ran, and nothing is saved");
        rmSync(target);
        const before = a.records.length;
        await a.bash(`rerun x|touch ${target}`);
        assert.ok(existsSync(target), "again, for this session");
        assert.ok(!a.records.slice(before).some((r) => QUESTION.test(r.title ?? "")), "unasked");
        rmSync(target);

        const path = `${ctx.outside}-unlifted`;
        const offered = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && (r.title ?? "").includes(path), 30000);
        const settled = a.waitNew((r) => r.type === "agent_settled", 45000);
        a.send({ type: "prompt", message: `write ${path}` });
        notice = told(a);
        a.send({ type: "extension_ui_response", id: (await offered).id, value: "Always allow in this project" });
        assert.match((await notice).message, /brings it back/);
        await settled;
        assert.ok(!existsSync(path) && !saved(), "still closed");
        await a.close();

        const b = await attach(ctx);
        const next = b.waitNew((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? ""));
        const again = b.bash(`rerun x|touch ${target}`);
        await b.deny(await next, "no");
        await again;
        assert.ok(!existsSync(target), "the next session asks");
        await b.close();
    },

    async "a blocked process that isn't a bash call is offered live and as a sandbox entry"(ctx) {
        // pi's own process writes outside its grants (an extension's tool): the kernel's record carries the session's
        // tag, never a call's, so it's offered live and as the entry that lifts it.
        const a = await attach(ctx);
        const target = `${ctx.outside}-process`;
        const offered = a.waitNew(
            (r) => r.type === "extension_ui_request" && r.method === "select" && /blocked/.test(r.title ?? ""),
            30000,
        );
        a.send({ type: "prompt", message: `write ${target}` });
        const req = await offered;
        // Offered as `"<path>" = "write"` in [sandbox.filesystem]; no answer saves a denial or restarts.
        assert.ok(req.title.includes(`filesystem."${target}" = "write"`), req.title);
        assert.equal(req.options[0], "Choose an answer below");
        for (const option of ["Allow until the end of this turn", "Allow for this session", "Not now"]) {
            assert.ok(req.options.includes(option), req.options.join(", "));
        }
        assert.ok(!req.options.some((o) => o.startsWith("Deny") || /restart/.test(o)), req.options.join(", "));
        // The run ends before an answer: the question is asked again, not lost. Both waits start now: the repeat can
        // arrive in the same chunk as `agent_settled`.
        const settled = a.waitNew((r) => r.type === "agent_settled", 30000).catch(() => {});
        const repeated = a.waitNew(
            (r) => r.type === "extension_ui_request" && r.method === "select" && r.title === req.title && r.id !== req.id,
            45000,
        );
        await settled;
        const again = await repeated;
        // A dialog of pi's takes the notice's place, and gives it back once it's answered.
        const picks = a.waitNew((r) => r.type === "extension_ui_request" && r.title === "Pick one", 30000);
        a.send({ type: "prompt", message: "ask" });
        const pick = await picks;
        const back = a.waitNew((r) => r.type === "extension_ui_request" && r.id === again.id, 30000);
        const answered = a.waitNew((r) => r.type === "agent_settled", 30000);
        a.send({ type: "extension_ui_response", id: pick.id, value: "alpha" });
        await back;
        await answered;
        a.send({ type: "extension_ui_response", id: again.id, value: "Not now" });

        // A second block queued behind a command question is shown once that question is answered.
        const second = `${ctx.outside}-process2`;
        const blocked = a.waitNew((r) => r.type === "extension_ui_request" && QUESTION.test(r.title ?? ""));
        a.send({ type: "prompt", message: `rerun x|touch ${ctx.outside}-rerun2` });
        const command = await blocked;
        a.send({ type: "prompt", message: `write ${second}`, streamingBehavior: "followUp" });
        await sleep(2000);
        assert.ok(
            !a.records.some((r) => r.type === "extension_ui_request" && (r.title ?? "").includes(second)),
            "one question at a time",
        );
        const next = a.waitNew((r) => r.type === "extension_ui_request" && (r.title ?? "").includes(second), 30000);
        await a.deny(command, "not now");
        const shown = await next;
        a.send({ type: "extension_ui_response", id: shown.id, value: "Not now" });
        await a.close();
    },

    async "until the run settles lifts pi's sandbox live, closes it again, and asks again next run"(ctx) {
        const a = await attach(ctx);
        // pi's own process writes the workspace's .git/config: no entry saves it, but pi's sandbox is widened live.
        const config = join(ctx.ws, ".git/config");
        const asked = () =>
            a.waitNew(
                (r) => r.type === "extension_ui_request" && r.method === "select" && (r.title ?? "").includes(".git/config"),
                30000,
            );
        let question = asked();
        let settled = a.waitNew((r) => r.type === "agent_settled", 45000);
        a.send({ type: "prompt", message: `write ${config}` });
        let req = await question;
        assert.ok(!req.options.some((o) => o.startsWith("Always")), "no saved form for Git's files");
        assert.match(req.title, /write and edit tools/, "the risk is named");
        a.send({ type: "extension_ui_response", id: req.id, value: "Allow until the end of this turn" });
        await settled;
        // The tool kept retrying: once the grant was consumed, its write went through, with no restart.
        assert.equal(readFileSync(config, "utf8"), "x");
        const tool = a.records.find((r) => r.type === "tool_execution_end" && r.toolName === "faux_write");
        assert.match(JSON.stringify(tool?.result ?? {}), /written/);
        // Closed after the run settled: the next run's same write is blocked and asked about again.
        rmSync(config);
        question = asked();
        settled = a.waitNew((r) => r.type === "agent_settled", 45000);
        a.send({ type: "prompt", message: `write ${config}` });
        req = await question;
        a.send({ type: "extension_ui_response", id: req.id, value: "Not now" });
        await settled;
        assert.ok(!existsSync(config), "closed again after the first run settled");
        await a.close();
    },

    async "always saves the entry and lifts it now, without a restart"(ctx) {
        const a = await attach(ctx);
        const target = `${ctx.outside}-always`;
        const offered = a.waitNew(
            (r) => r.type === "extension_ui_request" && r.method === "select" && (r.title ?? "").includes(target),
            30000,
        );
        const settled = a.waitNew((r) => r.type === "agent_settled", 45000);
        a.send({ type: "prompt", message: `write ${target}` });
        const req = await offered;
        a.send({ type: "extension_ui_response", id: req.id, value: "Always allow everywhere" });
        await settled;
        assert.ok(existsSync(target), "written in the same run");
        assert.ok(readFileSync(join(ctx.config, "config.toml"), "utf8").includes(`"${target}" = "write"`));
        // The same session, not a restarted one: a later bash call in it gets the saved entry too.
        const ran = await a.bash(`bash echo y >> ${target} && echo appended`);
        assert.match(ran, /appended/);
        assert.ok(!readFileSync(join(ctx.dir, "piton.log"), "utf8").includes("restart"), "no restart");
        await a.close();
    },

    async "code in pi's process asks for a lift, gets it once, and it's released; the floor is refused"(ctx) {
        const a = await attach(ctx);
        const question = a.waitNew(
            (r) => r.type === "extension_ui_request" && r.method === "select" && /Widen pi's sandbox for one action/.test(r.title ?? ""),
            30000,
        );
        const settled = a.waitNew((r) => r.type === "agent_settled", 45000);
        a.send({ type: "prompt", message: `lift ${ctx.outside}-lifted` });
        const req = await question;
        assert.match(req.title, /test write/);
        a.send({ type: "extension_ui_response", id: req.id, value: "Allow once" });
        await settled;
        const tool = a.records.find((r) => r.type === "tool_execution_end" && r.toolName === "faux_lift");
        const text = JSON.stringify(tool?.result ?? {});
        assert.match(text, /\\"outcome\\":\\"done\\"/, text);
        assert.match(text, /\\"after\\":\\"closed\\"/, "released after the action");
        assert.equal(readFileSync(`${ctx.outside}-lifted`, "utf8"), "lifted");
        // A protected file: refused without asking.
        const before = a.records.length;
        const done = a.waitNew((r) => r.type === "agent_settled", 45000);
        a.send({ type: "prompt", message: `lift ${join(ctx.ws, ".pi/settings.json")}` });
        await done;
        const refused = a.records.slice(before).find((r) => r.type === "tool_execution_end" && r.toolName === "faux_lift");
        assert.match(JSON.stringify(refused?.result ?? {}), /refused/);
        // Never asked about the lift. (The tool's check that the path is closed again is itself a block, asked about.)
        assert.ok(
            !a.records
                .slice(before)
                .some((r) => r.type === "extension_ui_request" && /Widen pi's sandbox for one action/.test(r.title ?? "")),
            "never asked",
        );
        await a.close();
    },

    async "the project's folder stays in its place: for a call, an approved command, and a lift"(ctx) {
        const a = await attach(ctx);
        const inPlace = () => assert.ok(existsSync(join(ctx.ws, ".git")) && !existsSync(`${ctx.ws}-moved`), "it's where it was");
        // What's in it is moved, made, and removed as ever.
        const inside = await a.bash("bash mkdir d && echo x > d/f && mv d e && rm -r e && echo worked");
        assert.match(inside, /worked/);
        const move = `mv ${ctx.ws} ${ctx.ws}-moved || echo stayed`;
        assert.match(await a.bash(`bash ${move}`), /stayed/);
        inPlace();
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "select" && QUESTION.test(r.title ?? ""));
        const done = a.bash(`rerun x|touch ${ctx.outside}-rerun; ${move}`);
        a.send({ type: "extension_ui_response", id: (await dialog).id, value: "Allow once" });
        assert.match(await done, /stayed/);
        assert.ok(existsSync(`${ctx.outside}-rerun`), "the command ran with everything else open");
        inPlace();
        // Asked for by code in pi's process, for the folder and for the one above it: refused without a question.
        for (const folder of [ctx.ws, ctx.dir]) {
            const before = a.records.length;
            const settled = a.waitNew((r) => r.type === "agent_settled", 45000);
            a.send({ type: "prompt", message: `lift ${folder}` });
            await settled;
            const records = a.records.slice(before);
            const tool = records.find((r) => r.type === "tool_execution_end" && r.toolName === "faux_lift");
            assert.match(JSON.stringify(tool?.result ?? {}), /refused/);
            assert.ok(!records.some((r) => /Widen pi's sandbox for one action/.test(r.title ?? "")), "never asked");
        }
        inPlace();
        await a.close();
    },

    async "the user's own deny is only logged"(ctx) {
        // A `"deny"` the user wrote: the block is only logged, never asked about or noticed.
        const target = `${ctx.outside}-silenced`;
        // Added to the suite's global config, which keeps its `[tools.permissions] default_mode = "allow"`: without it
        // the permissions extension stops the tool call before it runs, and nothing reaches the sandbox.
        const global = join(ctx.config, "config.toml");
        writeFileSync(global, `${readFileSync(global, "utf8")}\n[sandbox.filesystem]\n"${target}" = "deny"\n`);
        const b = await attach(ctx);
        b.send({ type: "prompt", message: `write ${target}` });
        await b.waitNew((r) => r.type === "agent_settled", 30000).catch(() => {});
        await sleep(2000);
        assert.ok(
            !b.records.some((r) => r.type === "extension_ui_request" && (r.title ?? r.message ?? "").includes(target)),
            "a silenced path is only logged",
        );
        const log = readFileSync(join(ctx.dir, "piton.log"), "utf8");
        assert.ok(
            log.split("\n").some((l) => l.includes(target) && l.includes("your own [sandbox] entry")),
            "the daemon logged it",
        );
        await b.close();
    },
};

await runSuite("blocks.mjs", tests, {
    prepare,
    cleanup(ctx) {
        for (const suffix of [
            "-plain",
            "-asked",
            "-rerun",
            "-rerun2",
            "-persist",
            "-process",
            "-process2",
            "-silenced",
            "-always",
            "-lifted",
            "-lifted.after",
        ]) {
            rmSync(`${ctx.outside}${suffix}`, { force: true });
        }
    },
    needsHost: "sandboxes don't nest and `log` refuses inside one",
});
