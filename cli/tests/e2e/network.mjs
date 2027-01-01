// End-to-end tests of #228 on the host: a strict session's filtered network. A bash call connecting to a host no
// [sandbox.network.connections] entry allows waits while the user is asked; allowing lets it through, "Deny" refuses it
// this time and saves nothing, and "Always allow in this project" saves the entry so later calls pass without asking. A listed host passes without a question. Real pi in
// sandbox mode with Piton's pi package and the faux extension, as in blocks.mjs. It reaches public hosts (example.com,
// www.iana.org) over plain HTTP: a local server wouldn't do, since the gate refuses names that resolve to this Mac.
//
// Usage (in cli/): cargo build && node tests/e2e/network.mjs, or `mise run cli:test:host`. Sandboxes don't nest, so
// in a sandbox (`piton sandbox inside`) it fails at once, naming the group.
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";

import { attach, runSuite, setup, sleep } from "./sandboxed.mjs";

const NETWORK = /^Let .* connect to /;

/// The destinations: public hosts the test reaches through the gate. `example.com` is listed; the others are asked about.
const LISTED = "example.com";

/// strict, with one host listed (the user's own file: loosening keys).
const prepare = () =>
    setup("network", {
        files: {
            ".piton/config.local.toml": `[sandbox]\nprofile = "strict"\n[sandbox.network.connections]\n"${LISTED}" = "allow"\n`,
        },
    });

const curl = (host) => `bash curl -s -o /dev/null -w 'code=%{http_code}' --max-time 20 http://${host}/ ; echo " exit=$?"`;

const tests = {
    async "a listed host passes without a question; the network is otherwise closed"(ctx) {
        const a = await attach(ctx);
        const ok = await a.bash(curl(LISTED));
        assert.match(ok, /code=(200|30\d)/, ok);
        assert.ok(!a.records.some((r) => NETWORK.test(r.title ?? "")), "no question");
        // Straight to an address, past the gate: the sandbox refuses it.
        const direct = await a.bash(`bash python3 -I -c 'import socket; socket.create_connection(("1.1.1.1", 80), 5)' ; echo exit=$?`);
        assert.match(direct, /exit=1/, direct);
        await a.close();
    },

    async "an unlisted host waits for the user: allowing for the session lets it through, and asks once"(ctx) {
        const a = await attach(ctx);
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""));
        const done = a.bash(curl("www.iana.org"));
        const q = await dialog;
        assert.match(q.title, /^Let a command connect to `www\.iana\.org`\?\n\nwww\.iana\.org:80\n/, q.title);
        assert.match(q.title, /The command:\n- curl /, q.title);
        assert.equal(q.options[0], "Choose an answer below");
        a.send({ type: "extension_ui_response", id: q.id, value: "Allow for this session" });
        const result = await done;
        assert.match(result, /code=(200|30\d)/, result);
        // Again in the same session: no question.
        const before = a.records.length;
        const again = await a.bash(curl("www.iana.org"));
        assert.match(again, /code=(200|30\d)/, again);
        assert.ok(!a.records.slice(before).some((r) => NETWORK.test(r.title ?? "")), "asked once");
        await a.close();
    },

    async "the default time limit doesn't count the wait, and ends a command that runs past it (#983)"(ctx) {
        appendFileSync(join(ctx.ws, ".piton/config.local.toml"), '[tools.bash]\ntimeout = "5s"\n');
        const a = await attach(ctx);
        const dialog = a.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""));
        const done = a.bash(curl("www.iana.org"));
        const q = await dialog;
        await sleep(7000);
        a.send({ type: "extension_ui_response", id: q.id, value: "Allow for this session" });
        const result = await done;
        assert.match(result, /code=(200|30\d)/, result);
        const ended = await a.bash("bash echo started; sleep 60");
        assert.match(ended, /started.*timed out after 5 seconds.*default time limit \(5s/, ended);
        await a.close();
    },

    async "denying refuses it with the gate's reason; allowing in this project saves the entry"(ctx) {
        const a = await attach(ctx);
        let dialog = a.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""));
        // `curl -f` fails on the gate's 403, so the call fails and its result lists the refusal.
        let done = a.bash("bash curl -sf -o /dev/null --max-time 20 http://www.iana.org/");
        let q = await dialog;
        await a.deny(q, "use the mirror");
        const refused = await done;
        assert.match(refused, /exit code 22|code 22/, refused);
        assert.match(refused, /refused by the network gate/, "the agent sees why");
        assert.match(refused, /use the mirror/, "with the user's reason, though the program prints nothing");

        // A command that goes on after the refusal says so too.
        dialog = a.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""));
        done = a.bash("bash curl -s -o /dev/null --max-time 20 http://www.iana.org/; echo went on");
        await a.deny(await dialog, "still the mirror");
        assert.match(await done, /went on.*still the mirror/);

        dialog = a.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""));
        done = a.bash(curl("www.iana.org"));
        q = await dialog;
        a.send({ type: "extension_ui_response", id: q.id, value: "Always allow in this project" });
        const allowed = await done;
        assert.match(allowed, /code=(200|30\d)/, allowed);
        const saved = readFileSync(join(ctx.ws, ".piton/config.local.toml"), "utf8");
        assert.match(saved, /"www\.iana\.org:80" = "allow"/, saved);
        await a.close();
    },

    async "an always answer that can't be saved holds for this session only"(ctx) {
        const file = join(ctx.ws, ".piton/config.local.toml");
        const before = readFileSync(file, "utf8");
        writeFileSync(join(ctx.ws, ".gitignore"), "!/.piton/*.local.*\n");
        const asked = (a) => a.waitNew((r) => r.type === "extension_ui_request" && NETWORK.test(r.title ?? ""));
        const a = await attach(ctx);
        const dialog = asked(a);
        const done = a.bash(curl("www.iana.org"));
        const q = await dialog;
        const told = a.waitNew((r) => r.type === "extension_ui_request" && r.method === "notify" && /Couldn't save/.test(r.message ?? ""));
        a.send({ type: "extension_ui_response", id: q.id, value: "Always allow in this project" });
        assert.match((await told).message, /brings it back.*allowed for this session/s);
        assert.match(await done, /code=(200|30\d)/);
        const from = a.records.length;
        assert.match(await a.bash(curl("www.iana.org")), /code=(200|30\d)/);
        assert.ok(!a.records.slice(from).some((r) => NETWORK.test(r.title ?? "")), "unasked in this session");
        assert.equal(readFileSync(file, "utf8"), before);
        await a.close();
        const b = await attach(ctx);
        const next = asked(b);
        const again = b.bash(curl("www.iana.org"));
        await b.deny(await next, "no");
        assert.match(await again, /code=403/, "the next session asks");
        await b.close();
    },
};

await runSuite("network.mjs", tests, { prepare });
