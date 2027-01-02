// Writes a test configuration folder in the layout the daemon reads (the global tier): `config.host.toml` with how the
// daemon runs and this host's preferences. Returns the folder; every `piton` a test runs gets it as `--config-home`
// (`pitonArgs`). Sessions get it from the daemon (`facts`).
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

/// The `piton` every suite runs: this checkout's debug build, or the copy of it that `cli:test:host` made for its run
/// (scripts/signed-copy.sh). Never the environment's `PITON_BIN`: the daemon sets that in every session, and it names the
/// installed piton.
export const piton = process.env.PITON_TEST_BINARY ?? resolve(import.meta.dirname, "../../target/debug/piton");

/// A TOML value: strings, numbers, booleans, and arrays as JSON writes them; objects as inline tables.
const toml = (value) =>
    value && typeof value === "object" && !Array.isArray(value)
        ? `{ ${Object.entries(value).map(([k, v]) => `${JSON.stringify(k)} = ${toml(v)}`).join(", ")} }`
        : JSON.stringify(value);

/// `host` is the host file's tables as objects, an object inside one a table of its own (`integrations: { mise: { enabled:
/// false } }` writes `[integrations.mise]` with `enabled = false`), as a person writes it, so the apps' writes can add keys
/// to it. Durations are strings (`"3s"`). Sessions start from the daemon's own environment, and pi is stopped fast.
/// `project` is the global `config.toml` (sandbox policy, the defaults every project inherits).
/// Keep-awake is off unless `keepAwake`, so no `caffeinate` runs. fnox is off unless `host.integrations.fnox` says
/// otherwise: the user's own fnox config (with secrets behind it) applies to any folder. Every launch needs the pi
/// package: `[pi] package` is an empty stand-in (`emptyPackage`) unless `host.pi.package` names one, so a test's pi
/// loads only what the test passes.
export function writeConfig(dir, { host = {}, project = {}, keepAwake = false } = {}) {
    const home = configHome(dir);
    mkdirSync(home, { recursive: true });
    const integrations = { fnox: { enabled: false }, ...host.integrations };
    const pi = { package: emptyPackage(dir), stop: { terminate_after: "3s", kill_after: "1s" }, ...host.pi };
    writeFileSync(
        join(home, "config.host.toml"),
        render({ daemon: { keep_awake: keepAwake, login_shell: false }, ...host, pi, integrations }),
    );
    if (Object.keys(project).length > 0) writeFileSync(join(home, "config.toml"), render(project));
    if (host.development?.socket) seedState(join(dirname(host.development.socket), "piton.db"));
    return home;
}

/// A pi package with every part the daemon loads and nothing in them, under `dir`: what a launch needs, without the
/// real package's extensions.
export function emptyPackage(dir) {
    const pkg = join(dir, "pi-package");
    for (const part of ["extensions", "skills", "workflows/extensions", "workflows/skills"]) {
        mkdirSync(join(pkg, part), { recursive: true });
    }
    return pkg;
}

/// The global tier `writeConfig` writes for `dir`.
export const configHome = (dir) => join(dir, "config");

/// `args` for a `piton` the test runs, with the test's global tier.
export const pitonArgs = (dir, args) => ["--config-home", configHome(dir), ...args];

/// The environment a test's daemon and `piton` calls run with: this process's, with `extra` on top. Never the runner's
/// own session's channel: a `piton` inside a session asks the session's daemon for its facts, which would replace the
/// test's configuration.
export function testEnv(extra = {}) {
    const env = { ...process.env, ...extra };
    delete env.PITON_AGENT_SOCKET;
    delete env.PITON_AGENT_TOKEN;
    return env;
}

const COMPOSED = new Set(["draft.save", "session.create", "session.send", "chat.send"]);

/// `args` as request `type` takes them: a message the user composes is sent as its parts, and a string stands for one text.
/// A new session's project given as a string is its folder (the apps name it by number: `projectNow`).
export function asParts(type, args) {
    if (typeof args.target?.project === "string") {
        args = { ...args, target: { ...args.target, project: { path: args.target.project } } };
    }
    if (!COMPOSED.has(type) || typeof args.text !== "string") return args;
    return { ...args, text: args.text ? [{ text: args.text }] : [] };
}

/// A composed message's parts as one text, a file by its path; undefined without any.
export function plainOf(parts) {
    return parts?.map((part) => part.text ?? part.reference.path).join("");
}

/// The draft in session `session`'s prompt box, as the apps get it; undefined without one.
export async function boxDraft(client, session) {
    return (await client.req("drafts.list")).drafts.find((draft) => draft.target.session === session);
}

/// The drafts of sessions not created yet, as the apps get them.
export async function newDrafts(client) {
    return (await client.req("drafts.list")).drafts.filter((draft) => draft.target.kind === "new_session");
}

/// A live session through the creation route, for a test that needs a running pi: created in `project` (a checkout: the
/// source, or a clone, which names itself) with a title, so no title model runs, and submitted with `prompt` ("hi" when
/// none; the faux model echoes it at once), for `item` when given. `client` has `req` and `reqRaw`. Returns the live list
/// entry, `{trust_needed}`, or `{error}` (a refused request, or a failed step with its entry).
export async function liveSession(
    client,
    project,
    { runtime = "host", prompt = "hi", checkout = "source", title = "e2e session", item } = {},
) {
    // As the apps do it: the project is opened, which asks about its trust, and the session is for its number.
    const { ok, data } = await client.reqRaw("project.open", { project });
    if (ok && data.state === "trust_needed") return { trust_needed: data.needed };
    const named = ok ? { id: data.project.id, host: data.project.host } : project;
    const reply = await client.reqRaw("session.create", { target: newSession(named, checkout, runtime, item), text: prompt, title });
    if (!reply.ok) return { error: reply.error };
    if (reply.data.trust_needed) return { trust_needed: reply.data.trust_needed };
    return startedSession(client, reply.data.session.key);
}

/// What became of session `key`'s start, whose steps run in the background: the live list entry, or `{error, entry}` for
/// a failed step. It has no time limit of its own: the daemon limits every step, and says which one took too long.
export async function startedSession(client, key) {
    while (true) {
        const { sessions } = await client.req("sessions.list");
        const entry = sessions.find((s) => s.key === key);
        switch (entry?.state) {
            case "live":
                return entry;
            case "failed":
                return { error: entry.message, entry };
            case "creating":
                await new Promise((r) => setTimeout(r, 50));
                break;
            default:
                throw new Error(`session ${key} is ${entry?.state ?? "not listed"} instead of starting`);
        }
    }
}

/// A session started in the checkout `cwd` with `piton start` (titled, so no title model runs), for a test that then
/// joins it with `piton attach`: its key, once its pi is idle and its file holds the answer to the first prompt (the
/// session is live then, and the session of `cwd` that changed last, the one `piton attach` joins). `host: false` runs it
/// in the sandbox; `worker: true` is for a `cwd` that's a worker's clone.
export async function startSession(piton, ctx, cwd, { host = true, prompt = "hi", title = "e2e session", worker = false } = {}) {
    const args = ["start", cwd, ...(worker ? [] : ["--source"]), "--title", title, "--prompt", prompt, ...(host ? ["--host"] : [])];
    const out = execFileSync(piton, pitonArgs(ctx.dir, args), { env: ctx.env, encoding: "utf8" });
    const key = Number(/started (\d+)/.exec(out)?.[1]);
    if (!key) throw new Error(`piton start: ${out}`);
    for (let i = 0; i < 600; i++) {
        const live = JSON.parse(execFileSync(piton, pitonArgs(ctx.dir, ["ls", "--json"]), { env: ctx.env, encoding: "utf8" }));
        const entry = live.find((s) => s.key === key && s.status === "idle" && s.file);
        if (entry && existsSync(entry.file) && readFileSync(entry.file, "utf8").includes('"role":"assistant"')) return key;
        await new Promise((r) => setTimeout(r, 50));
    }
    throw new Error(`session ${key} didn't start`);
}

/// When process `pid` started, in microseconds since 1970, as the kernel has it (`kern.proc.pid`).
export function startOf(pid) {
    const read = `
import ctypes, struct, sys
name = (ctypes.c_int * 4)(1, 14, 1, int(sys.argv[1]))
info, size = ctypes.create_string_buffer(648), ctypes.c_size_t(648)
assert ctypes.CDLL(None).sysctl(name, 4, info, ctypes.byref(size), None, ctypes.c_size_t(0)) == 0
seconds, micros = struct.unpack_from("<qi", info.raw, 0)
print(seconds * 1000000 + micros)`;
    return BigInt(execFileSync("python3", ["-I", "-c", read, String(pid)], { encoding: "utf8" }).trim());
}

/// The number of the project at `path`, as the apps get it, over the view connection `c`.
export async function projectID(c, path) {
    const opened = await c.req("project.open", { project: path });
    if (opened.state !== "ready") throw new Error(`${path}: ${opened.state}`);
    return opened.project.id;
}

/// The project at `path` as a new session's target names it: whoever is there now.
export async function projectNow(c, path) {
    const opened = await c.req("project.open", { project: path });
    if (opened.state !== "ready") throw new Error(`${path}: ${opened.state}`);
    return { id: opened.project.id, host: opened.project.host };
}

/// A new session's draft target: `checkout` is `"source"`, `"new_worker"`, or `{worker: name}`.
export function newSession(project, checkout = "source", runtime = "host", item) {
    const kind = typeof checkout === "string" ? { kind: checkout } : { kind: "worker", name: checkout.worker };
    return { kind: "new_session", project, checkout: kind, runtime, ...(item ? { item } : {}) };
}

/// Whether this process runs inside a sandbox (a sandboxed session), as this checkout's piton asks the kernel.
export function insideSandbox(piton) {
    return execFileSync(piton, ["sandbox", "inside"], { encoding: "utf8" }).trim() === "true";
}

/// For a suite of the `cli:test:host` group: inside a sandbox, fails at once with one line naming why and how to run it,
/// instead of skipping its tests.
export function requireHost(piton, file, why, task = "cli:test:host") {
    if (!insideSandbox(piton)) return;
    console.error(`FAIL  ${file} needs the host (${why}); run it on the host: mise run ${task}`);
    process.exit(1);
}

/// A new database with a fixed host identity, so replies are comparable. One the daemon already opened is left alone.
export function seedState(path) {
    if (existsSync(path)) return;
    const schema = readFileSync(resolve(import.meta.dirname, "../../src/state/schema.sql"), "utf8");
    execFileSync("sqlite3", [path], {
        input: `BEGIN; ${schema}
            INSERT INTO host VALUES (1, 'e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0');
            PRAGMA user_version = 1; COMMIT;`,
    });
}

const isTable = (value) => value && typeof value === "object" && !Array.isArray(value);
/// A key as TOML writes it: bare when it can be, quoted otherwise (`"~/Library/Keychains"`).
const key = (name) => (/^[A-Za-z0-9_-]+$/.test(name) ? name : JSON.stringify(name));

/// `object` as a TOML file: its plain keys, then each object key as a `[table]`, nested ones as `[a.b]`.
function render(object) {
    const lines = [];
    const table = (path, entries) => {
        const plain = entries.filter(([, value]) => !isTable(value));
        if (path && plain.length > 0) lines.push(`[${path}]`);
        for (const [name, value] of plain) lines.push(`${key(name)} = ${toml(value)}`);
        for (const [name, value] of entries.filter(([, value]) => isTable(value))) {
            table(path ? `${path}.${key(name)}` : key(name), Object.entries(value));
        }
    };
    table("", Object.entries(object));
    return lines.join("\n") + "\n";
}
