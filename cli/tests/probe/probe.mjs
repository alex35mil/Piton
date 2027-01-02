// Probes pi RPC behavior that piton's contract relies on. Usage (in cli/): node tests/probe/probe.mjs <scenario>
// Runs real `pi --mode rpc` with the faux extension in a scratch workspace and agent dir.
import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync, readdirSync, readFileSync, existsSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "../..");
const ext = join(root, "tests/fixtures/faux-extension.ts");

export function scratch() {
    const dir = mkdtempSync(join(tmpdir(), "piton-probe-"));
    const ws = join(dir, "ws");
    const agent = join(dir, "agent");
    mkdirSync(ws);
    mkdirSync(agent);
    return { dir, ws, agent };
}

export function startPi({ ws, agent }, args = [], env = {}) {
    const child = spawn("pi", ["--mode", "rpc", "-e", ext, "--model", "faux/faux-1", ...args], {
        cwd: ws,
        env: { ...process.env, PI_CODING_AGENT_DIR: agent, ...env },
        stdio: ["pipe", "pipe", "pipe"],
    });
    const records = [];
    const waiters = [];
    let buf = Buffer.alloc(0);
    child.stdout.on("data", (chunk) => {
        buf = Buffer.concat([buf, chunk]);
        let nl;
        while ((nl = buf.indexOf(10)) >= 0) {
            const line = buf.subarray(0, nl).toString("utf8");
            buf = buf.subarray(nl + 1);
            if (!line.trim()) continue;
            const rec = JSON.parse(line);
            rec.__t = Date.now();
            records.push(rec);
            for (const w of [...waiters]) if (w.pred(rec)) { waiters.splice(waiters.indexOf(w), 1); w.resolve(rec); }
        }
    });
    let stderr = "";
    child.stderr.on("data", (c) => (stderr += c));
    const exited = new Promise((r) => child.on("exit", (code, signal) => r({ code, signal })));
    let n = 0;
    return {
        child,
        records,
        exited,
        stderr: () => stderr,
        send(cmd) {
            const id = cmd.id ?? `c${++n}`;
            child.stdin.write(JSON.stringify({ ...cmd, id }) + "\n");
            return id;
        },
        raw(obj) {
            child.stdin.write(JSON.stringify(obj) + "\n");
        },
        wait(pred, ms = 15000) {
            const hit = records.find(pred);
            if (hit) return Promise.resolve(hit);
            return new Promise((res, rej) => {
                // A timer left running would keep the finished probe alive until it fires.
                const timer = setTimeout(() => {
                    waiters.splice(waiters.indexOf(w), 1);
                    rej(new Error("timeout waiting; last: " + JSON.stringify(records.slice(-3).map(short))));
                }, ms);
                const w = {
                    pred,
                    resolve: (rec) => {
                        clearTimeout(timer);
                        res(rec);
                    },
                };
                waiters.push(w);
            });
        },
        async call(cmd) {
            const id = this.send(cmd);
            return this.wait((r) => r.type === "response" && r.id === id);
        },
        close() {
            child.stdin.end();
            return exited;
        },
    };
}

export const short = (r) => {
    const o = { type: r.type };
    if (r.command) o.command = r.command;
    if (r.id) o.id = r.id;
    if (r.message?.role) o.role = r.message.role;
    if (r.assistantMessageEvent) o.ev = r.assistantMessageEvent.type;
    if (r.method) o.method = r.method;
    if (r.toolName) o.tool = r.toolName;
    return o;
};

export function sessionFiles(agent) {
    const out = [];
    const walk = (d) => {
        if (!existsSync(d)) return;
        for (const e of readdirSync(d)) {
            const p = join(d, e);
            if (statSync(p).isDirectory()) walk(p);
            else if (p.endsWith(".jsonl")) out.push(p);
        }
    };
    walk(join(agent, "sessions"));
    return out;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.log(...a);

const scenarios = {
    // When is the session file created? Does get_state report it before any message?
    async "session-file"() {
        const s = scratch();
        const pi = startPi(s);
        const st = await pi.call({ type: "get_state" });
        log("state before prompt:", JSON.stringify({ sessionFile: st.data.sessionFile, sessionId: st.data.sessionId, messageCount: st.data.messageCount }));
        log("file exists before prompt:", existsSync(st.data.sessionFile), sessionFiles(s.agent));
        pi.send({ type: "prompt", message: "hi" });
        await pi.wait((r) => r.type === "agent_settled");
        log("file exists after prompt:", existsSync(st.data.sessionFile), sessionFiles(s.agent));
        const st2 = await pi.call({ type: "get_state" });
        log("messageCount after:", st2.data.messageCount);
        await pi.close();
    },

    // Do user messages produce message_start/end events? Order of response vs events?
    async "events"() {
        const s = scratch();
        const pi = startPi(s);
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "hi" });
        await pi.wait((r) => r.type === "agent_settled");
        log(pi.records.map(short).map((x) => JSON.stringify(x)).join("\n"));
        await pi.close();
    },

    // Resume a saved session with --session, and --session-id on an empty session.
    async "resume"() {
        const s = scratch();
        let pi = startPi(s);
        const st = await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "remember me" });
        await pi.wait((r) => r.type === "agent_settled");
        await pi.close();
        pi = startPi(s, ["--session", st.data.sessionFile]);
        const st2 = await pi.call({ type: "get_state" });
        const ent = await pi.call({ type: "get_entries" });
        log("resumed same file:", st2.data.sessionFile === st.data.sessionFile, "id same:", st2.data.sessionId === st.data.sessionId, "messages:", st2.data.messageCount, "entries:", ent.data.entries?.length);
        await pi.close();
        pi = startPi(s, ["--session-id", "fixed-id-123"]);
        const st3 = await pi.call({ type: "get_state" });
        log("--session-id state:", JSON.stringify({ id: st3.data.sessionId, file: st3.data.sessionFile }));
        await pi.close();
    },

    // Dialog with and without a client answer; what a late answer does.
    async "dialog"() {
        const s = scratch();
        const pi = startPi(s);
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "ask" });
        const req = await pi.wait((r) => r.type === "extension_ui_request" && r.method === "select");
        log("dialog request:", JSON.stringify({ id: req.id, title: req.title, options: req.options, timeout: req.timeout }));
        const st = await pi.call({ type: "get_state" });
        log("state while waiting:", JSON.stringify({ isStreaming: st.data.isStreaming }));
        pi.raw({ type: "extension_ui_response", id: req.id, value: "beta" });
        pi.raw({ type: "extension_ui_response", id: req.id, value: "alpha" });
        await pi.wait((r) => r.type === "agent_settled");
        const after = pi.records.filter((r) => r.__t >= req.__t).map(short);
        log("after answer:", JSON.stringify(after));
        const errs = pi.records.filter((r) => r.type === "response" && r.success === false);
        log("error responses:", JSON.stringify(errs));
        const last = await pi.call({ type: "get_last_assistant_text" });
        log("last text:", JSON.stringify(last.data));
        await pi.close();
    },

    // Tool execution events and get_entries while a tool runs.
    async "tool"() {
        const s = scratch();
        const pi = startPi(s);
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "tool" });
        await pi.wait((r) => r.type === "tool_execution_start");
        const st = await pi.call({ type: "get_state" });
        const ent = await pi.call({ type: "get_entries" });
        log("during tool: isStreaming", st.data.isStreaming, "entry types:", JSON.stringify(ent.data.entries.map((e) => e.type + ":" + (e.message?.role ?? ""))));
        await pi.wait((r) => r.type === "agent_settled");
        log(JSON.stringify(pi.records.filter((r) => r.type.startsWith("tool_")).map((r) => ({ type: r.type, id: r.toolCallId, keys: Object.keys(r) }))));
        await pi.close();
    },

    // Streaming state: get_state/get_entries mid-message; steer and follow-up while streaming.
    async "streaming"() {
        const s = scratch();
        const pi = startPi(s, [], { PITON_FAUX_TPS: "20" });
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "slow 40" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta");
        const st = await pi.call({ type: "get_state" });
        const ent = await pi.call({ type: "get_entries" });
        log("mid-stream: isStreaming", st.data.isStreaming, "messageCount", st.data.messageCount, "entries roles:", JSON.stringify(ent.data.entries.map((e) => e.message?.role ?? e.type)));
        const fu = await pi.call({ type: "prompt", message: "after that", streamingBehavior: "followUp" });
        log("prompt while streaming:", JSON.stringify(fu));
        await pi.wait((r) => r.type === "queue_update");
        log("queue_update:", JSON.stringify(pi.records.find((r) => r.type === "queue_update")));
        await pi.wait((r) => r.type === "agent_settled", 30000);
        await pi.close();
    },

    // Prompts sent back to back: does pi refuse a plain prompt while a run starts? What timestamps do queued
    // follow-ups get?
    async "queued"() {
        const s = scratch();
        const pi = startPi(s, [], { PITON_FAUX_TPS: "40" });
        await pi.call({ type: "get_state" });
        const first = pi.send({ type: "prompt", message: "slow 10" });
        const plain = pi.send({ type: "prompt", message: "plain" });
        const second = pi.send({ type: "prompt", message: "second", streamingBehavior: "followUp" });
        const third = pi.send({ type: "prompt", message: "third", streamingBehavior: "followUp" });
        await pi.wait((r) => r.type === "agent_settled", 30000);
        // Once idle, a prompt with streamingBehavior starts a run (the behavior applies only during one).
        const idle = pi.send({ type: "prompt", message: "idle", streamingBehavior: "followUp" });
        await pi.wait((r) => r.type === "agent_settled" && pi.records.filter((x) => x.type === "agent_settled").length === 2);
        for (const [name, id] of Object.entries({ first, plain, second, third, idle })) {
            const r = pi.records.find((x) => x.type === "response" && x.id === id);
            log(name, "->", JSON.stringify({ success: r.success, data: r.data, error: r.error }));
        }
        const users = pi.records.filter((r) => r.type === "message_end" && r.message.role === "user");
        log("user messages:", JSON.stringify(users.map((r) => [r.message.content[0].text, r.message.timestamp])));
        await pi.close();
    },

    // How a queued message is delivered (#581): the order of queue_update and the user message's events for a steer, a
    // follow-up, and one with an image; what clear_queue emits; and a retried run's agent_start/agent_end/agent_settled.
    async "delivery"() {
        const s = scratch();
        const pi = startPi(s, [], { PITON_FAUX_TPS: "20" });
        await pi.call({ type: "get_state" });
        const settled = (n) => pi.wait((r) => r.type === "agent_settled" && pi.records.filter((x) => x.type === "agent_settled").length === n, 60000);
        const order = (from) =>
            pi.records
                .slice(from)
                .filter((r) => ["queue_update", "message_start", "message_end", "agent_start", "agent_end", "agent_settled", "auto_retry_start", "auto_retry_end"].includes(r.type))
                .map((r) => {
                    const o = short(r);
                    if (r.type === "queue_update") Object.assign(o, { steering: r.steering, followUp: r.followUp });
                    if (r.message?.role === "user") o.text = JSON.stringify(r.message.content).slice(0, 160);
                    if (r.message?.role === "assistant") o.stop = r.message.stopReason;
                    if (r.type === "agent_settled") o.aborted = r.aborted;
                    if (r.type === "agent_end") o.willRetry = r.willRetry;
                    return JSON.stringify(o);
                })
                .join("\n");
        // 1x1 PNG.
        const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

        let from = pi.records.length;
        pi.send({ type: "prompt", message: "slow 30" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta");
        await pi.call({ type: "prompt", message: "steer me", streamingBehavior: "steer" });
        await pi.call({ type: "prompt", message: "follow me", streamingBehavior: "followUp" });
        await pi.call({ type: "prompt", message: "with image", streamingBehavior: "followUp", images: [{ type: "image", data: png, mimeType: "image/png" }] });
        await settled(1);
        log("--- steer, follow-up, image:\n" + order(from));

        from = pi.records.length;
        pi.send({ type: "prompt", message: "slow 30" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "prompt", message: "cleared", streamingBehavior: "followUp" });
        const cleared = await pi.call({ type: "clear_queue" });
        await settled(2);
        log("--- clear_queue:", JSON.stringify(cleared.data) + "\n" + order(from));

        from = pi.records.length;
        pi.send({ type: "prompt", message: "flaky" });
        await settled(3);
        log("--- retry:\n" + order(from));
        await pi.close();
    },

    // Editing the queue over RPC (#586): clear_queue and send again, mid-stream and while pi takes a message. The faux
    // extension's slow `turn_start` holds the turn boundary open: pi has taken the queued message from its agent
    // queue (after `turn_end`) but still lists it until the message starts.
    async "edit-queue"() {
        const s = scratch();
        const pi = startPi(s, [], { PITON_FAUX_TPS: "20", PITON_FAUX_TURN_START_MS: "1500" });
        await pi.call({ type: "get_state" });
        let runs = 0;
        const settled = () => {
            runs += 1;
            const n = runs;
            return pi.wait((r) => r.type === "agent_settled" && pi.records.filter((x) => x.type === "agent_settled").length === n, 60000);
        };
        const order = (from) =>
            pi.records
                .slice(from)
                .filter((r) => ["response", "queue_update", "message_start", "turn_start", "turn_end", "agent_end"].includes(r.type))
                .filter((r) => r.type !== "message_start" || r.message.role === "user")
                .map((r) => {
                    const o = short(r);
                    if (r.type === "response") Object.assign(o, { data: r.data });
                    if (r.type === "queue_update") Object.assign(o, { steering: r.steering, followUp: r.followUp });
                    if (r.message?.role === "user") o.text = r.message.content[0]?.text;
                    return JSON.stringify(o);
                })
                .join("\n");

        // Mid-stream: the queue_update for a queued prompt comes before its response; clear and send again.
        let from = pi.records.length;
        pi.send({ type: "prompt", message: "slow 40" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "prompt", message: "s1", streamingBehavior: "steer" });
        await pi.call({ type: "prompt", message: "f1", streamingBehavior: "followUp" });
        await pi.call({ type: "prompt", message: "f2", streamingBehavior: "followUp" });
        await pi.call({ type: "clear_queue" });
        await pi.call({ type: "prompt", message: "s1 edited", streamingBehavior: "steer" });
        await pi.call({ type: "prompt", message: "f2", streamingBehavior: "followUp" });
        await settled();
        log("--- mid-stream edit of s1, removal of f1:\n" + order(from));

        // A steer pi took at the boundary: clear_queue after turn_end, before the message starts.
        from = pi.records.length;
        pi.send({ type: "prompt", message: "slow 10" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "prompt", message: "taken steer", streamingBehavior: "steer" });
        await pi.wait((r) => r.type === "turn_end" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "clear_queue" });
        await settled();
        log("--- clear_queue while pi takes a steer:\n" + order(from));

        // A follow-up pi took when the run would stop.
        from = pi.records.length;
        pi.send({ type: "prompt", message: "slow 10" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "prompt", message: "taken follow-up", streamingBehavior: "followUp" });
        await pi.wait((r) => r.type === "turn_end" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "clear_queue" });
        await settled();
        log("--- clear_queue while pi takes a follow-up:\n" + order(from));
        await pi.close();
    },

    // Compaction: its events, and get_entries after it.
    async "compaction"() {
        const s = scratch();
        // Keep almost nothing, so three short exchanges are enough to compact.
        writeFileSync(join(s.agent, "settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 1 } }));
        const pi = startPi(s);
        await pi.call({ type: "get_state" });
        for (const m of ["one", "two", "three"]) {
            pi.send({ type: "prompt", message: m });
            await pi.wait((r) => r.type === "agent_settled" && !r.__seen && (r.__seen = true));
        }
        const from = pi.records.length;
        const res = await pi.call({ type: "compact" });
        log("compact response:", JSON.stringify({ success: res.success, error: res.error, keys: Object.keys(res.data ?? {}) }));
        log("events:", JSON.stringify(pi.records.slice(from).filter((r) => r.type !== "response").map((r) => ({ type: r.type, keys: Object.keys(r).filter((k) => k !== "__t") }))));
        const end = pi.records.slice(from).find((r) => r.type === "compaction_end");
        log("compaction_end:", JSON.stringify({ aborted: end?.aborted, error: end?.errorMessage, result: end?.result && Object.keys(end.result) }));
        const ent = await pi.call({ type: "get_entries" });
        log("entries after:", JSON.stringify(ent.data.entries.map((e) => e.type + (e.message ? ":" + e.message.role : ""))));
        await pi.close();
    },

    // Which records carry usage, by kind of run, and that they add up to get_session_stats; also what a killed pi's file has
    // of a run it had reported a response of.
    async "usage"() {
        const s = scratch();
        writeFileSync(join(s.agent, "settings.json"), JSON.stringify({ compaction: { keepRecentTokens: 1 } }));
        const env = { PITON_FAUX_PRICES: "1", PITON_FAUX_TPS: "100" };
        let pi = startPi(s, [], env);
        const usageOf = (r) => r.message?.usage ?? r.result?.usage ?? r.entry?.usage;
        const total = (usages) => {
            const sum = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cost: 0 };
            for (const u of usages) for (const key of Object.keys(sum)) sum[key] += key === "cost" ? u.cost.total : u[key];
            return { ...sum, cost: Number(sum.cost.toFixed(6)) };
        };
        const reported = [];
        const compare = async (what, from) => {
            const kinds = pi.records.slice(from).filter((r) => ["message_end", "compaction_end", "entry_appended"].includes(r.type) && usageOf(r));
            reported.push(...kinds.map(usageOf));
            const { data } = await pi.call({ type: "get_session_stats" });
            const { total: _, ...tokens } = data.tokens;
            const same = JSON.stringify(total(reported)) === JSON.stringify({ ...tokens, cost: Number(data.cost.toFixed(6)) });
            const names = kinds.map((r) => [r.type, r.message?.role ?? r.entry?.type, r.message?.stopReason, r.message?.thinkingLevel].filter(Boolean).join(":"));
            log(`${what}: same as pi's total: ${same};`, names.join(" "));
        };
        const run = async (message, during) => {
            const from = pi.records.length;
            pi.send({ type: "prompt", message });
            await during?.(from);
            await pi.wait((r) => r.type === "agent_settled" && pi.records.indexOf(r) >= from);
            await compare(message, from);
        };
        const text = (from) => pi.wait((r) => r.assistantMessageEvent?.type === "text_delta" && pi.records.indexOf(r) >= from);
        await pi.call({ type: "get_state" });
        await run("hi");
        await run("bash echo one");
        await run("call faux_spend {}");
        await run("flaky");
        await run("slow 200", async (from) => {
            await text(from);
            await pi.call({ type: "abort" });
        });
        await pi.call({ type: "set_model", provider: "faux", modelId: "faux-2" });
        await pi.call({ type: "set_thinking_level", level: "high" });
        await run("on another model");
        for (const [what, command] of [["compact", { type: "compact" }], ["usage entry", { type: "prompt", message: "/faux-usage" }]]) {
            const from = pi.records.length;
            await pi.call(command);
            await new Promise((r) => setTimeout(r, 300));
            await compare(what, from);
        }
        // Killed during the response after a finished one.
        const from = pi.records.length;
        pi.send({ type: "prompt", message: "bash echo two; sleep 5" });
        await pi.wait((r) => r.type === "tool_execution_start" && pi.records.indexOf(r) >= from);
        reported.push(...pi.records.slice(from).filter((r) => r.type === "message_end" && usageOf(r)).map(usageOf));
        const { data } = await pi.call({ type: "get_state" });
        pi.child.kill("SIGKILL");
        await pi.exited;
        pi = startPi(s, ["--session", data.sessionFile], env);
        await compare("killed and resumed", 0);
        await pi.close();
    },

    // get_session_stats before and after a turn: the Context widget's window use and totals.
    async "session-stats"() {
        const s = scratch();
        const pi = startPi(s);
        await pi.call({ type: "get_state" });
        const before = await pi.call({ type: "get_session_stats" });
        log("before:", JSON.stringify(before.data));
        pi.send({ type: "prompt", message: "hi" });
        await pi.wait((r) => r.type === "agent_settled");
        const after = await pi.call({ type: "get_session_stats" });
        log("after:", JSON.stringify(after.data));
        await pi.close();
    },

    // setStatus / setWidget records from an extension, and how clearing looks.
    async "status"() {
        const s = scratch();
        const pi = startPi(s);
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "status" });
        await pi.wait((r) => r.type === "agent_settled");
        pi.send({ type: "prompt", message: "status clear" });
        await pi.wait((r) => r.type === "agent_settled" && pi.records.filter((x) => x.type === "agent_settled").length === 2);
        const ui = pi.records.filter((r) => r.type === "extension_ui_request").map(({ __t, ...r }) => r);
        log(JSON.stringify(ui, null, 1));
        await pi.close();
    },

    // switch_session while a run streams: the response, what happens to the run, and the events after.
    async "switch-streaming"() {
        const s = scratch();
        let pi = startPi(s);
        const saved = await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "saved one" });
        await pi.wait((r) => r.type === "agent_settled");
        await pi.close();
        pi = startPi(s, [], { PITON_FAUX_TPS: "20" });
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "slow 100" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta");
        const from = pi.records.length;
        const res = await pi.call({ type: "switch_session", sessionPath: saved.data.sessionFile });
        log("switch response:", JSON.stringify({ success: res.success, data: res.data, error: res.error }));
        const ended = pi.records.slice(from).find((r) => r.type === "message_end");
        log("interrupted message:", JSON.stringify({ stopReason: ended?.message.stopReason, chars: JSON.stringify(ended?.message.content).length }));
        await sleep(1500);
        log("after:", JSON.stringify(pi.records.slice(from).filter((r) => r.type !== "message_update").map(short)));
        const st = await pi.call({ type: "get_state" });
        log("state:", JSON.stringify({ file: st.data.sessionFile === saved.data.sessionFile, isStreaming: st.data.isStreaming, messageCount: st.data.messageCount }));
        await pi.close();
    },

    // A `turn_end` handler that waits (#935): an abort, a closed stdin, and a SIGTERM meanwhile, with a handler that ends on
    // the run's signal and one that waits its 6 s out; then a wait of five minutes before it hands over a steer.
    async "hold-turn"() {
        const stops = {
            abort: (pi) => pi.call({ type: "abort" }),
            stdin: (pi) => pi.close(),
            sigterm: (pi) => (pi.child.kill("SIGTERM"), pi.exited),
        };
        for (const [name, stop] of Object.entries(stops)) {
            for (const listens of [true, false]) {
                const env = { PITON_FAUX_HOLD_TURN_MS: "6000", ...(listens ? { PITON_FAUX_HOLD_ENDS_ON_ABORT: "1" } : {}) };
                const pi = startPi(scratch(), [], env);
                await pi.call({ type: "prompt", message: "bash echo hi" });
                await pi.wait((r) => r.message === "held");
                const t = Date.now();
                const res = await stop(pi);
                log(`${name}, handler ${listens ? "ends on" : "ignores"} the signal:`, Date.now() - t, "ms", JSON.stringify({ success: res.success, code: res.code }));
                if (name === "abort") await pi.close();
            }
        }
        const pi = startPi(scratch(), [], { PITON_FAUX_HOLD_TURN_MS: "300000" });
        await pi.call({ type: "prompt", message: "bash echo hi" });
        await pi.wait((r) => r.message === "held");
        const t = Date.now();
        await sleep(200_000);
        log("after 200 s: isStreaming", (await pi.call({ type: "get_state" })).data.isStreaming);
        await pi.wait((r) => r.type === "agent_settled", 150_000);
        const order = pi.records.flatMap((r) => {
            if (r.type === "message_end") return [[r.message.role, r.message.stopReason].filter(Boolean).join("/")];
            return ["agent_start", "agent_settled"].includes(r.type) ? [r.type] : [];
        });
        log("settled after", Date.now() - t, "ms:", order.join(", "));
        await pi.close();
    },

    // A custom message an extension sends as a steer at `turn_end` (#847): where it lands after a tool's turn and after a
    // tool-free one, and what tells the handler that the user stopped the run during the tool.
    async "custom-steer"() {
        for (const [name, prompt, abort] of [["tool", "tool", false], ["tool-free", "hello", false], ["abort during a tool", "tool", true]]) {
            const pi = startPi(scratch(), [], { PITON_FAUX_CUSTOM_STEER: "1" });
            await pi.call({ type: "get_state" });
            pi.send({ type: "prompt", message: prompt });
            if (abort) {
                await pi.wait((r) => r.type === "tool_execution_start");
                pi.send({ type: "abort" });
            }
            await pi.wait((r) => r.type === "agent_settled");
            const order = pi.records.flatMap((r) => {
                if (r.type === "extension_ui_request" && r.message?.startsWith?.("turn_end")) return [r.message];
                if (r.type === "message_end") return [[r.message.role, r.message.stopReason].filter(Boolean).join("/")];
                return ["agent_start", "turn_start", "agent_end", "agent_settled"].includes(r.type) ? [r.type] : [];
            });
            log(`--- ${name}:\n${order.join("\n")}`);
            await pi.close();
        }
    },

    // pi killed mid-run (SIGKILL): what the session file holds, and what a resume sees.
    async "killed"() {
        const s = scratch();
        let pi = startPi(s, [], { PITON_FAUX_TPS: "20" });
        const st = await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "before" });
        await pi.wait((r) => r.type === "agent_settled");
        pi.send({ type: "prompt", message: "slow 200" });
        await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta");
        pi.child.kill("SIGKILL");
        log("exit:", JSON.stringify(await pi.exited));
        pi = startPi(s, ["--session", st.data.sessionFile]);
        const ent = await pi.call({ type: "get_entries" });
        log("entries after resume:", JSON.stringify(ent.data.entries.filter((e) => e.message).map((e) => [e.message.role, JSON.stringify(e.message.content).slice(0, 40)])));
        pi.send({ type: "prompt", message: "after" });
        await pi.wait((r) => r.type === "agent_settled");
        const ent2 = await pi.call({ type: "get_entries" });
        log("entries after a new prompt:", JSON.stringify(ent2.data.entries.filter((e) => e.message).map((e) => e.message.role)), "leaf parent chain ok:", ent2.data.leafId != null);
        await pi.close();
    },

    // A codemode script's calls: their own tool events (with parentToolCallId), the script's details.calls while it runs
    // and when it ends, and what the persisted toolResult keeps.
    async "nested"() {
        const s = scratch();
        const pi = startPi(s, ["--tools", "codemode,bash,read"]);
        await pi.call({ type: "get_state" });
        pi.send({ type: "prompt", message: "codemode await tools.bash({command: 'echo hi'}); return 1" });
        await pi.wait((r) => r.type === "agent_settled", 30000);
        const tools = pi.records.filter((r) => r.type?.startsWith("tool_execution"));
        for (const r of tools) {
            log(JSON.stringify({
                type: r.type, id: r.toolCallId, tool: r.toolName, parent: r.parentToolCallId ?? null,
                calls: (r.partialResult ?? r.result)?.details?.calls ?? null,
            }));
        }
        const ent = await pi.call({ type: "get_entries" });
        const results = ent.data.entries.filter((e) => e.message?.role === "toolResult").map((e) => e.message);
        log("persisted results:", JSON.stringify(results.map((m) => ({
            id: m.toolCallId, tool: m.toolName, details: m.details ?? null, nestedCalls: m.nestedCalls ?? null,
        }))));
        await pi.close();
    },

    // Stop behavior: stdin close while idle and while streaming; timing.
    async "stop"() {
        for (const busy of [false, true]) {
            const s = scratch();
            const pi = startPi(s, [], { PITON_FAUX_TPS: "20" });
            await pi.call({ type: "get_state" });
            if (busy) {
                pi.send({ type: "prompt", message: "slow 200" });
                await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta");
            }
            const t = Date.now();
            const res = await pi.close();
            log(busy ? "busy" : "idle", "stdin close ->", JSON.stringify(res), Date.now() - t, "ms; tail:", JSON.stringify(pi.records.slice(-2).map(short)));
        }
        // During a run's second response: what the file has of it, and whether pi said so.
        for (const how of ["stdin", "stdin, output unread", "SIGTERM", "SIGKILL"]) {
            const pi = startPi(scratch(), [], { PITON_FAUX_TPS: "8" });
            const { data } = await pi.call({ type: "get_state" });
            pi.send({ type: "prompt", message: "bash echo one" });
            const result = await pi.wait((r) => r.type === "message_end" && r.message.role === "toolResult");
            await pi.wait((r) => r.assistantMessageEvent?.type === "text_delta" && pi.records.indexOf(r) > pi.records.indexOf(result));
            const from = pi.records.length;
            const t = Date.now();
            if (how.startsWith("SIG")) pi.child.kill(how);
            else {
                if (how !== "stdin") pi.child.stdout.destroy();
                pi.child.stdin.end();
            }
            const end = await pi.exited;
            const entries = readFileSync(data.sessionFile, "utf8").trim().split("\n").map((line) => JSON.parse(line));
            const kept = entries.filter((e) => e.message?.role === "assistant").map((e) => `${e.message.stopReason}:${e.message.usage.totalTokens}`);
            log(`second response, ${how} ->`, JSON.stringify(end), Date.now() - t, "ms; said after:", pi.records.slice(from).map((r) => r.type).join(" "), "; file:", kept.join(" "));
        }
    },
};

const name = process.argv[2];
if (!scenarios[name]) {
    console.error("scenarios:", Object.keys(scenarios).join(", "));
    process.exit(2);
}
await scenarios[name]();
