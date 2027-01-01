// A Git server that asks for a login, for git-login-host.mjs: Git over HTTPS or HTTP (`git http-backend`) with Git LFS's batch API,
// and Git over SSH (the Mac's own sshd and ssh-agent, with keys made for the run). Each keeps what it was asked.
import http from "node:http";
import https from "node:https";
import { execFileSync, fork, spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import net from "node:net";
import { userInfo } from "node:os";
import { dirname, join } from "node:path";
import { gunzipSync } from "node:zlib";

const backend = join(execFileSync("git", ["--exec-path"]).toString().trim(), "git-http-backend");

/// Serves the repositories in `root` to `login` (`user:password`), in a process of its own: the tests wait for Git without
/// answering anyone. `requests()` has `<method> <path> <login or none>` since the last `forget()`; `lose` names a large file
/// it says it doesn't have, or none. `silent(pattern)` has it take
/// the signed-in requests that match (`<method> <path>`, and `command=<name>` for one of Git's fetch protocol) and never
/// answer, which `stalled()` has; `drop(pattern)` has it do what they ask, and hang up instead
/// of answering, once. With `tls`, a folder, it's HTTPS, with a certificate made there for the run (`certificate`);
/// `name` is then the server's name, which only `http.curloptResolve` leads here. `accounts` has other logins, by the folder
/// of the repositories they're for. With `client`, it also lets in who has the certificate in `client`, a file with its key.
export async function httpServer(root, login, { tls, name, accounts = {}, client = false } = {}) {
    const [key, certificate] = tls ? [join(tls, "tls-key.pem"), join(tls, "tls-certificate.pem")] : [];
    if (tls) {
        const made = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-pkeyopt", "ec_param_enc:named_curve", "-nodes", "-days", "2", "-subj", "/CN=127.0.0.1", "-addext", `subjectAltName=IP:127.0.0.1${name ? `,DNS:${name}` : ""}`];
        execFileSync("/usr/bin/openssl", ["req", "-x509", ...made, "-keyout", key, "-out", certificate], { stdio: "pipe" });
    }
    const [clients, both] = client ? [join(tls, "client-certificate.pem"), join(tls, "client.pem")] : [];
    if (client) {
        const clientKey = join(tls, "client-key.pem");
        execFileSync("/usr/bin/openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=made-up-user", "-keyout", clientKey, "-out", clients], { stdio: "pipe" });
        writeFileSync(both, readFileSync(clients, "utf8") + readFileSync(clientKey, "utf8"), { mode: 0o600 });
    }
    const child = fork(import.meta.filename, ["serve", root, ...(tls ? [key, certificate] : []), ...(client ? [clients] : [])], { stdio: ["ignore", "inherit", "inherit", "ipc"] });
    // Not as an argument: the tests look for the login there.
    child.send({ login, accounts });
    const port = await new Promise((resolve) => child.once("message", resolve));
    const log = join(root, "requests");
    const told = (message) => new Promise((resolve) => (child.once("message", resolve), child.send(message)));
    return {
        url: `${tls ? "https" : "http"}://${name ?? "127.0.0.1"}:${port}`,
        port,
        certificate,
        client: both,
        requests: () => readFileSync(log, "utf8").split("\n").filter(Boolean),
        /// The `User-Agent` of each request since the last `forget()`.
        programs: () => readFileSync(`${log}-programs`, "utf8").split("\n").filter(Boolean),
        stalled: () => readFileSync(`${log}-stalled`, "utf8").split("\n").filter(Boolean),
        forget: () => [log, `${log}-programs`, `${log}-stalled`].forEach((file) => writeFileSync(file, "")),
        lose: (oid) => told({ lost: oid ?? null }),
        silent: (pattern) => told({ silent: pattern ?? null }),
        drop: (pattern) => told({ drop: pattern }),
        close: () => child.kill(),
    };
}

function serve(root, key, certificate, clients) {
    const log = join(root, "requests");
    [log, `${log}-programs`, `${log}-stalled`].forEach((file) => writeFileSync(file, ""));
    let [lost, silent, drop, login, accounts] = [null, null, null, undefined, {}];
    process.on("message", (message) => {
        if ("login" in message) {
            ({ login, accounts } = message);
            server.listen(0, "127.0.0.1", () => process.send(server.address().port));
            return;
        }
        if ("lost" in message) lost = message.lost;
        if ("silent" in message) silent = message.silent;
        if ("drop" in message) drop = message.drop;
        process.send("done");
    });
    process.on("disconnect", () => process.exit());
    // Each repository has its own.
    const large = (repository, oid) => join(root, "large", repository, oid);
    const object = (o, operation, request, repository) => {
        const there = existsSync(large(repository, o.oid)) && lost !== o.oid;
        const action = { href: `${key ? "https" : "http"}://${request.headers.host}/large/${repository}/${o.oid}`, header: { Authorization: request.headers.authorization } };
        if (operation === "upload") return there ? o : { ...o, actions: { upload: action } };
        return there ? { ...o, actions: { download: action } } : { ...o, error: { code: 404, message: "missing" } };
    };
    const answer = (request, reply) => {
        const url = new URL(request.url, "http://x");
        const given = request.headers.authorization;
        const certified = Boolean(clients) && request.socket.authorized;
        const who = certified ? "certificate" : given ? Buffer.from(given.split(" ")[1], "base64").toString() : "none";
        appendFileSync(log, `${request.method} ${url.pathname} ${who}\n`);
        appendFileSync(`${log}-programs`, `${request.headers["user-agent"] ?? ""}\n`);
        const expected = accounts[url.pathname.split("/")[1]] ?? login;
        const chunks = [];
        request.on("data", (chunk) => chunks.push(chunk));
        request.on("end", () => {
            if (!certified && who !== expected) return void reply.writeHead(401, { "WWW-Authenticate": 'Basic realm="test"' }).end();
            const body = Buffer.concat(chunks);
            const plain = request.headers["content-encoding"] === "gzip" ? gunzipSync(body) : body;
            // The first packet: its length in four digits, those included, then what it says.
            const packet = plain.subarray(4, parseInt(plain.subarray(0, 4).toString("latin1"), 16) || 4).toString("latin1").trim();
            const command = packet.startsWith("command=") ? packet : undefined;
            const asked = [request.method, url.pathname, command].filter(Boolean).join(" ");
            if (silent && new RegExp(silent).test(asked)) return appendFileSync(`${log}-stalled`, `${asked}\n`);
            if (url.pathname.startsWith("/large/")) {
                const [repository, oid] = url.pathname.slice("/large/".length).split("/");
                const file = large(repository, oid);
                if (request.method !== "PUT") return void reply.end(readFileSync(file));
                mkdirSync(join(root, "large", repository), { recursive: true });
                writeFileSync(file, body);
                return void reply.end();
            }
            if (url.pathname.endsWith("/info/lfs/objects/batch")) {
                const { operation, objects } = JSON.parse(body);
                reply.writeHead(200, { "Content-Type": "application/vnd.git-lfs+json" });
                return void reply.end(JSON.stringify({ transfer: "basic", objects: objects.map((o) => object(o, operation, request, url.pathname.split("/")[1])) }));
            }
            if (url.pathname.includes("/info/lfs/")) return void reply.writeHead(404).end("{}");
            const env = {
                PATH: process.env.PATH,
                GIT_CONFIG_GLOBAL: "/dev/null",
                GIT_PROJECT_ROOT: root,
                GIT_HTTP_EXPORT_ALL: "1",
                PATH_INFO: url.pathname,
                QUERY_STRING: url.search.slice(1),
                REQUEST_METHOD: request.method,
                CONTENT_TYPE: request.headers["content-type"] ?? "",
                HTTP_CONTENT_ENCODING: request.headers["content-encoding"] ?? "",
                GIT_PROTOCOL: request.headers["git-protocol"] ?? "",
                REMOTE_USER: "user",
            };
            const git = spawn(backend, { env });
            const out = [];
            git.stdout.on("data", (chunk) => out.push(chunk));
            git.on("close", () => {
                if (drop && new RegExp(drop).test(asked)) {
                    drop = null;
                    return void reply.destroy();
                }
                const all = Buffer.concat(out);
                const end = all.indexOf("\r\n\r\n");
                const headers = all.subarray(0, end).toString().split("\r\n").map((line) => line.split(": "));
                const status = headers.find(([name]) => name === "Status")?.[1];
                reply.writeHead(status ? parseInt(status) : 200, Object.fromEntries(headers.filter(([name]) => name !== "Status")));
                reply.end(all.subarray(end + 4));
            });
            git.stdin.end(body);
        });
    };
    const server = key ? https.createServer({ key: readFileSync(key), cert: readFileSync(certificate), ...(clients ? { ca: readFileSync(clients), requestCert: true, rejectUnauthorized: false } : {}) }, answer) : http.createServer(answer);
}

if (process.argv[1] === import.meta.filename && process.argv[2] === "serve") serve(...process.argv.slice(3));

/// Starts `program` so that it ends with this process, however that ends, SIGKILL included: a shell holds it, and ends it once
/// the pipe from here closes.
function held(program, args) {
    const script = '"$@" <&- & child=$!; trap "kill $child" TERM; read -r _; kill $child 2>/dev/null; wait $child';
    return spawn("/bin/sh", ["-c", script, "held", program, ...args], { stdio: ["pipe", "ignore", "pipe"] });
}

const freePort = () =>
    new Promise((resolve) => {
        const probe = net.createServer().listen(0, "127.0.0.1", () => {
            const { port } = probe.address();
            probe.close(() => resolve(port));
        });
    });

/// An sshd that lets in one key, which only an ssh-agent has. `dir` is short, since a socket's path is limited. `command`
/// is the `ssh` that knows the server, `commands()` what was run on it, `accepted()` the fingerprint of each key it let in.
/// `socket` is the agent's, below `dir`; `methods` what a login takes (`AuthenticationMethods`); `keys` more keys it lets in, as
/// files without a passphrase that stay; `name` the host's in `ssh_config`.
export async function sshServer(dir, { socket = "agent", methods, keys = [], name = "git-server" } = {}) {
    const file = (name) => join(dir, name);
    const key = (name) => execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", file(name)]);
    ["host-key", "key", ...keys].forEach(key);
    writeFileSync(file("allowed"), ["key", ...keys].map((name) => readFileSync(file(`${name}.pub`), "utf8")).join(""));
    const port = await freePort();
    writeFileSync(file("log"), "");
    writeFileSync(file("run"), `#!/bin/sh\necho "$SSH_ORIGINAL_COMMAND" >> ${file("log")}\neval "$SSH_ORIGINAL_COMMAND"\n`, { mode: 0o755 });
    writeFileSync(
        file("sshd_config"),
        [
            `Port ${port}`,
            "ListenAddress 127.0.0.1",
            `HostKey ${file("host-key")}`,
            `AuthorizedKeysFile ${file("allowed")}`,
            "StrictModes no",
            "PasswordAuthentication no",
            `KbdInteractiveAuthentication ${methods ? "yes" : "no"}`,
            ...(methods ? [`AuthenticationMethods ${methods}`] : []),
            "PidFile none",
            // The attacks fail to sign in from the same address.
            "PerSourcePenalties no",
            `ForceCommand ${file("run")}`,
            "",
        ].join("\n"),
    );
    const sshd = held("/usr/sbin/sshd", ["-D", "-e", "-f", file("sshd_config")]);
    let said = "";
    sshd.stderr.on("data", (chunk) => (said += chunk));
    const agent = file(socket);
    mkdirSync(dirname(agent), { recursive: true });
    const holder = held("ssh-agent", ["-D", "-a", agent]);
    holder.stderr.resume();
    for (let i = 0; i < 100 && !(said.includes("listening") && existsSync(agent)); i++) await new Promise((r) => setTimeout(r, 50));
    execFileSync("ssh-add", ["-q", file("key")], { env: { ...process.env, SSH_AUTH_SOCK: agent }, stdio: "pipe" });
    // From now on only the agent has the key.
    execFileSync("rm", [file("key")]);
    writeFileSync(
        file("ssh_config"),
        `Host ${name}\n  HostName 127.0.0.1\n  Port ${port}\n  User ${userInfo().username}\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n  LogLevel ERROR\n`,
    );
    return {
        agent,
        port,
        config: file("ssh_config"),
        file,
        accepted: () => [...said.matchAll(/Accepted publickey .*(SHA256:\S+)/g)].map(([, print]) => print),
        fingerprint: (name) => execFileSync("ssh-keygen", ["-lf", file(`${name}.pub`)]).toString().split(" ")[1],
        command: `ssh -F ${file("ssh_config")}`,
        commands: () => readFileSync(file("log"), "utf8").trim().split("\n").filter(Boolean),
        note: (text) => appendFileSync(file("log"), text),
        close: () => [sshd, holder].forEach((process) => process.stdin.end()),
    };
}
