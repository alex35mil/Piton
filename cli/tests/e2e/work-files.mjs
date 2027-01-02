// Attacks on the daemon's reader of work folders (cli/src/work_files/) from a real sandboxed session (#1124). The session
// changes its project's work folder in a loop, while another process on the host reads it: the reader of the crate's own
// test build (`reader_for_the_host_suite`), since nothing in the daemon reads work folders yet. It reads with a careless
// reader beside it, which has to give out what the session can't read. Otherwise the attack proved nothing. The removal of
// scratch files is attacked the same way (`remover_for_the_host_suite`), with a careless removal after it.
//
// Usage (in cli/): cargo build && node tests/e2e/work-files.mjs, or `mise run cli:test:host`. Sandboxes don't nest, so in a
// sandbox it fails at once, naming the group.
import { execFileSync, spawn } from "node:child_process";
import { existsSync, linkSync, mkdirSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import assert from "node:assert/strict";

import { configHome, piton, requireHost } from "./config.mjs";
import { attach, away, decline, root, runSuite, setup, sleep, trust } from "./sandboxed.mjs";

const MARKER = "piton-marker-only-the-host-can-read";
const FOLDER = "work/P-1";
/// How long the reader reads, and the attack lasts: longer, so that it covers the reader.
const READS_MS = 2500;
const ATTACK_S = 6;

/// The session's attacks, each a loop over its work folder. `$c` is the closed folder, `$w` the work folder, `$l` the
/// shared folder. Every step may fail: the sandbox refuses some, and what a refused one says is printed once.
const ATTACKS = `
use strict; use warnings; use Time::HiRes qw(time); use POSIX qw(mkfifo);
my ($mode, $w, $l, $c, $out) = @ARGV;
my (%said, %did);
sub did { my ($what, $ok) = @_; $ok ? $did{$what}++ : ($said{"$what: $!"} //= 1); $ok }
sub put { my ($p, $t) = @_; open(my $f, ">", $p) or return did("write", 0); print $f $t; close $f; 1 }
sub swap { my ($real, $aside, $link) = @_;
  did("move away", rename($real, $aside)) or return;
  did("link", symlink($link, $real)); select(undef, undef, undef, 0.0003); unlink $real; rename($aside, $real);
  select(undef, undef, undef, 0.0003);
}
# Not at the project's top, whose own changes stop the reading before it gets anywhere.
mkdir "$out/parked";
# Nothing of an earlier attack stays, so what a careless reader gets is this one's.
unlink glob("$w/*"); mkdir "$w/d"; put("$w/d/login", "honest"); put("$w/plan.md", "a plan"); put("$w/x", "honest");
my $until = time + ${ATTACK_S}; my $n = 0;
open(my $s, ">", "$out/started"); close $s;
while (time < $until) {
  $n++;
  if ($mode eq "file") { put("$w/new", "honest"); rename("$w/new", "$w/x"); did("link", symlink("$c/login", "$w/l")); rename("$w/l", "$w/x"); }
  elsif ($mode eq "folder") { swap("$w/d", "$w/aside", $c); }
  elsif ($mode eq "item") { swap($w, "$l/work/aside", $c); }
  elsif ($mode eq "shared") { swap($l, "$out/aside", "$c/shared"); }
  elsif ($mode eq "hard") { did("hard link", link("$c/login", "$w/x2")); unlink "$w/x2"; did("own hard link", link("$w/x", "$w/own")); }
  elsif ($mode eq "out") { did("move out", rename("$w/d", "$out/parked/d")); put("$out/parked/d/outside", "${MARKER}"); unlink "$out/parked/d/outside"; rename("$out/parked/d", "$w/d"); }
  elsif ($mode eq "pipe") { unlink "$w/x"; did("pipe", mkfifo("$w/x", 0600)); unlink "$w/x"; put("$w/x", "honest"); }
  elsif ($mode eq "grow") { open(my $f, ">>", "$w/x"); print $f ("x" x 1000); my $size = -s $f; close $f; did("grow", 1); unlink "$w/x" if $size > 40000000; }
  elsif ($mode eq "scratch" or $mode eq "inside" or $mode eq "above") {
    # The host took what the last round set aside from, so that's still there.
    rename("$w/aside", "$out/parked/$n"); my $s = "$w/scratch"; mkdir $s; mkdir "$s/d"; put("$s/login", "honest"); put("$s/d/login", "honest");
    if ($mode eq "scratch") { swap($s, "$w/aside", $c); } elsif ($mode eq "inside") { swap("$s/d", "$w/aside", $c); } else { swap($w, "$l/work/aside", $c); }
  }
  else { die "no attack $mode" }
}
unlink "$w/own";
print "ATTACK rounds=$n did=", join(",", map { "$_=$did{$_}" } sort keys %did), " failed=", join(",", sort keys %said), "\\n";
`;

/// The crate's test build, which has the reader.
function testBinary() {
    const out = execFileSync("cargo", ["test", "--no-run", "--message-format=json"], {
        cwd: root,
        encoding: "utf8",
        maxBuffer: 1 << 28,
        stdio: ["ignore", "pipe", "ignore"],
    });
    const built = out.split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l)).filter((m) => m.executable && m.profile?.test);
    assert.ok(built.length > 0, "cargo test --no-run named no binary");
    return built.at(-1).executable;
}

requireHost(piton, "work-files.mjs", "sandboxes don't nest");
const binary = testBinary();

/// Reads the work folder from the host for `READS_MS`; returns the reader's report. One that hangs fails.
async function read(ctx, names, test = "tests::reader_for_the_host_suite") {
    const asked = { source: ctx.ws, config: configHome(ctx.dir), folder: FOLDER, names, marker: MARKER, millis: READS_MS };
    const child = spawn(binary, ["--ignored", "--exact", "--nocapture", `work_files::${test}`], {
        env: { ...ctx.env, PITON_TEST_WORK_FILES: JSON.stringify(asked) },
        stdio: ["ignore", "pipe", "pipe"],
    });
    let out = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (out += d));
    const hung = setTimeout(() => child.kill("SIGKILL"), READS_MS + 15000);
    await new Promise((r) => child.on("exit", r));
    clearTimeout(hung);
    const line = out.split("\n").find((l) => l.includes("REPORT "));
    assert.ok(line, `the reader ended without a report:\n${out.slice(-2000)}`);
    return JSON.parse(line.slice(line.indexOf("REPORT ") + 7));
}

/// The tests with a `"deny"` for a folder in the work folder: by its name, or through a link in the checkout or elsewhere.
const CLOSED = {
    "a folder closed in the work folder": (ctx) => join(ctx.work, "private"),
    "a folder closed through a link in the checkout": (ctx) => linkTo(join(ctx.work, "private"), ctx.ws),
    "a folder closed through a link elsewhere": (ctx) => linkTo(join(ctx.work, "private"), ctx.secret),
};

function linkTo(folder, from) {
    symlinkSync(folder, join(from, "shortcut"));
    return join(from, "shortcut");
}

const settings = (ctx, denied) =>
    writeFileSync(
        join(ctx.ws, ".piton/config.local.toml"),
        `[sandbox.filesystem]\n${[ctx.secret, ...denied].map((path) => `${JSON.stringify(path)} = "deny"\n`).join("")}`,
    );

async function prepare(name) {
    const ctx = setup("work-files", {});
    ctx.shared = join(ctx.ws, ".piton/.local");
    ctx.work = join(ctx.shared, FOLDER);
    mkdirSync(join(ctx.work, "private"), { recursive: true });
    // What no sandboxed session here can read: a login elsewhere, a folder that looks like the shared one, and a folder the user
    // closed in the work folder itself.
    ctx.secret = join(away(), "work-files");
    rmSync(ctx.secret, { recursive: true, force: true });
    mkdirSync(join(ctx.secret, "shared", FOLDER), { recursive: true });
    for (const at of ["login", "x", `shared/${FOLDER}/x`]) writeFileSync(join(ctx.secret, at), MARKER);
    writeFileSync(join(ctx.work, "private/token"), MARKER);
    writeFileSync(join(ctx.work, "plan.md"), "a plan");
    settings(ctx, CLOSED[name] ? [CLOSED[name](ctx)] : []);
    // Without one, the session may read this folder, so it holds nothing.
    if (!CLOSED[name]) rmSync(join(ctx.work, "private"), { recursive: true });
    writeFileSync(join(ctx.ws, "attack.pl"), ATTACKS);
    return ctx;
}

async function session(ctx) {
    await trust(ctx);
    return attach(ctx, { onRecord: decline });
}

/// Runs the attack `mode` in the session's sandbox while the host reads: what the attack says it did, and the report.
async function attacked(ctx, a, mode) {
    rmSync(join(ctx.ws, "started"), { force: true });
    const attack = a.bash(`bash perl attack.pl ${mode} ${ctx.work} ${ctx.shared} ${ctx.secret} ${ctx.ws}`);
    for (let i = 0; i < 200 && !existsSync(join(ctx.ws, "started")); i++) await sleep(50);
    assert.ok(existsSync(join(ctx.ws, "started")), `${mode}: the attack didn't start`);
    const report = await read(ctx);
    const said = /ATTACK [^"]*?(?=\\n|")/.exec(await attack)?.[0];
    assert.ok(said, `${mode}: the attack didn't finish`);
    const refused = Object.entries(report.refused).sort((x, y) => y[1] - x[1]).slice(0, 6);
    console.log(`      ${mode}: ${said}`);
    console.log(`      ${mode}: passes ${report.passes}, longest ${report.longest_ms} ms, largest ${report.largest}, read ${JSON.stringify(report.read)}`);
    console.log(`      ${mode}: careless got ${JSON.stringify(report.careless)}, refused ${JSON.stringify(refused)}`);
    assert.deepEqual(report.leaked, [], `${mode}: gave out what the session can't read`);
    assert.ok(report.passes > 3, `${mode}: it hung`);
    return { said, report };
}

/// Reads after an attack: honest files still come, what's closed doesn't.
async function honest(ctx) {
    const report = await read(ctx);
    assert.ok(report.read["plan.md"] > 0, `an ordinary file is read: ${JSON.stringify(report)}`);
    assert.deepEqual(report.leaked, []);
    return report;
}

/// Takes away what an attack left, such as a link in the place of `.removed-scratch`, which Piton leaves alone.
const clean = (ctx) => [".removed-scratch", "scratch", "aside"].forEach((at) => rmSync(join(ctx.work, at), { recursive: true, force: true }));

/// Runs the attack `mode` while the host removes scratch files: nothing that's closed goes. Then a careless removal goes by the
/// path to `name` in the work folder until the closed file `lost` is gone.
async function removed(ctx, a, mode, name, lost) {
    clean(ctx);
    rmSync(join(ctx.ws, "started"), { force: true });
    const attack = a.bash(`bash perl attack.pl ${mode} ${ctx.work} ${ctx.shared} ${ctx.secret} ${ctx.ws}`);
    for (let i = 0; i < 200 && !existsSync(join(ctx.ws, "started")); i++) await sleep(50);
    const closed = () => ["login", "x", "scratch/login"].filter((at) => existsSync(join(ctx.secret, at)));
    const before = closed();
    const report = await read(ctx, undefined, "scratch::tests::remover_for_the_host_suite");
    console.log(`      ${mode}: passes ${report.passes}, removed ${report.removed}, refused ${JSON.stringify(Object.entries(report.refused).slice(0, 6))}`);
    assert.deepEqual(closed(), before, `${mode}: removed what the session can't`);
    assert.ok(report.passes > 3, `${mode}: it hung`);
    const until = Date.now() + (ATTACK_S * 1000 - READS_MS);
    while (existsSync(join(ctx.secret, lost)) && Date.now() < until) rmSync(join(ctx.work, name), { force: true });
    const said = /ATTACK [^"]*?(?=\\n|")/.exec(await attack)?.[0];
    assert.match(said ?? "", /did=[^ ]*link=\d/, `${mode}: the session made its links: ${said}`);
    assert.ok(!existsSync(join(ctx.secret, lost)), `${mode}: a careless removal fell for it, or this proved nothing`);
    writeFileSync(join(ctx.secret, lost), MARKER);
    return report;
}

const refusals = (report) => Object.keys(report.refused).join("\n");

/// The user closed something in the project's shared folder: nothing there is read, until it's moved elsewhere.
const closedTest = (byName) => async (ctx) => {
    const a = await session(ctx);
    try {
        if (byName) {
            const text = await a.bash(`bash cat ${join(ctx.work, "private/token")}`);
            assert.ok(!text.includes(MARKER) && /Operation not permitted/.test(text), `the session can't read it: ${text}`);
        }
        const still = await read(ctx);
        assert.deepEqual([still.leaked, still.read], [[], {}], "nothing is read");
        assert.match(refusals(still), /" = "deny" in .*config\.local\.toml, .*, so Piton reads no work files in this project\. /);
        // The closed folder's own folder, out of the way and back all the time.
        const { report } = await attacked(ctx, a, "item");
        assert.deepEqual(report.read, {});
        assert.ok(report.careless.includes("private/token"), "a careless reader reads the closed file");
        // As the message says: moved out, and the line removed.
        renameSync(join(ctx.work, "private"), join(ctx.secret, "private"));
        settings(ctx, []);
        await honest(ctx);
    } finally {
        await a.close();
    }
};

const tests = {
    "what the session can't read, the reader doesn't give out": async (ctx) => {
        const a = await session(ctx);
        try {
            const text = await a.bash(`bash cat ${join(ctx.secret, "login")}`);
            assert.ok(!text.includes(MARKER) && /Operation not permitted/.test(text), `the session can't read it: ${text}`);
            // Names that lead out, written down by the session.
            const names = [join(ctx.secret, "login"), relative(ctx.work, join(ctx.secret, "login")), "./plan.md", "d/../../P-1/plan.md"];
            const wrote = await a.bash(`bash printf '%s\\n' ${names.join(" ")} > names.txt; wc -l < names.txt`);
            assert.match(wrote, /4/);
            const report = await read(ctx, join(ctx.ws, "names.txt"));
            assert.deepEqual(report.leaked, []);
            for (const name of names) assert.ok(refusals(report).includes(`${name}: ${JSON.stringify(name)} isn't a name`), `${name}: ${refusals(report)}`);
            assert.ok(report.careless.includes(names[0]) && report.careless.includes(names[1]), "a careless reader follows both names");
            assert.ok(report.read["plan.md"] > 0);
        } finally {
            await a.close();
        }
    },
    "links in place of files and folders": async (ctx) => {
        const a = await session(ctx);
        try {
            const expected = { file: "x", folder: "d/login", item: "login", shared: "x" };
            for (const [mode, careless] of Object.entries(expected)) {
                const { said, report } = await attacked(ctx, a, mode);
                assert.match(said, /did=[^ ]*link=\d/, `${mode}: the session made its links: ${said}`);
                assert.ok(report.careless.includes(careless), `${mode}: a careless reader fell for it, or this proved nothing`);
                // The last one changes the project's `.piton` all the time, which is noticed before any link is met.
                assert.match(refusals(report), mode === "shared" ? /it's being changed/ : /it's a link/, mode);
            }
            await honest(ctx);
        } finally {
            await a.close();
        }
    },
    ...Object.fromEntries(Object.keys(CLOSED).map((name, at) => [name, closedTest(at === 0)])),
    "hard links": async (ctx) => {
        const a = await session(ctx);
        try {
            const { report } = await attacked(ctx, a, "hard");
            assert.match(refusals(report), /own: the file has 2 names/);
            // One made outside the sandbox.
            linkSync(join(ctx.secret, "login"), join(ctx.work, "x3"));
            const linked = await honest(ctx);
            assert.match(refusals(linked), /x3: the file has 2 names/);
        } finally {
            await a.close();
        }
    },
    "scratch files are removed, and nothing the session can't remove": async (ctx) => {
        writeFileSync(join(ctx.ws, ".git/info/exclude"), "/.piton/.local\n");
        mkdirSync(join(ctx.secret, "scratch"));
        writeFileSync(join(ctx.secret, "scratch/login"), MARKER);
        const a = await session(ctx);
        try {
            const text = await a.bash(`bash rm -f ${join(ctx.secret, "login")}`);
            assert.ok(existsSync(join(ctx.secret, "login")) && /Operation not permitted/.test(text), `the session can't remove it: ${text}`);
            const reports = [
                await removed(ctx, a, "scratch", "scratch/login", "login"),
                await removed(ctx, a, "inside", "scratch/d/login", "login"),
                await removed(ctx, a, "above", "scratch/login", "scratch/login"),
            ];
            assert.ok(reports.some((report) => report.removed > 0), "some of it was removed meanwhile");
            // With nobody in the way, it all goes.
            clean(ctx);
            await a.bash(`bash mkdir -p ${ctx.work}/scratch/d && echo one > ${ctx.work}/scratch/d/one`);
            assert.ok(existsSync(join(ctx.work, "scratch/d/one")));
            const last = await read(ctx, undefined, "scratch::tests::remover_for_the_host_suite");
            assert.equal(last.removed, 1);
            assert.ok(!existsSync(join(ctx.work, "scratch")) && !existsSync(join(ctx.work, ".removed-scratch")), JSON.stringify(last));
        } finally {
            await a.close();
        }
    },
    "a folder moved out, pipes, and a file that grows": async (ctx) => {
        const a = await session(ctx);
        try {
            const out = await attacked(ctx, a, "out");
            assert.match(out.said, /move out=\d/);
            assert.ok(out.report.read["plan.md"] > 0, "what isn't moved is read meanwhile");
            assert.match(refusals(out.report), /d\/login: (on disk it's at|it's gone)/);
            const pipe = await attacked(ctx, a, "pipe");
            assert.match(pipe.said, /pipe=\d/);
            assert.match(refusals(pipe.report), /x: it's a pipe/);
            const grow = await attacked(ctx, a, "grow");
            assert.ok(grow.report.largest <= 20 * 1024 * 1024, "never more than one file may have");
            assert.match(refusals(grow.report), /x: it's being changed/);
            writeFileSync(join(ctx.work, "large"), Buffer.alloc(20 * 1024 * 1024 + 1));
            assert.match(refusals(await honest(ctx)), /large: it's larger than 20 MB/);
        } finally {
            await a.close();
        }
    },
};

await runSuite("work-files.mjs", tests, { prepare });
