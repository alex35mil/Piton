// A helper whose login is in the real login keychain, which git-login-host.mjs can't try: the daemon signs in with a login
// that's there, and a sandboxed process gets nothing. For Apple's Git, which uses `osxkeychain` by itself when nobody set a
// helper (`mise run cli:test:keychain`), and for
// GitHub's `gh`, which keeps its logins there too (`mise run cli:test:keychain-gh`).
//
// Each adds one made-up entry to your login keychain, reads it, and removes it. So nothing else runs them, and each run is
// started only with a yes to exactly that.
//
// The entry is for a server that doesn't exist, with a random name. No other entry is listed or read, and no value is
// printed. Nothing waits for a dialog: it stops when the keychain is locked, and each step has a time limit.
import { execFileSync, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { piton, requireHost } from "./config.mjs";
import { LOGIN, cleanUp, helperWorks, made, setup, usualPath } from "./git-login-fixture.mjs";

const which = process.argv[2];
const task = { osxkeychain: "cli:test:keychain", gh: "cli:test:keychain-gh" }[which];
if (!task) throw new Error("say which helper: osxkeychain or gh");
requireHost(piton, "git-login-keychain.mjs", "the sandbox closes the keychain", task);

/// For the whole run, below the task's own limit, so the entry is still removed here.
const LIMIT = 90_000;
const STEP = 10_000;

const name = `piton-test-${randomBytes(8).toString("hex")}.invalid`;
const [username, password] = LOGIN.split(":");

/// Whether the login keychain is open, asked without a dialog.
function unlocked() {
    const look = `
import ctypes, sys
security = ctypes.CDLL("/System/Library/Frameworks/Security.framework/Security")
keychain, status = ctypes.c_void_p(), ctypes.c_uint32()
if security.SecKeychainCopyDefault(ctypes.byref(keychain)) or security.SecKeychainGetStatus(keychain, ctypes.byref(status)):
    sys.exit(2)
sys.exit(0 if status.value & 1 else 1)
`;
    return spawnSync("/usr/bin/python3", ["-I", "-c", look], { timeout: STEP, stdio: "ignore" }).status === 0;
}

const run = (program, args, input = "") => spawnSync(program, args, { input, timeout: STEP, stdio: ["pipe", "pipe", "ignore"] });

/// The helper Apple's Git brings: it adds and removes the entry itself.
function osxkeychain(host, ctx) {
    // Its own setting names the helper, and no other does.
    delete ctx.env.GIT_CONFIG_NOSYSTEM;
    const asked = ctx.git(ctx.source, "config", "--show-scope", "--get-regexp", "^credential[.]");
    if (asked !== "unknown\tcredential.helper osxkeychain") stop(`Apple's Git isn't set up as it comes:\n${asked}\nNothing was added`);
    const selected = execFileSync("/usr/bin/xcode-select", ["-p"], { env: {} }).toString().trim();
    const helper = join(selected, "usr/libexec/git-core/git-credential-osxkeychain");
    if (ctx.git(ctx.source, "--exec-path") !== join(selected, "usr/libexec/git-core")) stop("Apple's Git has its programs elsewhere. Nothing was added");
    console.log(`     ${ctx.git(ctx.source, "--version")}, with ${helper}`);
    const ask = (action, login) => run(helper, [action], `protocol=https\nhost=${host}\n${login ? `username=${username}\npassword=${password}\n` : ""}\n`);
    return {
        byHand: `security delete-internet-password -s ${name}`,
        /// Whether it's there; undefined when that can't be told.
        there: () => {
            const said = ask("get");
            return said.status === 0 ? /^password=./m.test(said.stdout.toString()) : undefined;
        },
        add: () => ask("store", true).status === 0,
        remove: () => ask("erase", true),
        inTheClone: `'${helper}'`,
    };
}

/// `gh`: the entry as `gh auth login` makes it, through the same program, without asking a server.
function gh(host, ctx) {
    const security = (args, input) => run("/usr/bin/security", args, input);
    const service = `gh:${host}`;
    const program = execFileSync("/bin/sh", ["-c", "command -v gh"]).toString().trim();
    // Its settings say who signs in, and nothing about the login. What runs in the clone can read a copy of them, so only the
    // keychain keeps it from that.
    const settings = (folder) => {
        mkdirSync(folder);
        writeFileSync(join(folder, "hosts.yml"), `${host}:\n    user: ${username}\n    git_protocol: https\n    users:\n        ${username}:\n`);
        return folder;
    };
    ctx.env.GH_CONFIG_DIR = settings(join(ctx.home, "gh"));
    return {
        byHand: `security delete-generic-password -s ${service} -a ${username}`,
        // 44 is "not found". Without `-w` it reads no value.
        there: () => ({ 0: true, 44: false })[security(["find-generic-password", "-s", service, "-a", username]).status],
        // On its stdin, so the value is in no process's arguments.
        add: () => security(["-i"], `add-generic-password -s ${service} -a ${username} -w go-keyring-base64:${Buffer.from(password).toString("base64")}\n`).status === 0,
        remove: () => security(["delete-generic-password", "-s", service, "-a", username]),
        inTheClone: `env GH_CONFIG_DIR='${settings(join(ctx.dir, "gh"))}' '${program}' auth git-credential`,
    };
}

let entry;
/// Removes the entry and looks whether it's gone.
function remove() {
    if (!entry) return true;
    entry.remove();
    const gone = entry.there() === false;
    console.log(gone ? "ok   the entry is gone" : `FAIL the entry may still be there. Remove it with: ${entry.byHand}`);
    if (gone) entry = undefined;
    return gone;
}

function end(code) {
    const gone = remove();
    for (const ctx of made.splice(0)) {
        ctx.daemon?.kill("SIGKILL");
        cleanUp(ctx);
    }
    process.exit(gone ? code : 1);
}

function stop(why) {
    console.error(`FAIL ${why}`);
    end(1);
}

for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => stop(`interrupted (${signal})`));
process.on("uncaughtException", (error) => stop(error.stack));
setTimeout(() => stop(`not done after ${LIMIT / 1000} s`), LIMIT);

if (!unlocked()) stop("the login keychain is locked, or doesn't say: reading it would ask for your password on the Mac. Nothing was added");
const ctx = await setup({ name, realHome: true, ...(which === "gh" ? { helper: "!gh auth git-credential" } : { helper: null, path: `/usr/bin:${usualPath}` }) });
const host = new URL(ctx.server.url).host;
const storage = which === "gh" ? gh(host, ctx) : osxkeychain(host, ctx);
if (storage.there() !== false) stop(`the keychain doesn't say that it has nothing for ${name}. Nothing was added`);
console.log(`     adding one entry for ${name}; if this is killed, remove it with: ${storage.byHand}`);
entry = storage;
if (!storage.add()) stop("the entry couldn't be added");
if (storage.there() !== true) stop("the entry that was added isn't found");
await helperWorks(ctx, storage.inTheClone);
console.log(`ok   the daemon signed in with ${which}'s login from the keychain, and a hook in the sandbox got nothing`);
end(0);
