// Test-only pi extension: registers a credential-free "faux" provider whose replies are scripted by the prompt text.
//
// Prompt directives (anything else gets a short text reply):
//   "slow <n>"   reply with n words, streamed slowly, so a test can attach mid-stream
//   "tool"       call the built-in bash tool with `sleep 2; echo done`, then answer
//   "bash <cmd>" call the bash tool with <cmd>; "rerun <reason>|<cmd>" with <cmd> and a sandbox rerun;
//                "rerun-host <reason>|<cmd>" with a host rerun
//   "bash-for <seconds> <cmd>" call the bash tool with <cmd> and that timeout
//   "late-report <ms> <directive>" do what <directive> says, with pi's report of its first call held back that long
//   "codemode <script>" call pi's `codemode` tool with <script> (pi must run with `--tools` naming `codemode`)
//   "edit <path>|<old>|<new>" call pi's `edit` tool on <path>, replacing <old> with <new>
//   "write <path>" call the `faux_write` tool: pi's own process writes <path> (a block that isn't a bash call), once a
//                second for up to 10 s while it's refused: macOS may not report a process's first refusals for a
//                few seconds (docs/pi-findings.md)
//   "lift <path>" call the `faux_lift` tool: asks the daemon to widen pi's sandbox for writing <path>, writes it, and
//                releases (piton's `lift`), then checks the write is refused again
//   "flaky"      fail once with a retryable error ("overloaded"), then answer: pi retries the run
//   "ask"        ask a select dialog through the `faux_ask` tool, then answer with the choice; "ask twice" asks two at once, "ask again" a
//                second one after the first closes. It ignores the run's abort signal, as an extension may
//   "call <tool> <json>" call any tool with these arguments; "calls [[<tool>, <args>], …]" several at once. In the
//                arguments, "{cwd}" is the session's folder and "{home}" the user's
//   "again"      what the prompt before it did, once more
//   "form <json>" call the pi package's `ask` tool with <json> (pi must load its extension)
//   "picture"    call the `faux_picture` tool, which returns a 2 MB image (larger than a phone's WebSocket message)
//   "call faux_setup <json>" walk through project setup's forms with GitHub and Linear in memory (what <json> can say
//                is at the tool); its answers, approvals, and files are real
//   "status"     call the `faux_status` tool, which sets a status line and a widget, then clears them on "status clear"
//   "env"        call the `faux_env` tool, which returns the daemon's variables for this pi (token, agent socket, and
//                what the fake fnox set), which of the removed fact variables pi still has, and two relays: sockets
//                that forward each connection to the agent socket from pi's own process (`relay`) and from a child
//                process pi started (`childRelay`), so a test can send requests as either (the daemon checks the
//                connecting process)
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";

import { fauxProvider, fauxAssistantMessage, fauxText, fauxToolCall } from "@earendil-works/pi-ai";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

/** Forwards each connection to `target` from a child process of this one: a process pi started. */
async function childRelay(target: string): Promise<string> {
    const { spawn } = await import("node:child_process");
    const at = path.join(os.tmpdir(), `faux-child-${process.pid}-${Math.random().toString(36).slice(2, 8)}.sock`);
    const script = `const net = require("node:net");
        net.createServer((d) => { const u = net.connect(${JSON.stringify(target)}); d.pipe(u); u.pipe(d);
            d.on("close", () => u.destroy()); u.on("close", () => d.destroy()); d.on("error", () => u.destroy());
            u.on("error", () => d.destroy()); })
          .listen(${JSON.stringify(at)}, () => process.stdout.write("listening\\n"));
        process.stdin.on("end", () => process.exit(0)); process.stdin.resume();`;
    const child = spawn(process.execPath, ["-e", script], { stdio: ["pipe", "pipe", "ignore"] });
    await new Promise<void>((resolve, reject) => {
        child.stdout.once("data", () => resolve());
        child.once("exit", () => reject(new Error("the child relay exited")));
    });
    child.unref();
    process.on("exit", () => child.kill());
    return at;
}

/**
 * Holds back pi's next report that a call started, with what pi writes after it, for `ms`. pi goes on as if it was
 * written, so what the call asks the daemon arrives before the report, as when the daemon reads pi's output late.
 */
function holdNextReport(ms: number): void {
    const stdout = process.stdout as unknown as {
        _write(chunk: string | Buffer, encoding: BufferEncoding | "buffer", done: () => void): void;
        _writev: unknown;
    };
    const { _write: write, _writev: writev } = stdout;
    let held: Buffer[] | undefined;
    const release = () => {
        stdout._write = write;
        stdout._writev = writev;
        write.call(stdout, Buffer.concat(held ?? []), "buffer", () => {});
    };
    // One chunk at a time, so each is looked at.
    stdout._writev = undefined;
    stdout._write = (chunk, encoding, done) => {
        if (!held && !String(chunk).includes('"type":"tool_execution_start"')) return write.call(stdout, chunk, encoding, done);
        if (!held) {
            held = [];
            setTimeout(release, ms);
        }
        held.push(typeof chunk === "string" ? Buffer.from(chunk, encoding as BufferEncoding) : chunk);
        done();
    };
}

/** Forwards each connection to `target` from this process; either side closing closes the other. */
async function relay(target: string): Promise<string> {
    const at = path.join(os.tmpdir(), `faux-relay-${process.pid}-${Math.random().toString(36).slice(2, 8)}.sock`);
    const server = net.createServer((downstream) => {
        const upstream = net.connect(target);
        downstream.pipe(upstream);
        upstream.pipe(downstream);
        downstream.on("close", () => upstream.destroy());
        upstream.on("close", () => downstream.destroy());
        downstream.on("error", () => upstream.destroy());
        upstream.on("error", () => downstream.destroy());
    });
    await new Promise<void>((resolve, reject) => {
        server.once("error", reject);
        server.listen(at, resolve);
    });
    server.unref();
    process.on("exit", () => server.close());
    return at;
}

export default async function (pi: ExtensionAPI) {
    const agentSocket = process.env.PITON_AGENT_SOCKET;
    const relayed = agentSocket ? await relay(agentSocket).catch(() => null) : null;
    const faux = fauxProvider({
        provider: "faux",
        // faux-2 reasons: a session switches to it, and its thinking levels, in the model tests.
        models: [
            { id: "faux-1", name: "Faux 1", contextWindow: 100000, maxTokens: 4096 },
            { id: "faux-2", name: "Faux 2", contextWindow: 100000, maxTokens: 4096, reasoning: true },
        ],
        tokensPerSecond: Number(process.env.PITON_FAUX_TPS ?? 200),
    });

    const flaked = new Set<string>();
    const reply = (context: { messages: Array<{ role: string; content: unknown }> }) => {
        const last = context.messages[context.messages.length - 1];
        if (last?.role === "toolResult") {
            return fauxAssistantMessage(fauxText(`tool finished: ${JSON.stringify(last.content).slice(0, 80)}`));
        }
        let text = directive(context.messages);
        const late = /^late-report (\d+) (.+)$/s.exec(text);
        if (late) {
            holdNextReport(Number(late[1]));
            text = late[2];
        }
        const call = /^call (\S+)(?: (.+))?$/s.exec(text);
        if (call) return callTools([[call[1], JSON.parse(call[2] ?? "{}")]]);
        const calls = /^calls (.+)$/s.exec(text);
        if (calls) return callTools(JSON.parse(calls[1]));
        const slow = /^slow (\d+)/.exec(text);
        if (slow) {
            const words = Array.from({ length: Number(slow[1]) }, (_, i) => `word${i}`).join(" ");
            return fauxAssistantMessage(fauxText(words));
        }
        const bash = /^bash (.+)$/s.exec(text);
        if (bash) {
            return fauxAssistantMessage([fauxToolCall("bash", { command: bash[1] })], { stopReason: "toolUse" });
        }
        const bashFor = /^bash-for (\d+) (.+)$/s.exec(text);
        if (bashFor) {
            const call = { command: bashFor[2], timeout: Number(bashFor[1]) };
            return fauxAssistantMessage([fauxToolCall("bash", call)], { stopReason: "toolUse" });
        }
        const edit = /^edit ([^|]+)\|([^|]*)\|(.*)$/s.exec(text);
        if (edit) {
            const edits = [{ oldText: edit[2], newText: edit[3] }];
            return fauxAssistantMessage([fauxToolCall("edit", { path: edit[1], edits })], { stopReason: "toolUse" });
        }
        const codemode = /^codemode (.+)$/s.exec(text);
        if (codemode) {
            return fauxAssistantMessage([fauxToolCall("codemode", { code: codemode[1] })], { stopReason: "toolUse" });
        }
        const rerun = /^rerun(-host)? ([^|]*)\|(.+)$/s.exec(text);
        if (rerun) {
            const runtime = rerun[1] ? "host" : "sandbox";
            return fauxAssistantMessage(
                [fauxToolCall("bash", { command: rerun[3], rerun: { runtime }, reason: rerun[2] })],
                { stopReason: "toolUse" },
            );
        }
        const form = /^form (.+)$/s.exec(text);
        if (form) {
            return fauxAssistantMessage([fauxToolCall("ask", JSON.parse(form[1]))], { stopReason: "toolUse" });
        }
        const write = /^write (.+)$/.exec(text);
        if (write) {
            return fauxAssistantMessage([fauxToolCall("faux_write", { path: write[1] })], { stopReason: "toolUse" });
        }
        const lifted = /^lift (.+)$/.exec(text);
        if (lifted) {
            return fauxAssistantMessage([fauxToolCall("faux_lift", { path: lifted[1] })], { stopReason: "toolUse" });
        }
        if (text.startsWith("flaky") && !flaked.has(text)) {
            flaked.add(text);
            return fauxAssistantMessage([], { stopReason: "error", errorMessage: "overloaded" });
        }
        if (text.startsWith("tool")) {
            return fauxAssistantMessage([fauxToolCall("bash", { command: "sleep 2; echo done" })], {
                stopReason: "toolUse",
            });
        }
        if (text.startsWith("ask again")) {
            const asks = [fauxToolCall("faux_ask", { question: "First", again: "Second" })];
            return fauxAssistantMessage(asks, { stopReason: "toolUse" });
        }
        if (text.startsWith("ask twice")) {
            const asks = ["First", "Second"].map((question) => fauxToolCall("faux_ask", { question }))
            return fauxAssistantMessage(asks, { stopReason: "toolUse" });
        }
        if (text.startsWith("ask")) {
            return fauxAssistantMessage([fauxToolCall("faux_ask", { question: "Pick one" })], { stopReason: "toolUse" });
        }
        if (text.startsWith("picture")) {
            return fauxAssistantMessage([fauxToolCall("faux_picture", {})], { stopReason: "toolUse" });
        }
        if (text.startsWith("env")) {
            return fauxAssistantMessage([fauxToolCall("faux_env", {})], { stopReason: "toolUse" });
        }
        if (text.startsWith("status")) {
            return fauxAssistantMessage([fauxToolCall("faux_status", { clear: text.includes("clear") })], {
                stopReason: "toolUse",
            });
        }
        return fauxAssistantMessage(fauxText(`echo: ${text}`));
    };

    // Each model call takes the next scripted response; a factory answers every call.
    const refill = () => faux.setResponses(Array.from({ length: 1000 }, () => reply));
    refill();

    pi.registerProvider(faux.provider);
    if (process.env.PITON_FAUX_OVERLAP) {
        for (const [provider, id] of [["fixture", "team/reason"], ["fixture/team", "reason"]] as const) {
            if (provider === "fixture/team") {
                if (process.env.PITON_FAUX_OVERLAP === "short") continue;
                // Simulate an enabled package installed during normal startup after offline discovery.
                if (process.env.PITON_FAUX_OVERLAP === "startup" && !process.argv.includes("--mode")) continue;
            }
            const variant = fauxProvider({
                provider,
                models: [{ id, name: provider, contextWindow: 100000, maxTokens: 4096, reasoning: true }],
            });
            variant.setResponses(Array.from({ length: 10 }, () => reply));
            pi.registerProvider(variant.provider);
        }
    }

    // A slow turn boundary: pi has already taken a queued message from its agent queue when `turn_start` runs, and
    // reports it delivered only at its `message_start` (docs/pi-findings.md, "Editing the queue").
    const turnStartDelay = Number(process.env.PITON_FAUX_TURN_START_MS ?? 0);
    if (turnStartDelay > 0) {
        pi.on("turn_start", async () => {
            await new Promise((resolve) => setTimeout(resolve, turnStartDelay));
        });
    }

    // Each run's first turn held at its end, then a steer handed over, as the queue extension does while a queued steer is
    // edited; `PITON_FAUX_HOLD_ENDS_ON_ABORT` ends the wait when the run is aborted (docs/pi-findings.md, "Editing the
    // queue").
    const hold = Number(process.env.PITON_FAUX_HOLD_TURN_MS ?? 0);
    if (hold > 0) {
        let held = false;
        pi.on("agent_start", () => {
            held = false;
        });
        pi.on("turn_end", async (_event, ctx) => {
            if (held) return;
            held = true;
            ctx.ui.notify("held");
            await new Promise<void>((resolve) => {
                const timer = setTimeout(resolve, hold);
                if (!process.env.PITON_FAUX_HOLD_ENDS_ON_ABORT) return;
                ctx.signal?.addEventListener("abort", () => {
                    clearTimeout(timer);
                    resolve();
                });
            });
            if (!ctx.signal?.aborted) pi.sendUserMessage("edited steer", { deliverAs: "steer" });
        });
    }

    // A custom message sent as a steer when each run's first turn ends, as the queue extension hands over other agents'
    // messages between turns, with what the handler can tell of the run (docs/pi-findings.md, "Custom messages").
    if (process.env.PITON_FAUX_CUSTOM_STEER) {
        let sent = false;
        pi.on("agent_start", () => {
            sent = false;
        });
        pi.on("turn_end", async (event, ctx) => {
            const { stopReason } = event.message as { stopReason?: string };
            ctx.ui.notify(`turn_end ${JSON.stringify({ stopReason, aborted: ctx.signal?.aborted ?? null })}`);
            if (sent) return;
            sent = true;
            // pi waits for the handler, however long it takes.
            await new Promise((resolve) => setTimeout(resolve, 300));
            pi.sendMessage(
                { customType: "faux-steer", content: "from an extension", display: true, details: {} },
                { deliverAs: "steer", triggerTurn: true },
            );
        });
    }

    pi.registerTool({
        name: "faux_ask",
        label: "Faux ask",
        description: "Ask the user to pick an option (test tool).",
        parameters: {
            type: "object",
            properties: { question: { type: "string" }, again: { type: "string" } },
            required: ["question"],
        },
        async execute(_id, params, _signal, _onUpdate, ctx) {
            let choice = await ctx.ui.select(String(params.question), ["alpha", "beta"]);
            if (params.again) choice = await ctx.ui.select(String(params.again), ["alpha", "beta"]);
            return { content: [{ type: "text", text: `picked ${choice ?? "nothing"}` }], details: {} };
        },
    });

    pi.registerTool({
        name: "faux_dialog",
        label: "Faux dialog",
        description: "Ask with any of pi's dialogs: select, confirm, input, editor (test tool).",
        parameters: {
            type: "object",
            properties: {
                method: { type: "string", enum: ["select", "confirm", "input", "editor"] },
                title: { type: "string" },
                options: { type: "array", items: { type: "string" } },
                message: { type: "string" },
                placeholder: { type: "string" },
                prefill: { type: "string" },
            },
            required: ["method", "title"],
        },
        async execute(_id, params, signal, _onUpdate, ctx) {
            const { method, title, options, message, placeholder, prefill } = params as Record<string, never>;
            const ask = {
                select: () => ctx.ui.select(title, options ?? [], { signal }),
                confirm: () => ctx.ui.confirm(title, message ?? "", { signal }),
                input: () => ctx.ui.input(title, placeholder, { signal }),
                editor: () => ctx.ui.editor(title, prefill),
            }[method as "select" | "confirm" | "input" | "editor"];
            const answer = await ask();
            return { content: [{ type: "text", text: `answered ${JSON.stringify(answer ?? null)}` }], details: {} };
        },
    });

    // Not a `faux_*` name: no permission rule of the dev instance allows it, so its call is asked about.
    pi.registerTool({
        name: "deploy_preview",
        label: "Deploy preview",
        description: "Deploy nothing (test tool).",
        parameters: { type: "object", properties: {}, additionalProperties: true },
        async execute() {
            return { content: [{ type: "text", text: "nothing was deployed" }], details: {} };
        },
    });

    pi.registerTool({
        name: "faux_status",
        label: "Faux status",
        description: "Set or clear a status line and a widget (test tool).",
        parameters: { type: "object", properties: { clear: { type: "boolean" } } },
        async execute(_id, params, _signal, _onUpdate, ctx) {
            const clear = Boolean(params.clear);
            ctx.ui.setStatus("faux", clear ? undefined : "busy");
            ctx.ui.setWidget("faux", clear ? undefined : ["line one", "line two"]);
            return { content: [{ type: "text", text: clear ? "cleared" : "set" }], details: {} };
        },
    });

    pi.registerTool({
        name: "faux_env",
        label: "Faux env",
        description: "Return the daemon's variables for this pi (test tool).",
        parameters: { type: "object", properties: {} },
        async execute() {
            const removed = ["PITON_RUNTIME", "PITON_TRUST", "PITON_PROTECTED", "PITON_CONFIG_HOME"];
            const env = {
                token: process.env.PITON_AGENT_TOKEN ?? null,
                socket: process.env.PITON_AGENT_SOCKET ?? null,
                relay: relayed,
                childRelay: agentSocket ? await childRelay(agentSocket).catch(() => null) : null,
                factVariables: removed.filter((name) => process.env[name] !== undefined),
                fnox: process.env.FAKE_FNOX ?? null,
                githubToken: process.env.GITHUB_TOKEN ?? null,
                fnoxProfile: process.env.FNOX_PROFILE ?? null,
                workspaceMarker: process.env.PITON_WORKSPACE_MARKER ?? null,
            };
            return { content: [{ type: "text", text: JSON.stringify(env) }], details: env };
        },
    });

    pi.registerTool({
        name: "faux_write",
        label: "Faux write",
        description: "Write a file from pi's own process (test tool).",
        parameters: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
        async execute(_id, params) {
            const fs = await import("node:fs");
            let failure: unknown;
            for (let attempt = 0; attempt < 10; attempt++) {
                if (attempt > 0) await new Promise((resolve) => setTimeout(resolve, 1000));
                try {
                    fs.writeFileSync(String(params.path), "x");
                    return { content: [{ type: "text", text: "written" }], details: {} };
                } catch (error) {
                    failure = error;
                }
            }
            return { content: [{ type: "text", text: String(failure) }], details: {} };
        },
    });

    pi.registerTool({
        name: "faux_lift",
        label: "Faux lift",
        description: "Write a file through an explicit lift of pi's sandbox (test tool).",
        parameters: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
        async execute(_id, params) {
            const fs = await import("node:fs");
            // Piton's pi package, loaded from the same checkout in the e2e setup (its path comes from the daemon's
            // test configuration).
            const lib = process.env.PITON_FAUX_LIFT_LIB;
            if (!lib) return { content: [{ type: "text", text: "no lift library" }], details: {} };
            const { lift } = await import(lib);
            // `<folder>::<file>`: the folder is asked for, the file written.
            const [asked, target = asked] = String(params.path).split("::");
            let wrote = "";
            const outcome = await lift([{ kind: "write", path: asked }], "test write", async () => {
                try {
                    fs.writeFileSync(target, "lifted");
                    wrote = "written";
                } catch (error) {
                    wrote = String(error);
                }
            });
            let after = "open";
            try {
                fs.writeFileSync(`${target}.after`, "x");
            } catch {
                after = "closed";
            }
            const text = JSON.stringify({ outcome: outcome.kind, wrote, after });
            return { content: [{ type: "text", text }], details: {} };
        },
    });

    pi.registerTool({
        name: "faux_save",
        label: "Faux save",
        description: "Save several files with one approval (test tool).",
        parameters: {
            type: "object",
            properties: {
                title: { type: "string" },
                reason: { type: "string" },
                files: {
                    type: "array",
                    items: {
                        type: "object",
                        properties: { path: { type: "string" }, content: { type: "string" } },
                        required: ["path", "content"],
                    },
                },
            },
            required: ["title", "files"],
        },
        async execute(_id, params, signal, _onUpdate, ctx) {
            const { title, reason, files } = params as {
                title: string;
                reason?: string;
                files: { path: string; content: string }[];
            };
            // Piton's pi package of this checkout.
            const lib = new URL("../../../pi/extensions/__lib/", import.meta.url);
            const { channel } = await import(new URL("agent.ts", lib).pathname);
            const { requestSave } = await import(new URL("save.ts", lib).pathname);
            const outcome = await requestSave(
                channel(),
                {
                    title,
                    asker: { kind: "extension", reason },
                    files: files.map((file) => ({ ...file, path: path.resolve(ctx.cwd, file.path) })),
                },
                signal,
            );
            return { content: [{ type: "text", text: JSON.stringify(outcome) }], details: {} };
        },
    });

    // Project setup as a session runs it, over the trackers of the pi package's tests: nothing leaves this Mac. They last
    // as long as the session, so `again` finds what the first run made.
    let trackers: any;
    pi.registerTool({
        name: "faux_setup",
        label: "Faux setup",
        description: "Run guided project setup against trackers in memory (test tool).",
        parameters: {
            type: "object",
            properties: {
                // The connected servers; one that's missing is asked about, and is there after that.
                servers: { type: "array", items: { type: "string", enum: ["github", "linear"] } },
                // GitHub's labels to start with: by name, with how many items carry each.
                labels: { type: "object", additionalProperties: { type: "number" } },
                // Projects that are there, by title: statuses, priorities, items.
                projects: { type: "object", additionalProperties: true },
                // Linear issue statuses that are there besides its defaults: name and type.
                statuses: { type: "object", additionalProperties: { type: "string" } },
                // How many views each Project has.
                views: { type: "number" },
                // A GitHub that never changes anything: applying fails, once.
                fails: { type: "boolean" },
            },
            required: ["servers"],
        },
        async execute(_id, params, signal, _onUpdate, ctx) {
            const { servers, labels, projects, statuses, views, fails } = params as Record<string, any>;
            const at = (file: string) => new URL(`../../../pi/${file}`, import.meta.url).pathname;
            const { channel } = await import(at("extensions/__lib/agent.ts"));
            const { requestApproval } = await import(at("extensions/__lib/approval.ts"));
            const { askForm } = await import(at("extensions/__lib/form.ts"));
            const { requestSave } = await import(at("extensions/__lib/save.ts"));
            const { inspectProjectSetup } = await import(at("workflows/extensions/project-setup/index.ts"));
            const { describeOutcome, runGuidedSetup } = await import(at("workflows/extensions/project-setup/guided/index.ts"));
            const { catalogFor, FakeTrackers } = await import(at("tests/fake-trackers.ts"));
            if (!trackers) {
                trackers = new FakeTrackers();
                for (const [name, usage] of Object.entries(labels ?? {})) trackers.githubLabels.add(name, { usage });
                for (const [title, project] of Object.entries(projects ?? {})) trackers.addProject(title, project);
                for (const [name, type] of Object.entries(statuses ?? {}))
                    trackers.linear.issues.push({ id: `s-${name}`, name, type, color: "#95a2b3", position: 9 });
                if (views) trackers.github.initialViewCount = views;
                trackers.githubLabels.failNextWrite = Boolean(fails);
            }
            const keys: Record<string, string> = { github: "GITHUB_PERSONAL_ACCESS_TOKEN", linear: "LINEAR_API_KEY" };
            const session = channel();
            let connected: { name: string; provider: "github" | "linear"; credentialEnv: string }[] = servers.map(
                (provider: "github" | "linear") => ({ name: provider, provider, credentialEnv: keys[provider] }),
            );
            const host = {
                cwd: ctx.cwd,
                trusted: true,
                env: new Proxy({}, { get: () => "in memory" }),
                signal,
                fetch: trackers.fetch,
                inspect: async () => {
                    const snapshot = await inspectProjectSetup(ctx.cwd, true);
                    const candidate = { owner: "acme", repo: "example", remotes: ["origin"] };
                    return {
                        ...snapshot,
                        repositoryIdentity: { githubCandidates: [candidate] },
                        mcp: { effectiveServers: connected, untrustedServers: [] },
                    };
                },
                catalog: () => catalogFor(connected),
                form: (form: unknown) => askForm(session, "run", form, signal),
                approve: (request: unknown) => requestApproval(session, request, signal),
                save: (request: unknown) => requestSave(session, request, signal),
            };
            let outcome = await runGuidedSetup(host);
            if (outcome.state === "reloading") {
                // A real session reloads here, which would connect to the real server.
                const providers = (["github", "linear"] as const).filter((provider) => !servers.includes(provider));
                connected = [...connected, ...providers.map((provider) => ({ name: provider, provider, credentialEnv: keys[provider] }))];
                outcome = await runGuidedSetup(host);
            }
            return { content: [{ type: "text", text: describeOutcome(outcome) }], details: outcome };
        },
    });

    pi.registerTool({
        name: "faux_picture",
        label: "Faux picture",
        description: "Return a large image (test tool).",
        parameters: { type: "object", properties: {} },
        async execute() {
            const data = Buffer.alloc(1536 * 1024, 7).toString("base64");
            return {
                content: [
                    { type: "text", text: "a picture" },
                    { type: "image", mimeType: "image/png", data },
                ],
                details: {},
            };
        },
    });

    // The scripted model is free. With `PITON_FAUX_PRICES` each response costs something, in pi's event and in its file.
    if (process.env.PITON_FAUX_PRICES) {
        pi.on("message_end", (event) => {
            if (event.message.role === "assistant") event.message.usage.cost.total = event.message.usage.totalTokens / 1000;
        });
    }
    const spent = (input: number) => ({
        input, output: 7, cacheRead: 5, cacheWrite: 3, totalTokens: input + 15,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0.5 },
    });

    pi.registerTool({
        name: "faux_spend",
        label: "Faux spend",
        description: "Use tokens of some model by itself, as a tool can (test tool).",
        parameters: { type: "object", properties: {} },
        async execute() {
            return { content: [{ type: "text", text: "spent" }], details: {}, usage: spent(100) };
        },
    });

    // Usage outside any response, as cache warming records it.
    pi.registerCommand("faux-usage", {
        description: "faux",
        handler: async () => pi.appendUsage({ kind: "faux", provider: "faux", model: "faux-warm", usage: spent(200) }),
    });

    // Switches pi to another file from inside, as an extension can: no client asked for it, so the daemon isn't told.
    pi.registerCommand("faux-switch", {
        description: "faux",
        handler: async (args, ctx) => {
            await ctx.switchSession(args.trim());
        },
    });

    // The daemon's command for an MCP server, where the pi package's extension isn't loaded to have the real one (it is
    // in a dev instance's sessions, and two commands of one name answer to neither): shows what it got in a dialog it
    // doesn't wait for; `reconnect` waits for its answer, as most commands do.
    pi.on("session_start", () => {
        if (pi.getCommands().some((command) => command.name === "piton-mcp")) return;
        pi.registerCommand("piton-mcp", {
            description: "faux",
            handler: async (args, ctx) => {
                const answer = ctx.ui.input(`Waiting: ${args}\nhttps://example.invalid/start`);
                if (args.startsWith("reconnect")) await answer;
            },
        });
    });
}

/** What the last prompt asks for; "again" is the prompt before it. */
function directive(messages: Array<{ role: string; content: unknown }>): string {
    // A chat's message begins with its stamp (`pi/extensions/chat/stamp.ts`), when the pi package is loaded.
    const typed = (text: string) => text.replace(/^\[\d{4}-\d{2}-\d{2} [^\]\n]*\]\n/, "");
    const prompts = messages.filter((m) => m.role === "user").map((m) => typed(textOf(m.content)));
    return prompts.findLast((text) => text.trim() !== "again") ?? "";
}

/** Calls `calls` in one message: pi runs them side by side. */
function callTools(calls: Array<[string, unknown]>) {
    const placed = (value: unknown): unknown => {
        if (typeof value === "string") return value.replaceAll("{cwd}", process.cwd()).replaceAll("{home}", os.homedir());
        if (Array.isArray(value)) return value.map(placed);
        if (value && typeof value === "object") {
            return Object.fromEntries(Object.entries(value).map(([key, inner]) => [key, placed(inner)]));
        }
        return value;
    };
    return fauxAssistantMessage(
        calls.map(([tool, args]) => fauxToolCall(tool, placed(args) as Record<string, never>)),
        { stopReason: "toolUse" },
    );
}

function textOf(content: unknown): string {
    if (typeof content === "string") return content;
    if (Array.isArray(content)) {
        return content
            .filter((b): b is { type: "text"; text: string } => b?.type === "text")
            .map((b) => b.text)
            .join("");
    }
    return "";
}
