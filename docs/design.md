# Piton: design

Status: draft. Decisions below were settled in discussion; open questions are listed at the end. What comes next for
work, scopes, accounts, and runners is designed in [next-architecture.md](next-architecture.md).

## Problem

A pi RPC process lives exactly as long as the client that started it: Pi 1.3.0 RPC has one client per process, the
client owns pi's stdin, and closing stdin shuts pi down (still true on 1.5.2). Today that client is pi.nvim inside Neovide, so every session
dies with the editor and is unreachable away from the laptop.

Piton separates where pi runs from who is looking at it:

- pi processes run under a daemon on the laptop and outlive any client;
- pi.nvim becomes a client that connects and disconnects without interrupting a session;
- an iOS/iPadOS app (and a macOS menu bar app) connects over Tailscale to read and steer sessions;
- the user is notified by push when an agent needs them.

Piton is personal tooling for one user on one MacBook Pro. pi.nvim is a public, provider-neutral library; Piton is one
implementation of its generic connector contract and gets no special treatment there.

## Use cases

From the phone, in priority order:

1. Get told when an agent needs attention: a run finished (it stopped its loop), it asks a question (extension
   dialog), it failed, or pi exited.
2. Read a session live, including the reply that is still streaming.
3. Steer a drifting run, answer a finished one with a follow-up, answer a dialog, abort.
4. Start a new session in a workspace, or continue a saved one.
5. Later: review what the agent changed (diffs).

From the laptop: keep working in pi.nvim exactly as today, and pick up a session that was driven from the phone.

## Principles

- **Transparent to pi.** Piton runs `pi --mode rpc` in the workspace with the environment the user's shell would give
  it. It never changes pi's settings, agent directory, session files, or extensions, except to write a change the user
  approved as a diff ("Protected files"), to delete a session's file when the user confirmed deleting that session
  ("Sessions"), and, only when the user moves a project themselves, to write its conversations anew with the new folder and
  delete each old file once the new one is complete and the project uses it ("Projects and folders"). But for that move, it
  never computes pi's session folder itself. Per-folder agent directories (set through mise) keep working because Piton makes no assumption about
  them.
- **Build on pi's protocol, don't replace it.** pi.nvim gets raw pi RPC. Piton types only the fields it acts on
  (command ids and types, event types, extension UI requests); everything else passes through as JSON.
- **One live pi per session file.** pi doesn't lock session files; two processes appending to one file corrupt its
  tree. Piton enforces the rule for every pi it owns. A pi started outside Piton (a terminal) is out of scope.
- **Single writer, many readers.** The last client to send a prompt, steer, follow-up, abort, or dialog answer becomes
  the session's writer. Everyone sees everything. No locks, no take-control step.
- **Exhaustive domain types.** Session lifecycle, connection, attention, and writer state are Rust enums matched
  exhaustively.

## Architecture

```
Neovide/pi.nvim ── stdio, raw pi RPC ── piton attach ──┐
                                                     ├─ Unix socket ──────────┐
Piton.app (macOS menu bar) ────────────────────────────┘                        ├─ piton daemon ── pi --mode rpc (× N)
iPhone / iPad ─────────── WebSocket over the tailnet ─────────────────────────┘        │
                                                                                       ├─ the relay ── APNs
                                                                                       ├─ Telegram (optional)
                                                                                       └─ piton-sleepd (XPC)
```

### Components

- **`piton` (Rust, one binary):** the daemon (`piton daemon`) and the CLI (`piton attach`, `piton stop`, `piton ls`,
  `piton service install|uninstall`).
- **`Piton.app` (SwiftUI, one codebase for iOS, iPadOS, macOS):** session list, session view, steering, dialogs,
  notifications. On macOS it is a menu bar app that also bundles and registers the daemon and the sleep helper.
- **`piton-sleepd`:** privileged helper with exactly two operations (prevent sleep, restore sleep). Language decided
  during implementation (Swift is simplest for XPC).

The binary's crate (`cli/`) is one module per concept. Each module's `mod.rs` is its API, and its files are private:

- `commands/`: the command line, one file per command.
- `config/`: configuration files (see "Configuration and state"). `state/`: the state database.
- `daemon/`: the running daemon: startup, the session registry, the Unix socket (`rpc`, `control`, and the apps'
  `view` connections), keep-awake, reloading the global files, the local socket's messages (`protocol`), and the
  kernel's record of sandbox refusals (`refusals`).
- `processes/`: every process a session's pi and commands started: their trees, memory, and ending them.
- `session/`: one pi process, and the conversation model the apps render (`view`).
- `launch/`: pi's environment and command line, and the sandbox (`sandbox`: the built-in policy, one launch's
  resolved rules, and applying them with the `nono` library; the only code that knows the backend).
- `apps/`: serving the native apps: the `view` protocol, the tailnet WebSocket, browsing roots, the Settings list.
- `agent/`: the bridge between a sandboxed agent and the daemon: which files are protected and their Seatbelt rules
  (`protected`), the channel's contract (`channel`: callers, tokens, requests) and its transport `agent.sock`
  (`socket`) and Rust client (`client`), the answers approval-gated requests share (`answer`), a protected write asked
  of the user (`write`), bash calls the daemon runs (`run`) and the per-command grants it matches (`command`), the
  questions about a command (`command_question`), a blocked process, and a connection (`block`), and `open` (`open`).
- `project/`: a workspace's source or worker relation, and worker clones.
- `work/`: the user's items as Piton keeps them, and their rules ("Items" under "State database").
- `integrations/`: the external programs piton runs (mise, fnox, tailscale) and whether each is used.
- `tracker/`: a workspace's tracker read for the creation route ("Tracker issues").
- `setup/`: `piton setup` and the launchd agent. `logging/`: Piton's own logs, the logging policy, the collector.

### Packaging

One signed `Piton.app`, distributed outside the App Store (a sandboxed app can't spawn processes or install a helper):

```
Piton.app/Contents/
  MacOS/Piton                          SwiftUI app
  Helpers/piton                        Rust daemon + CLI
  MacOS/piton-sleepd                   privileged helper
  Resources/pi/                        the pi package, with its dependencies
  Library/LaunchAgents/…piton.plist    daemon, user login agent
  Library/LaunchDaemons/…sleepd.plist
```

`piton` isn't beside the app's executable: on a volume that ignores case (the Mac's default), `MacOS/piton` is
`MacOS/Piton`, and running it as the CLI would open the app again. The app looks for `piton` in `Helpers/`, then at the
installed ones (`~/.local/bin/piton`, `~/.cargo/bin/piton`), and passes over any that is its own executable, whatever
links lead to it (`PitonBinary`).

The pi package ships with the binary that runs the daemon, so every install loads the package matching its daemon
("Launching pi"). Bundling it, its Node dependencies included, goes with the DMG packaging below. A development
install points `[pi] package` in `config.host.toml` at its checkout's `pi/` instead.

The app registers both through `SMAppService` and offers a "Start at login" toggle. launchd restarts a crashed
daemon. Quitting the app leaves the daemon and sessions running. `piton service install|uninstall` writes the same
LaunchAgent for development without the app. Over a running daemon, `install` has launchd do the reload in a one-shot job
(`com.alex35mil.piton.reload`, `setup/service.rs`): the stopping daemon ends every command its sessions run, and an agent's
`piton service install` may be one of them. The CLI is symlinked onto `PATH`. The Node-API addon pi widens its sandbox
with is built into `piton` and written out by the daemon ("Lifts for pi's live sandbox"), so no install ships it
separately.

**Onboarding.** On first launch the Mac app opens a small window, as tall as what it shows, before its own, that asks what this Mac does: host (runs the daemon; the app connects to
its socket) or client (connects to another host over the tailnet, like the phone). The answer, a client's host address
included, is kept on the Mac as its one connection (`HostConnections`, "Client storage"), and onboarding shows only while there's none: Settings and the menu bar then
only point to that window, and Piton's own opens in its place once it's answered. An address is checked before it's kept, so there's always somewhere to connect.

The role is changed in Settings > Connection (`ChangeRoleDialog`), from one role to the other, never through none. The
dialog is the confirmation: it says which connection ends, and that sessions there keep running. Becoming a client
switches at once. Becoming a host checks this Mac first, over the connection it still has: nothing left, it switches;
else it lists what is. Only a daemon that isn't running (or a check that can't run) keeps it from switching, as there'd
be nothing to connect to; the rest can be done after. The app has one check for all its windows (`HostSetup`), so opening
one never starts `piton` again.

A host's setup lists the steps from `piton setup check --json`, run with
the app's `piton`: tools (pi, required; mise, fnox, and tailscale, optional, with their state), the global configuration, the CLI link
(`~/.local/bin/piton` to the bundled `piton`), start at login, the state database, and remote access (this host's
tailnet name and port). Each is ok, off (remote access without Tailscale, which is the user's choice and no problem), missing with its fix, or failed: `piton setup apply <step>` does the steps
Piton can (create the global folder, link the CLI, create the database), the app registers the daemon, and the rest
are instructions. A terminal shows every step with its details. The app, which everyone sees on first launch, shows less:
a done step is only its name (remote access also says the address other devices use), paths show only in what's wrong,
with `~`, and the state database, which the daemon creates itself, only when it can't be used. A development build has no bundled binary and uses the linked CLI; its daemon comes from `piton
service install`. DMG packaging, signing, and notarization are tracked separately.

### Launching pi

For every pi it starts, Piton:

0. decides the repository's trust ("Repository trust"): a launch a person started is refused with `TrustNeeded`
   until the user decides, and pi gets `--approve` or `--no-approve` from the decision;
1. builds the environment: the user's login-shell environment captured at daemon start (launchd's environment is
   minimal), plus the workspace's environment tools (`mise env -C <workspace> --json-extended`, when mise is used),
   computed once per launch. A sandboxed launch runs them inside its own sandbox (`<piton> sandbox-exec`, under the launch's policy
   with the host's agent directory), since a sandboxed agent can edit the workspace's `mise.toml` and its `exec()`
   templates, `_.source` scripts, and includes run commands. A host launch runs them on the host. When `piton` itself
   already runs sandboxed (an agent running `piton sandbox show`), the tools run inside that sandbox: macOS doesn't
   reliably start a sandbox inside another one, and nothing inside can widen it. The kernel says which
   (`sandbox_check`), never the environment;
2. reports an untrusted or failing mise config instead of launching. In a sandboxed launch that includes a config
   that reads a secret manager while `mise env` runs (`exec(op read …)`): the manager isn't reachable from the
   sandbox;
3. decides which of the pi package's parts pi loads (`launch/package.rs`): `--extension <package>` always (the
   general extensions and skills its `package.json` declares), and `--extension <package>/workflows` when the
   workspace uses workflows (`[workflows] enabled`, on unless the nearest level sets `false`; an unreadable value
   counts as on, and the workflow rule reports it). The package is `[pi] package`, else the copy bundled beside the
   binary; a launch without one is refused, since pi would run without the permissions extension. The package
   doesn't load through pi's own `packages` setting, which Piton never writes;
4. runs pi in the workspace, in the session's runtime (below).

The environment tools are one enum (`launch/env.rs`) matched exhaustively, and a sandboxed launch's environment is a
type only the sandboxed runner builds, carrying the file each value came from (mise reports it), so a later tool
(direnv, Nix) can't skip the sandbox or the provenance check below.

**pi's environment is visible to the agent** and to every command it runs, in either runtime: the login shell's, the
workspace's mise environment, provider keys. In sandboxed sessions the `[tools.permissions]` rules steer the agent but
aren't the boundary: a rule that hides `mise.local.toml` doesn't stop another command from printing the environment.
Keep secrets out of the mise environment; with the credential proxy (below), pi holds placeholders instead.

**Integrations.** mise, fnox, and tailscale are optional. `integrations/` decides each one's state once at daemon
start from `[integrations.<name>] enabled` and the login shell's PATH: unset means used when installed and off
otherwise, `false` is off, and `true` uses it and is an error when it's missing. An enabled integration that's missing
is never run: the apps' Settings show a warning on its setting, and every operation that needs it fails with a typed
error naming the setting (a launch, a worker, remote access); a worker refusal carries that message, so clients show it
as is. `Integration` is one enum matched exhaustively, so a new one (direnv, Nix) answers every decision. The apps are
served on the tailnet exactly while Tailscale is used: `[integrations.tailscale]` holds the tailnet settings, with no
second switch.

**Credential proxy (fnox, experimental).** When fnox is used and `fnox proxy rules` finds a `[proxy]` table, the launch's command line (either runtime) is wrapped as `fnox --non-interactive proxy run
--no-sandbox -- ...` (`launch/fnox.rs`): pi's environment holds placeholders and fnox, outside the sandbox, injects
the real secrets into the requests its rules allow. Before that:

- fnox runs, and its checks run, with the daemon's base environment only: the workspace's mise environment can set
  `HOME`, `XDG_CONFIG_HOME`, or `FNOX_*`, which pick the config fnox loads. pi's environment travels past fnox as
  JSON in `PITON_LAUNCH_ENV` (`launch/handoff.rs`); `piton sandbox-exec` (or `piton launch-exec` for a host launch)
  unpacks it and starts pi with it plus every change fnox made to the base (placeholders, proxy and certificate
  variables, removed credentials). `FNOX_*` in pi's environment come only from the base.
- fnox loads the files of the folder it runs in and of every one above, runs on the host, and starts what they name, so
  files in a Git repository count only with the user's yes (`launch/fnox_files.rs`). `fnox config-files` lists them. A
  file is the user's own when `fnox config-files` run in `/` lists it too (the global config and its imports), or when
  neither its place nor its real path is in a repository (`config/read/ownership.rs`) and no repository's file imports it
  alone. The others are one question
  (`TrustSubject::Fnox`): their rules, their definitions without values, and a SHA-256 over them and the files they name
  by path, in a repository or, for a command or plugin, anywhere but in macOS's own folders (a command's by its shell words; what else a program uses can't be told, and the question
  says so for each). The answer is for that hash in the project's repository ("Repository trust"), so the workers
  Piton made share it, and a change, or another repository with the same files, is a new question, whatever `reconfirm`
  says. It reaches a launch as `KeptGrants::fnox`, and the launch hashes again.
- With that yes fnox runs in the workspace. Else, also in a repository without fnox files, it runs in the folder above the
  outermost repository: every folder below that one is in it, so what's left above is the user's, all of it. `--config`
  would take one file and skip local and profile files, and running in the workspace would pick up a file that comes while
  the session runs, since fnox reads its config again when a secret had no value. A user's file that leads into a
  repository can't be left out alone: the launch is refused (`FnoxError::NotAlone`). All of a launch's fnox commands
  run in the same folder, and the handoff tells the launch helper where pi starts; the helper compares that folder with the
  one that was checked before it starts pi (`launch/folder_check.rs`).
- `fnox proxy rules` validates the config without resolving secrets; any failure other than "no `[proxy]`" refuses
  the launch with fnox's message.
- For a sandboxed launch (`prepare_sandbox`), the proxy is prepared first, and `fnox config-files` lists what fnox
  loads. The policy write-denies each file listed for the workspace, each one a repository's
  file names by path (there or not, approved or not, with a proxy or without: another session's fnox may use it), and each folder entry on their paths, both as listed and at the real
  path (`Source::FnoxConfig`, floor), so an agent can neither edit one nor swap a folder above it, even when the global
  config links into the workspace. The launch is refused only by a policy that can read
  `~/Library/Keychains` or reopens the keychain services: fnox runs inside the sandbox too, and could read its
  provider credentials from the keychain without a prompt. Project fnox files are protected files ("Agent access").
- fnox's daemon socket is closed too (`launch::fnox::DaemonSocket`, `Source::FnoxDaemon`, floor): fnox's optional
  daemon caches resolved secrets and answers anyone running as the user, and with `--non-interactive` resolves misses
  itself, outside the sandbox; a host fnox sends resolved values to whatever listens there. fnox 1.50 doesn't print
  its socket's path, so the policy derives the folders fnox's daemon guide names from the base environment
  (`FNOX_DAEMON_SOCKET_DIR` when absolute, `$XDG_RUNTIME_DIR/fnox`, the per-user temp folder's `fnox-<uid>`, and
  `/tmp/fnox-<uid>`, which also holds the hashed fallback) and denies each entirely (read, write, connect, bind),
  existing or not, with the folders on the way fixed in place. A daemon started from a terminal with other variables
  listens elsewhere, so connecting to, creating, or writing a file named like its socket (`<hex>-fnoxd.sock`, any
  case) is denied anywhere, as one regex rule (`Target::FnoxDaemonSocket`). Checked against Seatbelt on the host: the
  regex applies to Unix-socket connects and binds, and a socket can't be hard-linked or renamed out of a closed folder
  or reached through a symlink. A `$TMPDIR` socket entry, an approved command (`all`), and a live lift don't reopen it.
- The daemon's Git on a checkout (`CheckoutGit`: a new worker's checkout, the source's update after shipping)
  is resolved through the same `prepare_sandbox` as a launch in that checkout, so fnox's files are closed to it too,
  it's refused where launches are, and hooks never run in a sandbox that can read the keychain.
  That Git doesn't run behind the proxy and has no login; the depot's Git, outside the sandbox, runs no fnox either
  ("The project's depot").

fnox starts the command even when a secret can't be resolved, and refuses only the requests that need it. The
session reads fnox's startup warnings from stderr (`StartupLog`; the format of fnox 1.48, pinned by a unit test) and
shows the unresolved secrets where the user looks: a warning `notice` in the session view, kept after the loaded
conversation through rebuilds (it isn't in pi's session file); and for attached clients a `notify` warning plus a
`setStatus` entry, both in pi's `extension_ui_request` format, so pi.nvim shows them unchanged and replay carries the
status to later clients.

**When fnox doesn't answer** (`launch/fnox_daemon.rs`): fnox reads the secrets before it starts the command. Its daemon
reads for one request at a time, and nothing limits how long the secret store's program may take (`docs/pi-findings.md`),
so one hung read holds up every launch.

- **Every wait for it has a limit.** The helper reports `launched` just before it becomes the program. A start still
  without that report after 20 s is stopped and made once more with `fnox --no-daemon`, which reads its own secrets
  outside the daemon's queue, for up to 25 s; then it fails with `FnoxError::Stalled`, which names the secrets.
  `FnoxDaemon::read` is this rule for everything that makes fnox read: a session's launch, a one-off run (a title, a
  lookup), and the tracker's `fnox get`. The time limits around them don't count the wait.
- **A stuck daemon is remembered.** The first wait that runs out marks it stuck, and what starts next goes around it at
  once. One `fnox daemon clear` of a name no secret has waits on the daemon's lock meanwhile; its return means the
  daemon answers again. Clearing for a credential refresh gives up after 10 s, and nothing restarts.
- **A session is live only once its pi runs** (`SessionHandle::pi_started`): until then it's `creating`, though a resume
  knows its file from the start. A stalled launch is stopped with `StopReason::Stalled`: SIGTERM at once, since no pi has
  a stdin to close, SIGKILL 2 s later. Its run goes on with the next try; a stop by the user meanwhile ends it.
- **fnox's daemon belongs to no launch.** With none running, fnox starts it as its own child, in a session of its own.
  `processes::Tree` leaves it out (`Leader::Fnox`), so it outlives the session, the one-off run, and the Piton that
  started it, with the secrets it keeps; otherwise every restart would read them all from the store again. Nothing an
  agent starts can pass for it: that descends from pi, and an orphan's parent becomes launchd, never fnox.

**Refreshing credentials** (`daemon/credentials.rs`): the proxy reads each secret once when the session starts, and
fnox's daemon, when the user turns it on, serves a value until it's cleared (8 h idle by default), so a rotated secret
needs its cache cleared and every session behind the proxy restarted. The apps' Refresh Credentials action
(`app.refresh_credentials`, in the command palette; no default key) does both; clients send only the intent.

- `credentials.list` names the secrets the live sessions' proxy rules use (`RuleSource::Secret`; a lease is minted
  per request, so it's never stale), each with its sessions. The user checks some, or all.
- `credentials.refresh {secrets, wait}` takes the live sessions behind the proxy whose rules use a chosen secret. When
  any is busy (starting, working, waiting for an answer, stopping) and `wait` is false, it answers `busy` and changes nothing;
  the app asks the user, then sends it again with `wait`. Otherwise fnox's daemon is cleared first, once per distinct
  fnox (program and base environment): `fnox daemon status --json`, then `fnox daemon clear [KEYS]` only while it
  runs (fnox 1.50's `clear` fails when none runs, and starts nothing). A failed clear refuses the refresh before
  anything restarts. Sessions started from then on read the new values and aren't part of it.
- The daemon's own tokens ("Tracker issues") are forgotten with any refresh, also when clearing fails, and the fnox they
  were read with is cleared too. While the daemon keeps one, or knows a fnox it read one with in the last 8 h, a refresh
  needs no session: the list is `ready` without secrets, and the refresh ends at once.
- The refresh is one daemon state machine (`Refresh`: none, waiting, restarting, ended, canceled), changed only by
  its transition function. It restarts the sessions together once every one of them is idle at the same moment
  (checked on every session-list change); a session that ends drops out. One refresh runs at a time; a waiting one is
  canceled with `credentials.cancel` (what was cleared stays cleared). `daemon.state` carries it as
  `credential_refresh`, so every client shows the wait and can cancel it, and the last outcome stays until the next
  refresh.
- A restart stops pi with `StopReason::Restart`; its end moves the live session straight to resuming on its file
  (`Event::PiRestarting`, so a client reconnecting meanwhile finds it starting, never stopped) and runs the launch,
  so the conversation and MCP servers pi starts come back behind a new proxy. A session not live again within 140
  seconds, or whose launch fails, is listed as failed. While it stops, a prompt sent through the daemon (`session.send`,
  or `prompt`, `steer`, `follow_up`, `bash` from an attached client) is refused with "this session is
  restarting" instead of reaching a pi that's stopping. Attached clients end with `EndReason::Restart`, which
  `piton attach` maps to exit 1, so pi.nvim reconnects and joins the resumed session. A turn or a question that began
  after the all-idle check is waited for: the session task checks again in the step that begins the stop. Only a turn
  pi or an extension starts on its own, which the daemon hasn't heard of yet, is lost.

**Restarting a session** (`daemon/restart.rs`): the user restarts one live session the same way (`session.restart`), to
read its extensions, settings, environment, credentials, and sandbox again. It isn't pi's `/reload`, which RPC mode
doesn't have and which would keep the process. The session task decides in one step whether a restart would lose
something (`Unfinished`) and begins the stop: a run or a compaction, a prompt pi has whose run hasn't started, a question
for the user, or queued messages, since the queue goes with pi. Then nothing changes and the app asks the user, and sends
it again with `interrupt`. Compact Context uses the same check, queued messages aside. When a compaction ends between
runs, the task offers the other agents' messages that waited for it, since pi refuses prompts while it compacts.

Sessions started from nvim and from the phone get identical environments, and each worker clone gets its own mise
environment (today a `:tcd` worker inherits the Neovide launch folder's environment).

**One-off runs** (`launch/oneoff.rs`): a command the daemon starts in a workspace's launch and waits on, with no
session, starts exactly as a session's pi does (`launch::process`: the sandbox helper, the handoff, fnox's wrapping),
with the same environment, credential proxy, and policy, under the trust the user decided (never a new question). A
filtered network gets a gate of its own that decides as a session's does before it would ask (named-host entries,
pi's own hosts, generic entries) and refuses, with a log line, what a session would ask about. Behind fnox it routes
through fnox's proxy, which the helper reports over `agent.sock` with a one-time run token: a launch token names a
session or a run (`agent::channel::Launch`).

**Model runs** (`pi/`): Piton's own uses of a model (a session's title, `pi/title.rs`) take the model from the draft's
resolved `titles` choice, unset meaning pi's default. `pi/extensions/__lib/providers.mjs` resolves the pattern with pi's own SDK, in
the one-off launch (it runs the user's extension code): it loads the user's extensions as pi would in the workspace,
with no session (no `session_start`, no MCP connection), reads which extension registered each provider, and resolves
the pattern with pi's resolver. The run then loads only that extension (`pi --print --no-session --no-tools
--no-extensions -e <file> --no-skills --no-context-files --no-prompt-templates --no-themes`), prompt on stdin so pi
never expands `@file` in it. Loading every extension takes seconds, so lookups are cached per pi installation,
checkout, trust decision, and pattern until pi's settings, `models.json`, packages, or extensions, or the project's
`.pi/settings.json` or `.pi/extensions/`, change.

**Tracker issues** (`tracker/`): the creation route offers a workspace's open tracker items that no worker of the
project is for yet (the items its workers are recorded for), read by the daemon over HTTPS (`reqwest`), fresh on each request.
Nothing is read when the workspace doesn't use workflows or has no `[tracker]`; the reply says which, so the apps show
the tracker step only when there is one. Open means not the configured Done or Canceled Status and not closed (on
Linear, no `completed` or `canceled` state type, which also leaves out Duplicate). Items carry their Status (its name
and the lifecycle value it maps to, when it maps to one; unset for a GitHub Project item without one), Priority, kind
(Epic, Task with its parent, or unclassified), and creation time. On GitHub, a sub-issue is a Task of its parent when
no Epic Kind label is configured or the parent carries it; otherwise an issue is an Epic when it carries the Epic
label and a standalone Task when it doesn't, and unclassified when no Epic label is configured. On Linear, a Project is
an Epic and an issue is a Task of its Project, or standalone.

Each request is one round trip whose pages the tracker's server filters, sorts, and limits; nothing is read in full.
The apps show two lists as tabs and ask for each when its tab opens, 10 items each: by Priority (unset last), then the
tracker's manual order, and most recently created. A search takes a reference (`#12`, `ENG-12`: the item alone) or text,
20 at most.

- **GitHub:** by Priority is one Project items page per configured Priority value and one for none, each in Project
  position, requested in parallel (faster than one query aliasing them all); recent is the issue search (`project:<owner>/<number> sort:created-desc`)
  with each issue's board Status (open issues Done or Canceled on the board are dropped here, and another page read
  only if that leaves the list short); search is the Project items filter with the text. GitHub can't exclude given
  issues from a search, so each page asks for as many more as the repository has worker items and drops them.
- **Linear:** one query returns Projects and issues together, filtered (team, open states, worker items with
  `id: {nin}`) and sorted (`priority` then manual order, or `createdAt`) by the server; the daemon merges the two
  pages, Projects first within a Priority. Search is Projects by name and `searchIssues`, also in one query.

The daemon logs each request's steps and their times (configuration, workers, credential, tracker).

The credential is the one a session in the workspace would send, read under the user's trust decision (never a new
question): the variable the tracker's MCP registration authorizes with (`Authorization: Bearer ${VAR}`, from all MCP
files when pi trusts the project, the global ones otherwise; a local GitHub server's is in its `env`). A server the user agreed
to gets the user's own instead ("Agreements"). Behind fnox, when a `[[proxy.rules]]` secret rule for the
tracker's API host (`api.github.com`, `api.linear.app`) fills that variable, `fnox get <secret>` resolves it, run as
the launch runs fnox; a variable fnox fills only for other hosts or from a lease holds a placeholder, which is an error
naming the missing rule. Otherwise the variable comes from the environment a sandboxed session gets there (prepared only
then: fnox's rules are read first).

**The value is kept in the daemon's memory** (`tracker/tokens.rs`), and never stored, logged, or in an error or reply. A read can
take 2 s (1Password) and count against the store's daily limit. A kept token never allows anything:

- **Every request decides as if none was kept,** from the files and the user's answers, what it needs a token for (`Purpose`: the
  project, the checkout's repository, the host, the repository there, the variable) and how it would be read (`Way`: fnox with
  its rules and a hash of the files it loads, or the environment's settings, with the trust that decided them). Only the same
  purpose and way find it.
- **A request that waited for a read starts over,** also when the read failed, up to three rounds, so a token is used only right after all checks. A role
  whose read failed isn't tried again in that request.
- **HTTP 401 makes the daemon forget it.** For Linear, when neither header form is taken and either is answered with it. One that was kept is then read anew past
  fnox's daemon, whose copy is cleared, and the request is done once more, unless another token was refused right after it was read, or couldn't be read. So no request
  reads a role's token twice, but for one that finds what another request read at the same moment. One that was just read isn't read again: a token that's wrong
  for good would otherwise ask the store each time.
- **It's forgotten** after 8 h without use, by a credential refresh, at every answer about trust, an agreement, or a connection,
  and when the global files are read again. A read that began before that isn't kept.
- **A token for an agreed server goes with the login shell's environment it was found with:** the checks run in that one, and the
  shell isn't started for it again. When it isn't found so any more, and for every token that isn't kept, the shell is started.

### Session runtime: sandbox or host

The runtime is chosen per session, defaulted by the project's configuration. Seatbelt, through the `nono` library, is the only sandbox.

- **Sandbox (default):** `<piton> sandbox-exec -- pi --mode rpc [...]`, with Piton's environment passed through.
  `<piton>` is the daemon's own executable (in Piton.app, the bundled one). The daemon resolves the launch's policy
  ("Agent access") from Piton's built-in policy and the configuration chain's `[sandbox]` tables, and passes it in
  the environment; the helper applies it to itself, removes it from the environment, and becomes pi. The daemon is
  never sandboxed. See "Workers" for what "source" means.
- **Host:** `pi --mode rpc [...]` directly. The user selects it in the app, with `piton start --host`, or in personal configuration.
- The daemon resolves `sessions.defaults` when opening a project or receiving an implicit CLI choice. Checkout,
  runtime, model selection, and each gate inherit independently (see "Gates"). A profile name or inline table supplies a complete selection.
  A new worker and sandbox are the defaults. Explicit actions and stored drafts win. See [Models](daemon.md#models).
- Committed profiles and model selections are grants. Only the user's own files can choose host ("Repository trust"). An
  unverified local file (a link out of the checkout, or a project without Git) that sets host, models, or trust
  reconfirmation is refused whole.
- A session resumes in its recorded runtime; a pi file without a record resumes in the sandbox from the apps or
  in the current session's runtime when pi.nvim switches to it. `piton attach` only joins.

### Workers

A worker is an agent together with the clone it works in. The clone is an APFS copy-on-write copy of a source checkout,
`<parent>/<repo>.workers/<name>` next to `<parent>/<repo>`, with `.piton/.local` linked to the source's. "Clone" is the
word for exactly the folder (the apps say "worker clone"); "worker" is the whole, so what starts, lists, or deletes one
says "worker".

- **Layout:** each source's workers keep their clones in one folder beside it, `<repo>.workers`, so a folder of repositories gains
  one entry per repository that has workers, and none for one without. The name is fixed, not configurable. The
  daemon creates the folder with the first worker and removes it with the last (a folder holding only Finder's
  `.DS_Store` counts as empty; anything else keeps it).
  - **Why next to the source:** a worker stays inside the source's parent folders, so whatever looks for its
    configuration in every parent folder (mise, fnox, pi's `AGENTS.md` and `CLAUDE.md`, Piton's levels) behaves in a
    worker exactly as in its source. A worker of `~/Projects/work/acme/app` lives at
    `~/Projects/work/acme/app.workers/fix-x` and still gets `~/Projects/work/acme/`'s mise environment and fnox
    secrets. A data folder elsewhere (`~/.local/share/...`) would lose them.
  - **Why not inside the source:** the source's Git status, editors, searches, cleanup commands (`git clean -dfx`),
    and sandbox would all reach its workers, and each worker would copy the others.
  - **Refused:** a `<repo>.workers` that isn't a plain folder (`bad_workers_dir`: a file, a symbolic link, or a Git
    checkout of its own) refuses creation before anything changes. Piton never follows a link there or nests a
    worker inside another repository.
- **Relation:** a workspace is a worker when its local git config has `agent.source` and the folder layout matches;
  otherwise it's a source. A claim without the layout is refused, so a stray config value can't point a sandbox
  elsewhere. A repository whose own name ends in `.workers` stays a source.
- **Source-only settings:** `.piton/` (sandbox grants, permissions, workflows, the shared artifacts folder) is read
  from the source, never from the worker, so an agent can't widen its own sandbox or change what new workers copy by
  editing its clone. An agent running in the source checkout itself is held back by the protected-file rules (see
  "Configuration and state"). A workspace inside a checkout (pi started in a subfolder) belongs to that checkout: its
  settings come from the checkout's source, and deleting a worker stops the sessions in its subfolders too.
- **`[workers.clone] skipped_paths`** in `.piton/config.toml` lists paths not copied into new workers' clones, such as editor indexes that
  break tooling in a clone (`apps/.build/index-build` here). It only removes things from the copy.
- **Names** (`project/name.rs`): one rule for every clone's folder, whatever names it (a client, an agent, the
  creation route): `deunicode` transliteration, ASCII letters lowercased, digits kept, every other run one `-`, cut at
  a word boundary to 48 characters; nothing left refuses (`invalid_name`). The creation route derives a name from a
  session's title, or from a tracker item's reference and title (`#208 Sessions: one creation route` →
  `208-sessions-one-creation-route`), and takes the first free of `<name>`, `<name>-2`, … in `<repo>.workers`; a name
  given explicitly that's taken is refused (`exists`). A deleted worker's name stays taken until its files are gone,
  since its sessions are still listed in it: `being_deleted`, or `not_cleared` with why some couldn't be removed.
- **`piton worker create <name> [--source <checkout>] [--label] [--item-id <id>] [--approve-protected-files <sha>]`:**
  clones the source's working tree as it is, whatever branch it's on and whatever it has uncommitted, so creating a
  worker never waits on the source and never changes it (no fetch, stash, or fast-forward there). It clones everything
  except the skip list, `.piton/.local`, the user's local settings (`.piton/*.local.*`:
  Piton reads the source's; one that Git tracks comes with the checkout), and Git's state for an operation in progress there (`rebase-merge`,
  `rebase-apply`, `sequencer`, `MERGE_HEAD`, `CHERRY_PICK_HEAD`, `REVERT_HEAD`, the linked `worktrees`, and
  `index.lock`), one `clonefile(2)` per entry; links `.piton/.local`; and sets `agent.source` and `agent.label` in its
  Git config. The stable ID of the work item the worker is for (a tracker issue or Project, an incoming pull request)
  and its base branch (see "A worker's base" below) are in its folder's row in the state database (`project_folders`), written once the
  worker exists; when it's deleted the row stays, marked deleted, and nothing lists it; its item changes only when its session becomes a parent's chat's
  ("Parents start in their chat"). Then it brings the clone to
  that branch (see "Updating a checkout" below): fetch, check out the base at the remote's commit with its upstream
  set, delete every other local branch (the source's branches stay in the source; in the worker they'd count as
  unpushed work), and `git clean -fd`. Ignored files, such as build caches, stay. The created worker's `base` says
  which branch and why (`work` with the record it came from, or `default` with the reason), and `piton worker create`
  prints it on stderr. The only refusals left are a source with no known default branch when one is needed
  (`unknown_default`), a fetch that fails or a remote with no such branch (`fetch`), protected files the user
  declines, and Git failures; any of them removes the clone. When mise trusts the
  source's own config, Piton trusts the worker's too (`mise trust <worker>`): its config files are the source's,
  cloned, so this grants nothing the user hasn't. An untrusted source gives an untrusted worker, and a launch there
  reports it (see "Launching pi"). It writes no pi.nvim
  descriptor: pi.nvim's global spec attaches through Piton, and a workspace descriptor would override that and bypass
  Piton (no phone access, no keep-awake). The worker's sandbox comes from Piton at launch (see "Session runtime").
- **`piton worker ls`:** the source's workers with their live sessions: the folders in `<repo>.workers` that resolve
  to it. Then the deleted ones whose files couldn't all be removed (`not_removed`, each with its path and why): the
  only place that names one with no session, since the apps show it on its sessions.
- **`piton worker info [<path>]`:** the worker containing a path (the worker itself or a folder inside it), or
  `not_a_worker`. Read by the CLI itself with the daemon's own resolver and the worker's row from the state database,
  opened read-only, so it works without the daemon. The Neovim plugin asks it instead of checking the layout itself.
- **A worker's item and base** come from its folder's row. A worker with no recorded base (one made before the daemon kept
  them) has no item, and the default branch as its base (`unrecorded`).
- **A worker's base** is the branch its work starts from and ships into. Piton's core decides it; clients send only the
  work item (`--item-id`), never a branch. The core looks the item up in the source's work relations (see
  "Relations"; `State::work_base`), the way the Task's PR finds its target:
  - a started Task: its branch's `start`;
  - an Epic or a parent Task: its umbrella branch, else its base;
  - a planned Task not started yet (a parent's planned child, from `children_planned`): the parent's child base, its
    umbrella branch when its relation is `umbrella`, else its base (`childBase` in
    `pi/workflows/extensions/__lib/parent.ts`); none while an `umbrella` relation's branch isn't recorded;
  - anything else (no item, an item no relation names, an incoming PR): the remote's default branch.

  The pi package's Task issue processing records a parent's planned children whenever it completes, so a parent fills
  them in on its next resume.
- **`piton worker delete <path> [--force] [--with-children]`:**
  a parent's worker (an Epic's, a parent Task's) takes its children's workers with it, nested parents' included: their
  items are the relations' children of its item, and each child's worker is the one made for its item. Without
  `--with-children` it refuses with `has_children`, naming each (`#13 oauth`, with `(not done)` when its item isn't Done
  or Canceled); the Neovim plugin asks once and sends it again. Children still in progress don't refuse. It refuses with
  the uncommitted changes and unpushed commits (`lines`) and the sessions the user flagged (`flagged`, "Flags") unless
  forced, before changing anything, for every worker it deletes. Both are in one `leftovers` refusal, so forcing it
  answers for nothing that wasn't shown. Each of the two refusals carries what it's about (`seen`, text to pass back as it is):
  `--seen` with the flags makes them answer for that and no more, and anything else there by then is `changed`. The Neovim
  plugin asks that way. Without `--seen` the flags mean whatever is there. Then it deletes the worker as below and waits until its clone is
  moved aside. For one whose files couldn't all be removed, it tries again, waits for that, and refuses with
  `not_cleared` when some are still left.
- **Deleting a worker** (`daemon/worker_deletions.rs`, over `project/deletion.rs`) is one operation in the background
  for every caller. It uses no network and leaves the source as it is.
  1. **Accepted** after local checks only: the worker exists, nothing differs from what the user was shown, nothing
     would be lost unasked, and mise is installed when it's on. It never waits for the source's lock or a session's
     running step. Each worker's deletion is saved (`clone_deletions`, by its folder's number), a parent's and its children's
     in one transaction. The apps get their answer.
  2. **Stopping:** nothing launches in the workers from here on (a resume, a new session, or a message is refused). What puts a
     session into a clone goes through `Daemon::join_worker`: a new session, one whose worker was just made, a resumed file, and
     a launch, which takes the clone it found. Accepting a deletion excludes all of them, and looks once more at the sessions,
     their conversations, flags, and unsent prompts, and the chat, in one step with saving it (`daemon/clone_members.rs`, which has
     the order of the locks). So each comes before it and counts as a change, or after it and is refused. Their pis stop at once, then their sessions' locks
     are taken, so a step going on ends first. A process of theirs that can't be ended fails the deletion, unless it was
     forced by hand.
  3. **Looked at again:** every clone is where it was, and its work is what was agreed to. This is after the sessions ended
     and after a restart, so none of them adds anything between the look and the move. A difference fails the deletion with all
     workers whole, their sessions stopped. A clone that a daemon that stopped had moved already is saved as moved before that, so
     its record and its sessions are seen to whatever becomes of the others.
  4. **Moved aside:** the clone is renamed to `<repo>.workers/.deleted/<name>-<time>`, in one step, so a failure leaves
     the whole worker. mise's trust in it is dropped first, and given back when the rename fails. Then its work is compared
     again, its files last, with only the rename after it: the others were looked at, and moved, meanwhile. What's saved
     while that look runs can be missed (the log says how long it was). What was moved is
     looked at once more: another folder goes back. That it's moved is saved, with its row marked deleted, before any file is
     removed, and whoever waits (the CLI, an agent) gets their answer. Its sessions stay listed as deleting, and its name taken.
  5. **Cleared:** its files are removed, `.piton/.local` first, as a link, and only when `.piton` is the clone's own folder; the clones of one deletion at the same time,
     which is faster than one by one. Then its sessions are archived, or the ones the confirmation listed are deleted,
     each with its pi file unless someone else has it (`daemon/pi_files.rs`). One that's on another file than the confirmation
     listed (pi's `new_session`) is archived. A parent's chat moves to History (unless it
     went on in another worker meanwhile). Each worker leaves the list when its own files are gone.

  **What it's for.** A deletion names one folder on disk, by its inode and when it was made (`FolderOnDisk`): a move keeps
  both, and a copy, a link, or a folder made later at the path has others. Only that one is moved, and only its files are
  removed. After a restart the clone is at its path, or aside because the daemon stopped right after the move. At neither, or
  when it can't be told, the deletion fails and nothing is deleted.

  **Its sessions** are those whose folder is the clone's row, and the one that runs the worker's parent's chat there
  (`CloneMembers::of`): what's listed, stopped, and archived goes by that. One that only has the worker's name, from a clone that
  was removed without Piton, isn't listed and isn't touched; while it runs, the deletion is refused, since it has the same folder.
  Until they and the chat are put away, the deletion isn't over: an error there is `NotCleared` too, and tried again. In a clone
  Piton has no record of, which is nobody's, the chat that has a session there is named in the confirmation and stays: only that
  session is archived.

  **What the user was shown** (`DeleteSeen`) comes back with their answer, from the apps, an agent's questions, and the plugin,
  and is compared as far as it was shown: the folder, the sessions, the parent's chat with its session, and which were busy; the
  children's workers; the work, the flagged sessions, and those with an unsent prompt; and each session's conversation, when the
  sessions are deleted too: its file, and its newest message unless it was shown doing something. The work is two fingerprints. One has the files' names and kinds of
  change, the names of everything in listed folders and submodules, and the commits. The other has each of these files' size,
  inode, and times, and the indexes that go with the worker, each file in them with its content's hash, so more edits to a listed file
  and another staged version of it ask again. An unsent prompt counts by a hash of its text and images. Not when the confirmation showed an agent at work there: it edits all the time, and the question says that its further
  edits to these files go too. A new file, commit, or session always asks again.

  **The work that would be lost** (`project/leftovers.rs`, `project/only_here.rs`, `project/linked_worktrees.rs`): changed and new files, whatever the settings
  show, and the commits only this clone has: of branches and `HEAD` when no remote has them; of tags and other refs, each
  stash, what an unfinished rebase, merge, or cherry-pick holds (a rebase's autostash is in no list), linked worktrees, and
  submodules, unless the source has them too, since a clone starts as its copy. Of a linked worktree also what's staged, which the
  clone's Git folder keeps, and every change when it's inside the clone. Left out: ignored files, files Git was told not
  to look at, and what only the reflog has. Git that fails is listed as work that may be lost.

  A parent's children go first, deepest first; the first failure ends it, and the workers not reached yet stay. A failed
  deletion is kept on the worker that was asked for, until the user keeps the worker (`worker.keep`, or by resuming or
  starting a session there) or deletes it again. A daemon restart goes on where it was, without resuming the workers'
  sessions. Asking again while it goes on joins it. Each step is logged with how long it took.

  **When the record can't be saved,** a deletion isn't accepted, no file is removed after the move (`NotCleared`, tried again by
  the user or the next start), and a worker whose failed deletion can't be forgotten stays shown as failed: a restart would go
  on with it.

  **Files that can't be removed.** While a folder's files are being deleted, macOS's listing of it can skip a run of
  them (seen in 3 of 16 clones of about 100,000 files; not reproduced since), and `remove_dir_all` then fails on a
  folder that isn't empty. So a clone is gone over again while that's the error, up to 50 times. Any other error, or
  the last of those, leaves the deletion as `NotCleared` with why. There's no worker to keep any more, only what's left
  to try again: `worker.clear` in the apps, `piton worker delete <path>`, or the next daemon start.
- **The source's branch after shipping** (`daemon/source_updates.rs`). A merged pull request leaves the branch it went
  into behind in the user's own checkout, which a worker's session can't write. Once the merge is confirmed, the
  workflow's `update_source_branch` asks the daemon (`source_update {branch}` on the channel) to bring it to the
  remote's commit. The daemon takes only the source's default branch and the bases its work relations name
  (`State::base_branches`: Tasks' targets, parents' bases and umbrella branches), since an agent names the branch; any
  other answers `not_tracked`. It holds the source's lock, and works only in the repository the session's project had when
  it asked ("What waits", under "Whose checkout is at a path"). Whatever the source has checked out:
  - on the branch, clean and behind: fast-forward in the sandbox, with the protected-files question below;
  - on another branch, with this one behind the remote: its ref moves forward (`update-ref`, compare-and-swap, on the
    host with hooks off); no file changes, so nothing is asked;
  - without the branch: it's created at the remote's commit, tracking `origin/<branch>`;
  - on it with uncommitted changes, with commits the remote lacks, or checked out in another worktree: `left` as it
    is, with the reason;
  - on it, and the update concerns the user's private files (`.piton/.local/`, `.piton/*.local.*`): `left`, naming the file and the
    command to update by hand, before anyone is asked and whatever `update_protected_files` says. The incoming names decide
    (`private_files::may_change`), so nothing on the disk can change the answer; `.piton/.local` being a link
    refuses too. It's looked at again before the first change, and once approved files are written, which are then put back;
  - the remote no longer has it (it shipped and was deleted): `gone`, nothing to update.

  Each outcome is logged with how long it took, and the workflow reports it in one line. A failure never undoes the
  merge. A pull request merged outside the workflow updates nothing.
- **The project's depot** (`project/depot/`, `daemon/depots.rs`): a bare repository of the daemon's own for each project,
  `git/<project's number>/origin.git` in the state folder, which every sandbox is closed to. It's the only place the daemon
  talks to a remote from, outside the sandbox, with the login the user's Git has: their SSH agent and keys, or their
  credential helper. It's a cache: when it's gone or damaged, it's made again. The first time it takes the history the
  clone has, so that isn't downloaded twice.
  - **Whose it is** goes by the repository that's in the project's folder now, never by the path, and that's looked at again
    before an address is remembered, before a login is asked for, around each command in the clone's sandbox, each transfer,
    and each talk with the remote, and before the daemon changes something in the clone itself (`Site`). The remembered address
    and trust don't stand in for each other: a new clone that's trusted still needs the address confirmed when it's another one.
    What counts as written by agents goes by the user's answer for that very repository. When that answer can't be read,
    nothing is opened or remembered.
  - **Moving commits.** Git's own two ends do it: the daemon's Git starts `git upload-pack` or `git receive-pack` for the
    clone inside the clone's sandbox. So a clone's hooks and settings run only there, and the Git with the login never opens
    a clone as its repository. A push into the clone moves `refs/remotes/origin/<branch>` and brings the tags a fetch would.
    It runs the clone's hooks for received commits, where a fetch runs only `reference-transaction`.
  - **Without a login** (`launch/sandbox/git_login.rs`): everything the daemon runs in a clone (transfers, checkout, the
    hook before a push) runs with SSH agents, Git's credential cache, the keychain, launching apps, and the files of Git
    logins closed (the usual ones, and those the user's settings and `ssh -G` name for this project's remotes: a key in
    `~/.ssh` that isn't used for them stays as the user's configuration has it). That's where it ends, on purpose: a setting
    may hold any command, so a search for every login file it names can't be shown to be complete. A login kept elsewhere is the
    user's to close, and [daemon.md](daemon.md) says which setups are recommended. From the daemon's environment it gets
    only variables known to be for no login (`for_the_project`), and then what the project's tools set. The tools run that
    way too. The user's credential helper is asked there as well, before the tools run and after: when it gives any login, or
    ends in a way that isn't known to mean "none" or "closed", it's refused.
  - **Only login setups Piton knows** (`setups.rs`). Proving any helper, script, or `ssh` setting safe can't be done, so
    there's one list, and the rest is refused before it runs. Each refusal says which setting, where, and what to do instead;
    "Git logins Piton can use" in [daemon.md](daemon.md) has the same text, which a test compares.
    - **Helpers:** `osxkeychain`, `store`, and `cache` from Git's own folder, and `gh`. Git says which of them apply to an
      address (`credential fill` with helpers that only report being asked). Piton then asks each one itself, since Git
      gives the same message for a helper that failed and one without a login.
    - **`ssh`** never gets the user's files, since asking it what applies already runs what they name (`Match exec`). It
      gets a copy (`ssh.rs`) with every setting that isn't known replaced by a mark that starts nothing. `ssh -G` on the
      copy, with the command Git will run, then says which sections apply, marks included, also for each host on the way.
  - **Never in an environment or an argument** of a process, helpers included. The depot's settings are in a file only the
    user can read, in Piton's own words, and the Git that signs in gets a fixed list of variables.
  - **What names a file:** each setting, `ssh` setting, and variable that's passed on is sorted by what it names
    (`project/passed_on.rs`). A file that can hold a login, such as a client certificate's, is closed to the clone.
  - **Settings** are the user's and the system's, as Git resolves them for the source, so `includeIf "gitdir:…"` picks
    the right key. The checkout's own don't sign in. One in a file, or a program it runs, that this project's agents may
    write is refused before it's used, `ssh`'s included.
  - **The address** is `remote.origin.url` (for a push `pushurl`) in the source's own `.git/config`, without what it
    includes. Git in the source has to come to the same one, with `insteadOf` and included files, or it's refused.
    Only `https`, `http`, `ssh`, and folders on this
    Mac are used, after the user's `insteadOf`: for any other address Git would run another program, so it's refused, and
    the depot's Git has every other protocol off. A remote that's a folder on this Mac needs no login, so its end runs in the
    clone's sandbox. Piton remembers the addresses beside the depot (`address.json`) the first time
    it sees them: when a project is opened, or at a launch, before pi starts. Later launches don't look again: an address is
    compared when the depot is opened, before anything signs in. From then on another one is refused in every project until the
    user removes that file, since a command they approved may write the source's settings also where
    `allow_git_control_files` is off (`launch/sandbox/grant.rs`). The refusal lists every difference with both addresses. A
    submodule's changed or new address refuses only that submodule, once it would be fetched; one that's gone stays
    remembered. Nothing is written while something differs.
  - **Programs** (`programs.rs`): `git`, what it starts from its own folder (`git-remote-http`, `git-remote-https`), `git-lfs`,
    `ssh`, and the helpers are looked for as Git does, and run by the full path that was looked at; Git itself starts its own programs
    and `git-lfs`, from the same folders in the same order. One is refused when this project's agents may write it, a link
    on the way to it, or a folder one of these is in, and looked at again after the project's tools ran. A `git` or
    `git-lfs` that's a version manager's shim (a link to another program, or a script) is refused too, and so is such a
    `gh`: it decides itself what it runs. Apple's `/usr/bin/git` only chooses an installed one too. Piton asks
    `xcode-select -p` which, without any variables, and runs that one by its full path; it knows Apple's by the library
    they're linked with. Folders agents may write aren't in the depot's `PATH`, and the folder of Git's own programs comes
    first there, so a helper that starts `git` by its name gets the same one.
  - **Submodules** each have a depot too, with the address in the source's settings (`git submodule init` writes it), never
    the one in the submodule's own, which agents may write. Which ones are fetched follows `fetch.recurseSubmodules`,
    `submodule.recurse`, and `submodule.<name>.fetchRecurseSubmodules`, the user's and the source's, in Git's own order. One without such an address (inside another submodule) isn't
    fetched: when the checkout needs its commit (`submodule.recurse`), creation is refused and says how the user fetches it
    in the source, after a look at the addresses there. The clone's record of the branch moves only after them, so a retry
    still sees which changed.
    One whose login Piton doesn't use is refused only when the commit that's fetched has it fetched: settings decide first,
    then that commit's `.gitmodules`, which can only leave one out. One that can't be read refuses. A helper that was
    asked for it is asked inside the sandbox like the others. A login written into a submodule's own address refuses always,
    fetched or not, like one in the remote's.
  - **Two steps** (`project/remote.rs`): `branch_tip` brings the commits, `prepare_checkout` what checking them out needs (a
    partial clone's content, large files, the look at inner submodules). A source's branch that only moves skips the second.
  - **Git LFS**, when the user's checkouts use it: the depot downloads the files the target needs and the clone lacks, and
    `git lfs clean` in the clone's sandbox stores each under the hash it computes. The checkout then downloads nothing. A
    committed `.lfsconfig` never decides where the daemon signs in: an address it names is refused until the user confirms
    it with `git config lfs.url` in the source. Large files inside a submodule aren't brought.
  - **Pushing** (`push.rs`; submitting through the daemon will be its caller): exactly the approved commit to exactly one
    branch, never forced, to the address Git would push to. The project's `pre-push` hook runs first (`git hook run`), in the
    clone's sandbox; Git LFS's own leaves the upload to the depot (`GIT_LFS_SKIP_PUSH`), which takes the files out through the
    sandbox and checks their hashes. A dropped connection is tried again after a look at the remote, so a push that
    arrived is no error.
- **Updating a checkout.** Two checkouts are updated: a new worker, checked out at the remote's commit of its base,
  and the source's branch after shipping. A sandboxed agent may have worked in either (the worker's clone is a copy of
  the source's working tree, hooks and all), so what Git runs there (hooks, `core.fsmonitor`, and the files they read,
  including ones Git ignores, like husky's `.husky/_/`) may be the agent's. The daemon checks out, cleans,
  and fast-forwards inside the sandbox a launch in that checkout gets (`CheckoutGit`), with every hook on: the user's
  hooks keep running, contained, and no Git that could run them runs on the host. The commits come through the
  project's depot (below), which signs in with the user's Git login; nothing that runs in the checkout has it.
  When signing in fails, creation is refused naming that (`fetch`). Commands that run hooks have no limit. The target is the commit `git ls-remote` reports, never a
  remote-tracking ref an agent could have rewritten. Read-only Git commands and index bookkeeping run on the host,
  with the daemon's own Git:
  - **The daemon's own Git** (`project/git.rs`) is the one place that starts Git on the host, here and for everything
    else the daemon reads in a checkout. What it runs comes from the user's settings, never from the checkout's: no
    hooks (files or `hook.*` settings), fsmonitor, signature checks, external diffs, or textconv. A filter runs as the
    system's or the user's settings have it, unless they include it from a file in the project; one only the checkout
    sets doesn't, except exactly what `git lfs install` writes. So a file under another filter of the checkout's own
    can show as changed once it's touched, until Git run in the checkout refreshes its index. Reading those settings
    costs one more Git process for commands that could run a filter or a hook.
  - It never enters a submodule, which shows by its commit. Uncommitted work inside one (`project/submodules.rs`)
    counts where it matters, deleting a worker and updating the source (there `submodule.<name>.ignore` and `diff.ignoreSubmodules` apply): Git reads the submodule's index and files with
    the checkout's settings.
    When the project's settings add an extension to Git LFS, which would run it, no filter runs.
  - It ignores `refs/replace/` and fetches no object. Content of the update that a partial
    clone lacks is given to it from the depot. Elsewhere it stays missing until Git in
    the clone fetches it: the context panel then shows no diff, the explorer an error for that file, and a change to
    work reported Ready isn't noticed.
  - **A connection that stalls or drops** (`project/remote.rs`): a Git command that talks to the remote and prints
    nothing for 30 s is ended with everything it started, over SSH and HTTPS alike. The fetch goes through `index-pack`
    with `--progress`, so it prints as data arrives (in blocks of about 64 KB: from about 2 KB/s up), and one that's
    still receiving has no time limit. The read (`ls-remote`, then `fetch`) is tried up to three times, 2 s apart, only
    when the connection failed: Git, ssh, and curl's messages say so. A refused login, a missing branch,
    or anything else fails at once, and only a refused login gets the setup advice.
  - An update that changes protected files needs the user, since the sandbox can't write them. For a new worker those
    are its `.pi/` and fnox files that differ from the target on disk or in the index, or are untracked: the worker
    would get files the user didn't run in the source, and pi loads them there. For the source they're its `.piton/`,
    `.pi/`, and fnox files a fast-forward of the checked-out base changes (moving or creating a branch that isn't
    checked out changes no file). Nothing changes before the answer. Creating refuses with `protected_files_update`
    (the new worker is removed): `into` names the checkout (`{kind: "new_worker", source, worker}`), with `upstream`,
    the `target` commit, and the `files`; the client asks and retries with `--approve-protected-files <target>`. The
    source's update asks in the session that shipped (`agent/source_updates.rs`), an approval with a choice: write these
    files, or leave the checkout as it is, and the run goes on either way. Denying leaves it too, by the rule every
    denial follows ("Denied without a reason, the run stops"). An approval of a commit the remote has since moved past asks again.
  - Approved, the daemon writes exactly the approved files itself: each path's blob from the target commit, with
    its mode, or its removal, through the no-follow writer protected writes use, staged with `git update-index`.
    Then the checkout or merge runs in the sandbox with every rule in place, finding those paths done. Nothing is
    lifted, so a hook can't write any other protected file (`.piton/config.local.toml`, which no diff shows). A
    symlink or submodule among them refuses (change it by hand); a source merge that fails puts the paths back as
    they were on disk and in the index, each one even when another can't be, and the error names those.
  - The commit, each tree, and the blob on the way to a file are checked against their hashes; a damaged one refuses.
    For the source, `HEAD` must be in the target's history by the commits themselves, and a removed file must be one
    `HEAD` has, so only what the remote removed is removed. An approval there covers the files the question named: when
    the update changes others by then, it asks again.
  - The user's settings can answer before anyone is asked: `update_protected_files` in `[workers.permissions]` of the
    source checkout's chain. `"allow"` writes the protected files without asking, through the same approval path;
    `"deny"` refuses creation (`update_denied`) and leaves the source as it is after shipping, saying why; `"ask"` or no setting asks. The nearest level that sets it wins; a repository's committed
    `"allow"` counts only once the user trusts the repository.
  - An incoming-PR review of the pi package's `/pr` tools stages the pull request's files, so a worker with one that isn't
    finished or restored has uncommitted changes like any other, also while nobody touched it. Piton reads
    `.piton/.local/pull-requests/<number>/checkout.json`, which pi writes, for two fields: `phase` and `location.root`.
    The record only adds to the list: that a review in
    `rebasing`, `rebased`, `committingFixes`, or `committedFixes` has work that isn't published.
- **`piton tools`:** prints the registry of tools a repository can configure for itself, as JSON. The registry
  (`project/tools.rs`) covers environment managers (mise, direnv, Nix, devbox), agents (`AGENTS.md`, `.agents/`,
  `.pi/`, `.piton/`), and editors (Neovim, VS Code, Zed, JetBrains). Each entry lists the repository files the tool
  reads, as case-insensitive Git pathspecs that match at any depth. Incoming-PR review keeps those files at a
  trusted revision on disk.
- **`--json`:** every `piton worker` command prints its response, the daemon's (`info` builds the same shape itself);
  refusals are typed (`kind`: `exists`, `being_deleted`, `not_cleared`,
  `bad_workers_dir`, `unknown_default`, `invalid_name`, `not_a_repository`, `not_a_worker`, `leftovers`,
  `outside_project`, `invalid_configuration`, `fetch`, `protected_files_update`, `update_denied`,
  `integration_unavailable`, `failed`) with what a caller needs to explain or answer them, and exit 4.
- **One at a time per source.** A creation, or the source's update after shipping, holds its source checkout's lock
  (`daemon/workers.rs`) from its first check to its last change, whoever asked (the CLI, nvim, a session), so two never
  race on one source. Listing doesn't take it, nor does a deletion, except to remove the folders it leaves empty. The control socket and a session's channel call the same operations.
- **From a session.** An agent asks through the pi package's `list_workers` and `delete_worker` tools, which send
  `worker_list` and `worker_delete` on the channel ("The channel to the daemon"). It can't create one by itself: a new
  worker comes with a session (`start_session`). The daemon decides a delete, never pi: `[sessions.permissions]
  delete_worker` (`"ask"`, `"allow"`, or `"deny"`; unset asks; a repository's committed `"allow"` only once trusted)
  answers first, and on `"ask"` the session asks the user (`agent/workers.rs`): once, for this session, always in this project
  (`.piton/config.local.toml`) or everywhere (the global `config.toml`), which saves `"allow"`, or deny. The
  permissions extension leaves these tools to the daemon, so nothing is configured in two places or asked twice.
  - The source is the session's own (its workspace's source); a delete of a checkout that isn't one of that
    source's workers is refused (`not_a_worker`, `outside_project`).
  - Follow-up questions come after the first answer and before anything changes: a parent's children's workers, and
    uncommitted or unpushed work or flagged sessions, which offer "Delete anyway" every time, whatever the settings
    say. Each answer is for what its question showed: when that's different by then, the agent hears `changed`. The agent hears only that the user kept the worker, never of a flag.
  - The questions wait their turn in the session's questions ("Questions" under "The channel to the daemon"); a
    delete the user allowed for this session while its question waited is answered without showing it.
  - Only the wait for the first answer is tied to the agent's connection: closing it withdraws the question. Once
    accepted, the deletion runs to the end, so a session may delete the worker it runs in (the
    question says so); its pi stops, and the worker is still deleted.
- **Creating one** is one operation for every caller: `piton worker create`, the Neovim plugin, and the creation route's
  worker step ("Sessions").

The editor keeps its UI (tabs, picker, dialogs) and calls `piton worker` for the rest.

### pi version

Piton targets pi 1.11.0. pi is pinned in the user's global mise config and bumped centrally across tools, so this
repository doesn't pin pi itself (Piton launches whatever `pi` the workspace's environment resolves); the pi package's
minimum is in `pi/README.md`. The RPC protocol docs (`rpc-commands.md`, `json.md`, `rpc-extension-ui.md`) are
identical on 1.3.0, 1.5.0, 1.5.2, and `main` (checked 2026-11-07, 1.5.2 on 2026-11-11). Differences between
versions that shaped Piton:

- **Stopping pi.** On 1.3.0, a signal that arrives while pi is shutting down after stdin EOF cuts its cleanup short
  (for example a pending OAuth token save). So Piton stops a pi by closing its stdin only, waiting the grace period, and
  only then sending SIGTERM, and SIGKILL after a further short wait. The default grace is longer than pi.nvim's 5 s
  (proposed 15 s) because pi waits for pending work. This sequence is also correct on newer pi, where SIGTERM starts an
  orderly shutdown too.
- **Unrequested exits.** Newer pi exits at once when an extension calls `ctx.shutdown()` while idle (1.3.0 waits for
  the next command). Either way Piton must treat an exit it didn't request with code 0 as "pi ended" (connections exit
  3), not as a crash, in status and notifications.
- **Session writes.** 1.5.0 fixed failed session writes leaving entries in memory that never reached disk. On 1.3.0 a
  failed write can still make the live pi and its file disagree; Piton doesn't depend on the file matching the live pi
  except when resuming after a daemon restart.
- **Prompts sent together.** From 1.5, pi drops a `prompt` that arrives while the previous one is still being
  prepared, after answering it `"started"` (docs/pi-findings.md, "Queued prompts"). So the session task writes one
  `prompt` at a time, from every source (rpc clients, the apps, `start --prompt`), and holds the next until pi
  answered the previous one. Held prompts reach pi even if their client left.

### Workspace roots

Piton's config lists workspace roots (`projects.folders`; `cli/src/apps/workspaces.rs`). There are none by default: until the owner
lists some, `workspaces.tree` and every project request from a `view` client (`session.create`, `project.sessions`,
`project.workers`, `tracker.*`) refuse with "no project folders configured",
and the apps say so. A root is a tree of grouping folders with repositories at varying depth, e.g. `~/Projects/personal/apps/app` and its worker `~/Projects/personal/apps/app.workers/fix-login`
beside it. A **workspace** is a folder under a root that
contains `.git`; Piton doesn't descend into a workspace, so subfolders of a repository aren't shown. Hidden folders are
skipped.

- `workspaces.tree` returns every project under the roots as `{roots, truncated}`: each node is either
  `{kind: "group", name, path, children}` (a folder without `.git` that holds projects somewhere below it; one that
  holds none is left out) or `{kind: "workspace", name, path}`. Groups first, then projects, by name; the roots
  themselves by name too, whatever order the file has them in. The walk reads, in the file's order, at most 20,000 folders and doesn't follow symlinks; `truncated` says it stopped early (a root as wide as `~`), with
  what it found by then listed. The apps search and browse this one tree, so a project is found by name wherever it
  is. Every project request checks its path against the roots (canonicalized first, so `..` can't climb out).
- A repository's workers are in its `<repo>.workers` folder, which has no `.git`, so it's a group next to the
  repository, holding them.
- The roots are the boundary for the apps: there are no typed paths. A user who wants more sets a wider root (`~`).
  `session.create` from a `view` client rejects a path that isn't a git checkout under a root.
- `piton attach` and `piton start` are not limited by roots: they run locally, in a workspace you chose yourself.
  Neither is a resume that `piton attach` starts ("Attaching from pi.nvim").

### Projects

Where sessions start, for the apps' new-session flow (`daemon/projects.rs`):

- A project has a number (`ProjectId`), given the first time its source's folder is seen and never reused; its path and name are facts
  about it. What the apps get names a project as `{id, name, path}`, and they ask for one by its number (`project` below).
  `project.open` and `project.favorite` take its folder instead: one from the roots' tree may have no number yet. The daemon
  checks a project's path against the roots on every request, however it was named.
- `project.open {project}` → a project chosen for a new session: `{state: "trust_needed", needed}` when the user
  hasn't decided its repository's trust (asked before any prompt), else `{state: "ready", project: {id, path, name,
  workflows, tracker, defaults: {checkout, runtime, choice}, first_open}}`. `workflows` is `off`, `not_set_up` (on, but the source checkout has no `.piton/`: a
  candidate for project setup), or `ready`; `tracker` is `available` when there's a tracker or a GitHub forge, and with workflows off when there's a forge.
  `first_open` is true when Piton has never worked in it: no session was ever created there (its `last_used_at` in the state database) and its chat never had a message (a favorite's chat is saved before it's used). Computed under the trust the user gave. Where the flow goes next is its trigger's,
  never the project's, with one exception: New Session's empty prompt on a `first_open` project opens the project's
  chat instead ("Chats").
- `workspaces.tree` lists grouping folders and projects only: workers and the `<repo>.workers` folders that hold
  them are left out.
- `tracker.issues` and `tracker.search` merge the tracker's items and the `[forge]`'s incoming pull requests (open
  ones not authored by the user, read with the forge role's own credential, newest first on Recent and in searches),
  each role read on its own: one that fails is a `problem` next to the other's items. Each item carries its `prompt`,
  the one rule for every client (`tracker::prompt_for`): `/epic <ref> <title> `, `/task <ref> <title> `,
  `/pr <ref> <title> `, or `<ref> <title> ` for an unclassified issue (no Epic Kind label), which the agent classifies
  (the workflow context tells it to), and for what the workflows can't work on: with them off, or on another server than github.com. An item on the configured GitHub Project board (an issue, or a pull request
  added to it) carries `board_url`, its pane on the board, read in the same request (the board item's `databaseId`),
  so the apps show it without another request.

- `projects.list` → `{favorites, recent}`: the host file's `projects.favorites`, by folder name (whatever its case, then by path; the file keeps its own order), and the 10 projects sessions were
  most recently created in (`projects.last_used_at` in the state database, set by `session.create`). Each is `{path, name,
  state}`, `state` `available` or `unavailable` with its `reason` (missing, not a checkout, outside the roots).
- `project.favorite {project, favorite}` → `{favorites, recent}` after the change: adds the project to the host file's
  `projects.favorites` (last, written from the home folder as `~/…`) or removes every entry that expands to it. The project is
  checked against the roots; adding it twice or removing one that isn't listed changes nothing. The apps offer it as
  Add to Favorites and Remove from Favorites in a project row's ⌘K.
- `project.workers {project}` → `{workers}`: the project's workers (`id`, its folder's number, `name`, `path`, `label`, `item_id?`, `base`), the
  listing `piton worker ls` uses, for the prompt's choice of where it runs.
- `project.sessions {project, before?, limit?}` → `{sessions, has_more}`: the project's history, newest first, 20 a
  page: its `stopped` sessions (`{kind: "session", key, title?, checkout, updated_at}`), its archived ones (`{kind:
  "archived", key, title?, worker, updated_at}`: their worker was deleted), and pi's session files in its checkouts (the
  source and each existing worker) that no record has and no live pi holds (`{kind: "file", file, title?, checkout,
  updated_at}`), and its parents' chats whose worker was deleted (`{kind: "chat", chat, name, parent?, updated_at}`:
  `updated_at` is when it moved to History; `chat.restore {chat}` lists it again, `chat.delete {chat}` deletes it with
  its conversation). The next page asks for those older than the last page's oldest `updated_at` (`before`, Unix ms), so a
  session that stops meanwhile doesn't shift it. `session.resume {project, file}` resumes such a file, and
  `session.delete {project, file}` deletes it.
- pi's files (`pi/sessions.rs`, read-only): a workspace's folder is `PI_CODING_AGENT_SESSION_DIR`, else pi's
  `sessionDir` setting (the project's `.pi/settings.json` when pi trusts the project, then the agent directory's
  `settings.json`), else `<agent dir>/sessions/--<path>--/` (the path without its leading `/`, with `/`, `\`, `:` as
  `-`), as pi 1.5 computes it. A shared folder (a custom one) holds other workspaces' files: they're filtered by the
  header's `cwd`. A file's title is its latest `session_info` name, else its first user message's first line; a file
  with no user message is an empty pi's and isn't listed. Only the files a page can show are read.

### Sessions

A Piton session is piton's own: it exists before pi does and after pi stops (`session/record.rs`,
`session/lifecycle.rs`, `daemon/route.rs`).

- **The record:** piton's session `key` (the identity everywhere: the list, watch, send, stop), its owner
  (`standalone`, or `chat {chat}`: a chat's internal session, "Chats" below), who started it (`started_by`: `user`,
  `chat {chat}` for a session a chat's agent started, or `session {session}` for one a standalone session's agent (a
  thread's, or a worker session's) started, "Agents start sessions" below), the project (its
  source checkout), the runtime and reviewers, the title, the tracker item it was created for, its placement, when it was created
  and last changed, its conversation's newest message's time (`message_at`, from its live pi's view, so it outlives
  a restart), and the model and thinking level it runs with (`model`, as its pi last reported them: see Models).
  Saved in the state database (`sessions`; how is under "State database"). Keys are never reused: the daemon starts above
  the largest one a session ever had, a deleted one's too. A project has any number of sessions, in its source checkout and in each of its workers, at once.
  A session exists from its submit on: until then a prompt the user writes is a draft (below).
- **The kind** (`SessionKind`, `Record::kind`, the list entry's `kind`) is derived, never stored: a chat's session is
  `chat`; a standalone one at the source is a `thread` ("Threads" below); one in a worker is a `session`. A source
  session from before threads is a thread at once.
- **The placement** says where the session runs, and so which states it can have, as one sum type changed only by
  `Placement::next(event)`, each result saved before anything else happens:
  - `source {lifecycle}`: the project's source checkout. It's never deleted, so these sessions are never archived.
  - `worker {pending {status}}`: "new worker" was chosen and it isn't created yet; only a first run's states up to
    the worker step (`creating` at `title` or `worker`, `failed` there).
  - `worker {active {name, lifecycle}}`: the worker `<repo>.workers/<name>` exists; any state.
  - `worker {archived {name, file}}`: the worker was deleted; pi's file is kept, not resumable (restoring is #493).

  The `lifecycle` is `creating {run, step}`; `live {file}`; `failed {run, step, error}`; `stopped {file}`. `run` is
  `first {file?}` (it ends by sending the session's draft as the first prompt; `file` once pi saved one) or
  `resume {file}`. pi's file lives in the states that have one, so `stopped` always means resumable. An event a state
  doesn't take is a typed `WrongState` refusal.
- **Drafts** are the unsent text and images of every prompt box, each its own record (`session/draft.rs`,
  `daemon/drafts.rs`, the state database's `drafts`): `{key, text, images, target, updated_at}`, `target` a new session (`{kind: "new_session",
  project: {id, host}, checkout: source | new_worker | worker {name}, runtime, item?, choice?}`, `choice` the model roles and thinking
  level it launches with, see "Models") or a session (`{kind: "session", session}`:
  a live session's composer, a failed first run's prompt). `draft.save {draft, target, text, at}` creates one (the
  key is the client's id for its prompt box, so saves racing the first never make two), saves its text, or, empty,
  deletes it; a save typed (`at`) before the kept one loses, and the reply carries the kept draft. A draft exists only
  while it has text (at most 256 KiB as the agent gets it, `DraftTooLarge`) or images. `draft.retarget` changes a new session's choices,
  checked as a new one is, never its project. The box serializes these changes separately from text saves, including changes while
  a save or image creates the draft. A text edit follows the host's target unless a local choice is pending.
  The box won't submit with an unconfirmed change.
  A message sent from a session's box ends its draft; a session's draft goes with it. An item's first prompt that joins its parent's
  running chat leaves the chat's own draft.
- **A draft's project** is its number with the host that counts it (`project::identity::ProjectOnHost`), which the apps have from
  `project.open` and from the draft. A request names it so, or by a folder, `{path}` (`DraftProject`): the CLI, the daemon's own
  callers, and an app's queue from before projects had numbers ("Client storage"). `daemon/places.rs` finds its source (`target_source`), and
  what's listed, looked up, or created for it goes on with that one look (`drafts::NewTarget`). Another host's number is refused.
  A draft goes only with a message of its own box, or, a new session's, to its item's parent's chat as the first prompt that the daemon
  sends there itself (`drafts::SentDraft`, `goes_to`).
  A queue's folder gets its project at the first save: the only one that had the path, else who is there now. With several, or with
  nothing there, it's a project of its own, whose source row is `unplaced`: no repository found at the path takes that row, and it
  doesn't count as a project that had the path. Its drafts can be read and deleted, not sent. That goes with the queue's conversion (#1191).
- **The order of drafts' changes** is the host's: it counts them (`drafts::Kept`, from zero at each start), so no device's
  clock decides which of two copies is newer. Every request that changes a draft answers what became of it, `{draft, revision}` (a new
  session's with its `project`) or
  `{gone: {draft?, session?}, revision}` (`gone.session` when that session's box has no draft at all now).
- **Drafts reach the apps apart from the session list** (`apps/drafts.rs`), so a pause in typing sends one draft and builds no
  list. After `sessions.subscribe` comes `drafts {drafts, revision}`, every draft but those of archived sessions, which have no box; then each
  change, whoever made it, as a `draft` line with what its request was answered. None is left out and they come in order, so what
  an app has is exact at the last line's count; a connection that fell behind gets `drafts` again. They go before the first list, and the
  changes made by then before each later one: an app has a new session's first prompt before the list has the session. An entry of the list only
  says that its box has a draft (`draft: true`), for its mark, and a list is built for drafts only when a session gets its first one or
  loses it. A session with no title yet goes by its draft's first line, which the app's store puts on its entry
  (`SessionEntry.promptLine`).
- **A box never goes back.** A reply can be handled before or after the line of the same change. So the store (`HostDrafts`) shows each
  answer at once and keeps it over the lines until they reach its count: a box,
  its images, and a new session's choices never go back, and still follow whatever changed since, on any device. A new
  connection starts with no answers. A new session's box whose draft was sent from another device keeps what it shows until the list has
  the session, then becomes it, or empties when a parent's chat took it (`NewSessionDraft`). Images of a message still on its way stay in the host's draft until it's sent; its box
  doesn't show them.
- **References** (`session/message_text.rs`): a message as the user composes it is `MessageText`, a list of parts, each
  `{text}` or `{reference}`, so a reference is always saved, synced, and sent with the text around it. A reference is a sum type by
  `kind`: `{kind: "file", path}`, a file by its path from the checkout's top folder; `{kind: "agent", agent, name}`, another agent
  of the project, `agent` its chat or session (`{kind: "session", session}`) and `name` what it was called when it was chosen; or `{kind: "paste", text}`, a long pasted text (below). Drafts have it, and so do the requests that send a
  message. pi takes and keeps only text, so where a message goes to pi the daemon writes each reference into it: `[file:
  cli/src/main.rs]`, as pi.nvim does, which the pi package's `file-references` rule explains to agents, and
  `[agent: #12 Fix login, session:87]`, with the address that `send_message` and `read_conversation` take, which the messages extension's note
  explains. From there on it's text: in the
  queue, in matching a send to pi's message, and in pi's file. The same module finds references in a text again: when a queued
  message is opened for editing, and for a user's message item and a queue entry, whose `references: [{written, reference}]` say what in
  their text is one. The apps never know how one is written. A path's own brackets may nest (`app/[id]/page.tsx`); pi.nvim's references to
  lines (`, line: 3`) stay text.
- **Pastes** are written as a fenced block on lines of its own, a line break added where the text around one has none. The fence is longer than any run of
  backticks in the text, so nothing in it ends the block, and the text stays exactly as pasted. The info string's last word is
  `pasted`, which tells the block from one the user typed: `rust pasted` for code in a language the core knows, `pasted` for other
  code, `text pasted` for the rest. What's inside, a file reference or another pasted block, is the paste's own. A draft's size
  limit counts it as written.
  - **Code or text** (`code/detect.rs`): the daemon adds `content` to the reference, `{kind: "text"}` or `{kind: "code", language?}`; an
    app never says it. It's a guess for the block's look, and never changes the text. JSON is parsed whole. Otherwise the first 8 KB
    are parsed with the highlighter's grammars, and the language with the least in errors wins, if it has declarations, calls,
    and blocks. Lines of plain words make it text first, since prose about code can parse. YAML goes by its lines, and Markdown is text.
  - **After a prompt template's name** pi splits a message into arguments, which would lose the paste's line breaks. The pi
    package's `template-pastes` extension quotes each pasted block right before that, so it arrives whole.
- **Images** (`session/attachments.rs`): a draft's `images` are `[{id, mime_type, size}]` in order, each a file in
  the state folder's `attachments/<draft key>/<id>` (owner-only). `draft.attach {draft, image, target, mime_type,
  data, at}` adds one (base64; PNG, JPEG, GIF, or WebP, what pi takes; at most 20 MB and 10 per draft, refused typed
  otherwise) under `image`, the client's id for it (1 to 64 letters, digits, `-`, `_`), creating the draft when it has
  none; sent again with an id the draft lists, it adds nothing and replies with the draft. `draft.detach` removes one;
  an image or a draft already gone is done (the draft as kept, or none), so a removal sent again settles too.
  `draft.image` returns one's data. Text saves leave them alone. They go to pi in its
  `images` field with the message: a live session's when `session.send` names the box's `draft`, a new session's
  first prompt (and every retry of it) from its draft. They're deleted with their draft (sent, emptied, deleted, its
  session gone), and at start the daemon deletes the files no kept draft lists. A first prompt of images only gets the
  title "Images": the title model takes text.
- **Creating** (`session.create`) takes a saved new-session draft (`{draft, expected}`: the apps' submit, refused
  if the target changed since the choices were displayed) or a target and the
  first prompt (`{target, text, title?}`: `piton start`, and a chat's agent). It checks the project (roots for
  the apps, a checkout, trust: `trust_needed` creates nothing) and what its item starts ("Parents start in their
  chat" below) before it saves anything. Then the record at its first step, its item, and the prompt as the session's
  draft (its prompt until it's sent) are saved together, so no list has the session without them. A saved draft
  stays the user's until then, and is kept when the creation is refused; a prompt given directly is never a
  new-session draft, so a refusal leaves nothing. The title is the request's, else the item's. A session in an
  existing worker is for the worker's item, whoever asks (#659): a target with no item takes it (as the relations
  record it, else titled by the worker's label), and one naming another item is refused (`item_mismatch`). The draft's
  `choice` goes with the first run (`Run::First`, or a pending worker until it's created) to its launch.
- **Models** (`pi/models.rs`): a first run's `choice` (`{model?, thinking?, reviewers, titles?}`)
  launches pi with `--provider provider --model id` and `--thinking level`, also on the file a failed first run's pi
  saved (pi takes `--model` over the file's own). A session keeps the model it runs with for its whole life: its
  record holds the model and thinking level its pi last reported (`get_state`, read after every command that can
  change them and after each settled run), and every resume passes them, so pi never picks another (left to itself,
  pi restores a file's model only when that provider counts as logged in at that moment: docs/pi-findings.md,
  "Resuming a session's model"). A model that isn't available fails visibly: its prompt is refused. A record from
  before it kept a model resumes with its file's last explicit choice. pi starts a replaced conversation
  (`new_session`, `switch_session`, `fork`, `clone`) on its launch's model, so the session task sets the session's
  model and level on it again (or a changed default's, for a chat that follows it: `chat.choose` under "Chats"). A failed first run changes it with `session.choose`, so a model that's gone can be replaced before the retry. If pi is
  still alive after refusing the first prompt, the retry applies model and thinking by RPC first. A live
  session takes a complete choice with `session.choose` too (the apps send every pick and profile this way): its pi
  takes Main's model, then its level (pi's `set_model` and `set_thinking_level`, which record the change in the
  session's file and never in pi's settings) from its next turn, resolved as the retry resolves them, and the record
  takes the reviewers; titles don't apply once it runs. pi refusing the model stops it before the level and reviewers.
  `session.set_model` and `session.set_thinking` change one of them.
  Main and fixed reviewer `model` values are either the configured name (string, thinking separate) or an
  exact app selection (`{provider, id}`). A configured name with several slashes needs Pi's longest registered
  provider prefix. For main, the shared provider probe runs with the launch's trust, environment and extension
  flags before launch or retry. The status extension sends `piton:providers` privately to the session task at
  startup. Before the first prompt, compare the running model with the longest matching prefix in that list:
  a package might have loaded since the offline probe. Stop on disagreement or missing information.
  A single slash already has only one possible split. Never reparse an exact pick.
  `reviewers` is a list of `{kind: "follow", thinking?}` and `{kind: "fixed", model, thinking?}`, wherever it's kept and
  sent. It has exactly one entry until a review can run several (#39): another length is refused where it's set, in a
  file as in a request, so nobody believes that more than one reviewer looked. The record keeps it after
  launch. Every review reads the current selection over the agent channel and follows the invoking pi context
  unless overridden. For extension providers a separate process runs the shared title lookup in the invoking
  workspace using its trust and extension flags. It returns one entry file, not credentials. The reviewer starts
  with automatic extension loading off. It verifies registration and the selected model and request destination
  (including any URL from authentication) before sending the prompt.
  A correction keeps the same launch. To run several, `Reviewers` becomes a longer list; its fixed length makes every
  place that counts on one stop compiling.
  `models.list` lists what a session can use, with its project's profiles (`[models.profiles]`, for a session as
  for a new one's target): a live session's from its pi (`get_available_models`); otherwise
  the same `providers.mjs` probe loads extensions with the launch's trust and the user's own extension flags, without
  Piton's pi package (it registers no provider, and loading it takes most of a listing's time),
  and answers pi's available models (providers with credentials, extension providers included) and the model and
  level pi would start with. Both lists include provider names before credential filtering so a signed-out provider
  keeps its name in configured choices. The probe result is cached per pi installation, workspace, runtime, trust, arguments and launch
  environment (without the Claude Code socket folder, which every launch picks anew), until a file that can change it changes: pi's settings, packages, extensions, `models.json`, the
  project's `.pi/` settings and extensions, and `auth.json` (its modification time; the daemon never reads it). A new
  worker's models are its project's. Each model carries the levels it supports, as pi's `getSupportedThinkingLevels`
  decides them.
- **The steps** run in order, each reported in the session list as it runs: `title` (skipped when the
  session has one; else made from the draft, `pi::title`), `worker` (only for a pending worker: `create_worker` named
  `Naming::Item` from the item, else `Naming::Title`, with the item as the worker's `item_id`; the placement becomes
  `active`), `launch` (pi in the checkout, named with the title through `--name`, so naming can't half-fail apart from
  the launch; done once pi names its session file, which the state keeps), `prompt` (the draft through the session's
  prompt queue; pi's answer decides it). Then `live`, and the draft is gone.
- **The worker step's limit** counts only its work on this Mac: waiting for the project's other worker operations and
  reading the remote don't count (`WorkerPhase`). While the remote is tried again, the list's state carries
  `retrying {host, attempt, attempts}` next to `step: "worker"`, and the apps say "github.com isn't responding, trying
  again (2 of 3)". It's never saved.
- **Failing:** a step that fails or times out (worker 5 min, launch 60 s, prompt 30 s; the title has its own 30 s; a resumed pi's loading has 20 s of its own, and that of a
  first run tried again on its file 30 s)
  leaves the session `failed` at that step with a typed error (`title`, `worker` with the worker refusal, `trust_needed`,
  `launch`, `prompt`, `timed_out`, `stopped`, `interrupted`, `file_in_use`) and the message, keeping a first run's prompt (its
  draft) to edit; clearing it clears only the text. `session.retry` runs again from that step, with the answers the failure asks for
  (`approve`: the commit whose protected files a new worker may write). A failed `prompt` whose pi has since ended retries
  from `launch`, on pi's file when pi saved one.
- **Failed starts** reach someone, whatever the step and whether the worker exists (`session/failed_start.rs`,
  `daemon/failed_starts.rs`). Every way into `failed` calls `start_failed`, which decides who handles it (`Handling`):
  - **The user, told at once** (a notification, and the session unread) when they started the session, when no agent is there
    to retry it, when only they can settle it (`Remedy::User`: trust, protected files, invalid configuration, an
    integration that isn't installed), or when it was retried already, by anyone.
  - **The agent that started it** otherwise: an Epic's or parent Task's chat, a project's chat, a thread, or a worker's
    session. Its `start_session` said the session started, so it's told when that proves wrong. It may retry the start once, in place, with `retry_session {session}`
    (`session_retry` on the agent channel). When it hasn't within 5 minutes (`AGENT_WAIT`), the user is told: that one
    rule covers an agent that's busy, stopped, never ran, or left it.
  - **One agent at most may retry** (`Daemon::retrying_agent`), so two never compete: the starter while the session has
    never run, and none once that starter is gone (deleted, archived, or its chat in History). A session the user started,
    or one that ran before and couldn't resume, is the managing chat's: a starter that's no manager isn't woken for a
    resume of what it started long ago.
  - The managing chat gets a notice of every failed start, saying which of these it is ("Messages between agents").
  - **The agent's retry** is refused for a start that isn't its to retry (`not_yours`, by the same rule), one that isn't failed, one retried already, and one that's the user's to settle; it never carries an approval.
    It asks nothing, since the start was approved, but respects `start_session = "deny"` and `max_working`, and a refused
    one isn't used up.
  - **A session a client stopped before it was ready** is `failed` with `stopped`, and no one is told.
  - What's kept (`failed_starts`: when the user is told, that they were, or that it was retried) lasts until
    the session is live or discarded, so a daemon restart neither forgets to tell the user nor gives a second retry. It refers to its
    session, so nothing is kept for one that's gone, and no one is told when the session is deleted as its start fails.
- **pi ends** (a stop, an exit, a crash): `live` becomes `stopped`. A run still going fails at `launch`.
- **The daemon shuts down:** its pis end, but each record keeps its state. At the next start, a `live` session resumes
  on its own (a resume run on its pi file; a failure shows as a failed resume), as does one that was still resuming, and
  any other `creating` one is `failed` (`interrupted`) at its step, so a retry continues it; it's reported then, as any failed start, not at the
  shutdown. So a restart brings back what was running, and what was
  stopped stays stopped. At a macOS restart or logout every process is signalled, pi often a moment before the
  daemon, so a pi that exits by itself counts as ending with the daemon when the shutdown begins within 10 s of it
  (`EndedWithDaemon` takes it from `stopped` back to `live`, unless it was resumed meanwhile), or after the shutdown
  began. A stop a client asked for is never kept this way.
- **Stopped isn't dead:** listed under its project, and `session.resume` runs `launch` again on its pi file, in its
  runtime, keeping its key and title. A resume whose file another session's pi holds (pi switched to it there) is refused
  (`file_in_use`), so two pis never write one file.
- **A worker is deleted** (through Piton, by any client; or found missing at daemon start, before the restart
  resumes, or by a resume's launch): its pis and steps end first, then each of its sessions takes `checkout_deleted`.
  One with a conversation (stopped, live, resuming, or a first run pi saved) is `archived`; one without (a first run
  pi never saved) is removed. A pending worker isn't created yet and is untouched. A source session can't
  take the event. Until the worker's files are gone, the list shows its sessions as `deleting`, whatever their own
  state; after a deletion that failed as `delete_failed {message}` (stopped under it), and after one that left files as
  `clear_failed {message}` (they can't resume); none of these is in the record. With "Delete
  Sessions Too", the ones the confirmation listed are deleted instead, each with its file unless another session or a
  chat has that file too (`archive_worker_sessions`, `daemon/route.rs`).
- **Removing pi's file** goes through `daemon/pi_files.rs`, for a session, a chat, a worker, or a file in History: it stays while
  another session or chat has it, by the file and not its path, since an extension can switch a session onto another's.
- **Discarding** (`session.discard`): a failed first run is removed (a first run pi saved stops on its file
  instead). A failed resume goes back to `stopped`. A worker it created stays: deleting it is the worker's deletion.
- **Deleting** (`session.delete {session}`) removes a session for good: its record, its draft, and pi's file. Not
  while it's live or creating (`WrongState`: stop it first). `session.delete {project, file}` deletes a pi file of the
  project's History that no record has; refused when a record holds it, by any path (`recorded`), a live pi holds it
  (`file_in_use`), or it isn't a pi session file directly in one of the project's checkouts' session folders
  (`not_a_session_file`). The apps always confirm first.
- **Renaming** (`session.rename`) works in any state; a live session's pi gets the name too (`set_session_name`).
  pi's own name changes (`/name`, an extension) and its session file changes (`switch_session`, `new_session`, `fork`,
  `clone` inside the session) follow into the record.
- **Every pi is a session's.** The daemon launches pi only for a session's launch step, so every live pi has a
  record. `piton attach` joins sessions and never launches one ("Attaching from pi.nvim").
- Each session's route operations run one at a time.

The daemon also keeps one task per live pi: its workspace, process, pi's session id and file (from `get_state`,
refreshed after `switch_session`, `new_session`, `fork`, `clone`), status, connected clients, writer, pending dialogs,
and the session view (below).

### Chats

A chat is a standing conversation the daemon keeps about one subject (`cli/src/chat/`, `daemon/chats/`). It's opened, not
created: it exists for its subject, and its pi starts on its first prompt, through the creation route ("Sessions").
The project's chat discusses, files work, and starts sessions, fire and forget: it doesn't follow or manage them;
threads ("Threads" below) are its focused siblings at the source. Only a parent's chat manages.

- **Subject** (`ChatSubject`), a sum type: `app` (Piton itself); `project {project}`; `parent {project, item}`, an Epic or
  parent Task the project's relations record (anything else is refused, `not_a_parent`); `scope {scope}`, only the room for
  it: nothing opens or shows one yet (#1089). The project is `{id, name, path}` as sent to the apps, its number as asked for, and
  its source's path for an agent. One chat per subject (the state database's `chats`: the app's, one for each project, one for
  each item of a project, one for each scope). Its number is never given to another chat, also after it was deleted.
- **Whose it is:** its project's, by number, whatever repository is in the folder ("Projects and folders"). It starts,
  resumes, and reads its configuration only where its project's own repository is (`Daemon::chat_source`), or where the user
  moved it with a link left behind. So two projects that had one folder each have their own chats, memories, and archives,
  and find them again once their repository is back. While the configuration can't be had:
  - **gates** it decides all wait, and changing one of a chat that follows it is refused: the others would be kept as a guess;
  - **an agent's memory writes and history search** are refused while another repository is there, since the settings may
    forbid them. The user's own memory edits aren't. A file that can't be read leaves the defaults;
  - **no rotation** by the gap or the budget while another repository is there.
- **Where it runs:**
  - the Assistant: Piton's own folder, `$XDG_DATA_HOME/piton/chat` (else `~/.local/share/piton/chat`; `chat` beside
    the state folder when a debug build's socket is moved), outside the state folder the sandbox closes, made a Git
    checkout of its own once (every session runs in a checkout); sandboxed;
  - a project's chat: the source checkout, sandboxed;
  - a parent's chat: the parent's worker, the source's worker whose `item_id` is the parent's item when one exists,
    else a new one the route's worker step makes from the item (`Naming::Item`, so its base is the parent's branch);
    in the project's default runtime. It may commit small changes there.
- **Its sessions are internal:** created with the chat as their owner (the route's `Caller::Chat`), they're left out of
  `sessions.list` and its groups, the recent projects, `piton attach`'s join, and a project's History. Every pi file
  of every chat's chain is the chat's: History leaves it out, and resuming or joining one by its file is refused
  (`chat_file`). The chat's session key comes back in `chat.open`'s entry, and the per-session requests (watch,
  answer, decide, abort, models, retry) work on it as on any session. Stopping, resuming, and daemon restarts work as
  for any session.
- **The chain:** the chat's pi files in order (their `conversations` rows, "Sessions and conversations"), each with its place, when it started, when its last message was
  (`last_message_at`, from the session's `message_at` while it's current, so a new file starts with none), when it
  ended, and whether the archive has it. The daemon follows the session's pi file (`pi_identity`): a new file closes
  the current link and starts one. Back on an earlier file (an extension, or Piton stopped between two saves), that link goes on
  as the last one, in a new place, and leaves the archive until it's closed again. A file another chat has (an extension
  switched pi to it) doesn't join the chain. A link closed without a message was never written by pi (pi writes a session's file
  at its first run) and is dropped. `pi --session` on a file that doesn't exist yet starts an empty session on that
  path (`docs/pi-findings.md`), so a restart between a rotation and the next prompt keeps the link. Each link records
  why it started (`reason`): `idle_gap`, `token_budget`, `clear`, or `pi` (pi's own new conversation,
  such as an extension's); the first link has none.
- **Rotation** (app and project chats, `chat/rotation.rs`): the daemon sends pi `new_session` (`ViewCommand::
  NewConversation`, refused while pi works, holds a prompt, or has queued messages) when the current link has a
  message and one of these holds:
  - **Budget:** at `agent_settled` with nothing queued, a chat's session asks pi's stats (`get_session_stats`) and
    reports its context; past `context_budget` in tokens, it rotates. With `context_budget = "window"` (the default) it
    never rotates for size: pi compacts near the model's window (`chat::Budget`).
  - **Idle gap:** before a prompt to an idle (or stopped, resumed first) session, when the gap since the current link's
    last message passed `idle_gap`.
  - **Clear Context:** `chat.clear`, at once (refused while it works: `busy`).

  A session with no message never rotates, so one rotated at the budget isn't rotated again by the gap before its
  first prompt. A parent's chat never rotates (one session, with pi's own compaction); clearing it is refused
  (`no_rotation`).
- **Archive** (app and project chats): a closed link's turns (each user message and the assistant text after it, from
  its active branch; tool calls left out, `chat/archive.rs`) go into a full-text index in the state database
  (`chat_archive`, FTS5), off the loop; a link left unindexed (the daemon stopped first) is indexed at the next start.
  pi's files are only read.
- **Essential memory** (`chat/memory.rs`): one Markdown file per chat in the state folder (`chats/<id>/memory.md`), a
  list item per entry with its source in a trailing comment (`source=user`, or `source=session file=<pi file> turn=N`)
  and when it changed. Changes are per entry (`add`, `replace {id}`, `remove {id}`), so the user's edit and the
  agent's never overwrite each other. Its size is estimated as characters ÷ 4; past the budget, reads carry a
  `warning`, and the agent may shrink it but not grow it (`over_budget`). With `write_mode = "manual"` every agent
  write is refused (`manual`); the other modes are the chat extension's behavior.
- **Settings:** `[chats]` ("Config files" in `docs/daemon.md`), read at each decision: the global file for the app's
  chat, its project's chain for the others.

**The list** (`daemon/chats/list.rs`): the `sessions` broadcast carries `chats`, the app's first, then by name: `{chat,
subject, name, parent?, session?, message_at?, favorite}`. `name` is the daemon's: "Assistant" for the app's, "‹project›'s
agent" for a project's (a bare apostrophe after a name ending in "s": "Notes' agent"), a parent's own title.
`parent` is a parent's kind (`epic` or `task`): the relations', else the one kept with the chat when it was started or
opened. `session` is its session's list entry while it has
one (a chat's session is listed nowhere else). `message_at` is its newest message across its chain. `favorite` marks a
project chat whose project is in `projects.favorites`. The list has the Assistant, every chat the state database keeps, a chat
for every favorite project and every project with a session of the user's that isn't archived, and a chat for every
Epic and parent Task the relations record that isn't Done or Canceled (a Status nothing has said counts as going),
saved (no pi starts) at start, after each configuration change, and after the relations change, so a favorite, a
project worked in, and a recorded parent are always listed (`ensure_listed_chats`); a new session of the user's saves
its project's chat at once. The list is sent again when a chat is opened for the first time, gets its session, or its
chain or last message changes. Its groups are headed by the parents' chats ("Session list" under "Session view").

The `view` protocol's requests:

- `chat.open {subject}` → `{chat, subject, session?, settings, memory: {size, budget, warning?}}`: `session` is its
  session's list entry once it has one. No pi starts. Refused while another project's repository is in the folder. A parent's item is checked as a new session's item is
  ("Parents start in their chat"): an Epic the tracker names opens before its first `/epic` run records it; a plain
  Task is refused (`not_a_parent`).
- `chat.send {chat, message_id, text, mode?, draft?}`: the first message creates the session (`{session}`, or
  `{trust_needed}`); later ones resume a stopped session, rotate after the gap (only before a prompt to an idle
  session), and send with `mode` as in `session.send` (`{session, sent}`, `sent` that send's reply, with its point, and what became of the box's draft, as `draft.save`). The apps send every message of a chat's
  session this way (their outbox records the route), so the gap rotation applies whichever device sends.
- `chat.stop {chat}`; `chat.clear {chat}` → `{cleared}`.
- `chat.set_gates {chat, gates}` → the chat's view: `gates` has the ones the user changed (`{plan?, submit?, ship?}`), put over
  the parent's chat's gates as they are now, not as an app's list showed them ("Gates"); kept until the user
  changes them; its sessions read them. A parent's chat's entry and `chat.open` carry its gates (its own, else the
  configured defaults with `ship` waiting). The Assistant's and a project's chat drive no work of their own, so they have none: no `gates` in
  their entry, `chat.set_gates` refused (`no_gates`), and their session follows the configured defaults.
- `chat.choose {chat, models, over?}` → the chat's view. `over` is the default the app showed when the user changed a part of
  it: refused (`default_changed`) when the default is another now, or the chat has its own models, so no other part is kept as the user's own unseen. `models` (`chat::models::ChatModels`, `Chat.models`, saved apart from
  its chain) is `{kind: "own", choice}`, a whole choice as `session.choose`'s, kept until the user changes it, or
  `{kind: "default"}`: the chat follows `[sessions.defaults] models` of its project's configuration (the global file for
  the Assistant), which every chat does until the user chooses. A chat's entry and `chat.open` carry `models: {chosen,
  default}`, `default` being what the configuration says now.
  - **A choice applies at once:** a live session takes it from its next turn (through `session.choose`), a failed first
    run at its retry, a stopped session when it resumes, and the next session the chat starts launches with it. A
    `session.choose` on a chat's session makes the choice the chat's own.
  - **A changed default** reaches a chat that follows it at its next conversation or resume, never in the middle of a
    conversation: `Daemon::next_models` says what the session takes. A rotation passes the default's model and level
    with `NewConversation`; the session task sets them once pi replaced the conversation (pi starts it on its
    launch's model, see Models) and answers only when pi has them, so the prompt that caused the rotation runs on
    them. A resume passes them as `--model` and `--thinking`, which win over the model its file last used, whoever
    resumes it: a message, another agent's message, a daemon restart. The record takes the reviewers either way.
  - **What the default leaves unset** is as a new session there starts (`list_models`: pi's default model, a named
    model's own level), never what the last conversation ran on. What an own choice leaves unset stays the session's.
  - **A live chat's model list** carries `chat_default`, the default complete as above: the list is the running pi's, whose
    own default is what the session runs on.
  - **What can't be found out keeps the session's model:** a configuration that can't be read, or a lookup that fails at
    a rotation; it's logged. A model the running pi refuses leaves a notice in the conversation.

  `models.list {chat}` lists them: its live session's pi's, else where it runs (the app's folder, the project, a
  parent's worker, or the project before it has one). An agent's start of a parent's unused chat makes the
  models the user named (a profile, a model, a level) the chat's own, and leaves it following the default when they
  named none.
- `chat.memory {chat}`, `chat.memory_change {chat, change}` (as the user), `chat.memory_source {chat, entry}` →
  `{turn}` (the exchange an agent's entry cites, capped like a history read) or `{}` for an entry the user wrote.

**One conversation across sessions** (`daemon/chats/history.rs`): a chat session's view is the whole chain, so the
apps scroll a chat with the paging any session has. Each file of the chain numbers its items in a range of its own
(its place in the chain, `session::chat_base`), so an earlier file's items sort before a later one's. The snapshot's
window is the current file's; its `first_id` is the range's start, so a session with no messages yet still pages back.
`conversation.history` on a chat session pages past the current file into the earlier ones, newest first, rebuilding
each from its entries; its images are numbered in its range too and `session.image` reads them from the file (see
"Images"). Between two files a `rotation` item (`{started_at, reason?}`: when the newer file started, and
why) sits right before the newer file's first item. A session the chat extension started with earlier exchanges
carried over shows them as one `carry_over` item (`{exchanges: [{user, assistant}], ended}`), from the extension's
message details, not its text.

A chat session's agent asks over its channel (`agent/chats.rs`, `{type: "chat", op}`, pi's process only):

- `{kind: "state"}` → `{chat, subject, settings, previous?: {file, ended_at}}`: `previous` is the latest closed link
  with a message, from the saved chain, so the extension learns it after a restart too.
- `{kind: "history_search", query, after?, before?}` → `{hits: [{file, turn, at, snippet}]}`: ranked by `bm25`, each
  word of the query a term (its own syntax never applies), capped by `history_search`'s `results` and `result_length`.
- `{kind: "history_read", file, turn, around?}` → `{turns}`: at most 9 turns around `turn` of one of the chat's earlier
  files (`not_in_chain` otherwise), each side capped at five hits' worth.
- `{kind: "memory_read"}`, `{kind: "memory_write", change}`: the entry cites the session's current file and turn.

A refused op answers `{type: "chat_refused", error}` (`error.kind`, and a memory refusal's own kind nested as
`error.error`), apart from the channel's `refused`, which means the request wasn't handled at all.

**The chat extension** (`pi/extensions/chat/`) is the chat's side in pi. A session's `facts` carry its `owner`
(`standalone`, or `chat {chat, subject}`, from the record at launch); the extension registers only in a chat's session,
with the settings `state` answers:

- **Stamp** (every chat with `timestamps`): the user message gets `[date time offset, gap since the last message]` through
  pi's `input` hook, never the system prompt. What the queue extension takes is stamped when it's handed over. pi
  keeps the stamp in the message; the daemon takes it out wherever it shows or matches what the user typed (a chat
  view's user items and carry-over, the queue's hand-off), through `chat/stamp.rs`, its only reader of the format.
  `pi/tests/fixtures/chat-stamps.json` holds the format's cases, which both sides test.
- **Carry-over** (rotating chats): a session's first run adds a visible `piton-chat-carry-over` message with the
  previous file's last exchanges, capped and dated. `previous` is asked at the first prompt, not at startup: pi starts
  a new session's extensions before it answers `new_session`, and the chain records the rotation only after that
  answer; `chat.send` sends the prompt only once it has. Whether to add it is decided from the session's own entries.
- **Essential memory** (every chat): read at each prompt into the `<piton>` section with each entry's id and source;
  `remember` and `forget` follow the write mode (`always-ask` asks for an approval; `manual` has no tools).
- **History** (rotating chats with search on): `history_search` and `history_read` over the ops above. The search
  matches words, not meaning (meaning-based search is #740).
- **Role** (every chat, `role.ts`): a `<piton>` note on what the agent is for, by its subject. The Assistant helps with
  Piton itself: it answers from Piton's MCP server (built into every session, "MCP server" in `docs/daemon.md`) and changes
  configuration only through its `set`; its session loads no workflows (below). A project's chat is the project's
  agent: it discusses what to build, files work, and starts sessions the user asks for; it never implements, and by
  default it writes nothing in the repository outside `.piton/.local/` (an instruction, not a sandbox rule), unless
  the user asks for a small change committed directly. Its role is the user's to change: `PROJECT_AGENT[.local].md`
  at any `.piton/` level replaces Piton's text (one line stays: it starts sessions, which implement), and
  `APPEND_PROJECT_AGENT[.local].md` adds to it; both render as the user's own content, read at each run. A thread
  takes the same text under its own heading, with `THREAD[.local].md` and `APPEND_THREAD[.local].md`. A parent's
  chat, headed "Your role: manager of Epic #427 ‹title›" (or of a parent Task, from the facts' `subject.parent`), manages its Epic or parent Task: it runs the
  parent's workflow and, once the user asks, drives it (the workflows' `references/driving.md`: starting Tasks within
  the grant and the limit, answering children's questions, starting what each Done unblocks, finishing the parent).
  The project's and the parent's roles say the project's earlier work is in its tracker and forge.
- **A planned Task reports to its parent** (the workflows' `deliverable/planned-task.md`): once a gate has answered
  `continue`, it asks its parent with `send_message` where it would ask the user, and tells it about a blocker and
  what it delivered. A parent's reply that cites its plan or relays the user's decision settles the child's question
  (the `messages` note); it never passes a gate.
- **Long-run safety net** (rotating chats with a budget in tokens; none with `"window"`): at `turn_end` of a turn with
  tool calls past `context_budget`, a `compaction`
  entry keeps that turn and replaces what came before with the extension's own summary. pi reports it only as
  `entry_appended`; the session's view rebuilds from entries on it, as after `compaction_end`.

**Parents start in their chat** (`daemon/chats/parents.rs`, every caller): a new session with an item
(`session.create`, `piton start`) asks what the item starts. The relations' recorded kind decides first (an Epic or
a parent Task starts its chat; a Task, a session); an item they don't record is looked up in the tracker by its
reference, or its link when it has none, as the tracker step's own search does, and only an Epic starts its chat. An
item with neither (named by its ID alone), or a project with no tracker, starts a session. A tracker that can't be
read refuses the creation (`item_unreadable`, naming the item): starting a session would break the rule.

- **An Epic's or a parent Task's item:** its chat is opened (saved when new) and the first prompt is sent as its
  message, which makes its session where the chat runs (the item's worker, made or reused). The reply is the chat:
  `{chat}` to the apps, which select it; `piton start` prints it. A saved draft goes once the chat has the message; a
  prompt given directly is only the message. A chat's own session is never rerouted, since it is the parent's chat, and
  neither is an agent's start, which has decided this already: both are created with `create_own_session`, which
  doesn't ask.
- **A started Epic is listed before its agent records it.** Its chat keeps the kind its item was found to be
  (`Chat.parent_kind`, `chats.parent_kind`), saved with the chat before any list has it, so its group is in the list
  while its worker is still being created, and stays when the worker or the launch fails and nothing ever records it.
  Once the relations record the parent, they decide its kind, title, and children; the group is the same one, in the
  same place.
- **A session whose work becomes a parent's** becomes the parent's chat's (`move_into_parent_chat`): it starts an Epic,
  converts its Task into one, or records its Task as a parent Task (its accepted plan lists subtasks). It's the session
  whose workflow tool recorded it (`workflow_entity_started` or `_changed`), never another one with the item. The
  session's owner is the chat, its pi file the chain's first link, and the models it runs with and its gates the chat's
  own (gates the user already set for the chat stay; the session's `ship` doesn't come along, since it wasn't chosen for
  the parent: it waits). Its worker is the parent's from then on, whatever it was made for
  (its recorded item), so deleting it retires the chat. It leaves the session list, and the group shows the
  chat. pi decides whether it's a chat's session at load, so it restarts on its file
  (`StopReason::Restart`) once the session is idle, waiting up to 30 minutes for a run to end; a stopped session
  resumes as the chat's. A client attached through `piton attach` loses the session at the restart and can't join it
  again: a chat's sessions aren't joinable. A parent whose chat was used already (a session or a conversation) is left
  alone; a chat only listed so far takes the session.
- **What doesn't move:** a thread that starts an Epic, since an Epic's chat runs in a worker of its own (the chat makes
  one at its first message; a thread whose Task becomes a parent Task does move, and goes on at the source); a session
  that restores a parent it wasn't made for, as a child's session does to start its own work; one that resumes a parent
  already recorded; and another chat's own session.
- **An Epic already in progress:** its chat is listed at once (⌘T, and as its group's head), with no pi; its first
  message starts pi in the Epic's existing worker. Its earlier standalone sessions stay ordinary children of its group.
- **Done: the worker is deleted.** A parent's chat runs in the worker made for its item, so deleting that worker
  means its work is done: once its files are gone, the chat moves to the project's History (`chat::Place::InHistory`,
  `chats.retired_at`), out of the list and ⌘T, and the daemon doesn't list it again for its record. Its session is
  archived with the worker's, even with "Delete Sessions Too" (the conversation is the chat's), and
  `worker.delete_check` names the chat (`chat: {chat, name, now}`). From History, `chat.restore` lists it again (its next
  message makes a new worker for the item and carries the conversation on there), and `chat.delete` deletes it for
  good: its pi files, memory, archive, its sessions' records, and its rows. A listed chat isn't deleted, nor one
  whose session runs. Using the chat again (`chat.open`, its item's Start, a `chat.send` such as an outbox's) brings
  it back to the list, as Restore does, so a chat never runs unlisted. Deleting the worker deletes its children's
  workers too (see `piton worker delete`): a child parent Task's chat moves to History with its own.

**Agents start sessions** (`daemon/session_starts.rs`, `agent/session_starts.rs`, `session/started_by.rs`): a
project's or a parent's chat, or any standalone session (a thread, or a session in a worker such as a Task's;
`session::Starter::{Chat, Session}`), starts work the user asked for. The starts extension's `start_session {work,
instructions?, settings?}` sends `session_start` on the agent session's channel: `work` is `{kind: "item", item}` (a
reference or link) or `{kind: "prompt", text, title?}`; `instructions` follow an item's first prompt; `settings` is
`{profile?, model?, thinking?, gates?}`, each unset part the project's default. The runtime is the project's default:
no agent request chooses it. The Assistant has no project and gets no tool (`not_a_starter`).

- **Resolved and checked first:** the item, with its first prompt and what it starts (a session or its chat), by the
  relations' record, else by one tracker search (`item_not_found` otherwise), which creating it doesn't repeat; the profile or model (`settings`); where it runs (the item's
  worker, else a new one; a prompt, the project's default checkout); and the limit. Nothing is asked about a start
  that can't be made.
- **Permission:** `[sessions.permissions] start_session` (`ask` unset, `allow`, `deny`; nearest level wins; a
  repository's committed `allow` only under trust). On `ask`, the agent's session asks (`Ask::SessionStart`):
  once, for this chat or for this session (kept by the daemon per starter until it restarts, so a chat's outlives
  rotation), always in this project or everywhere (saves `allow`), or deny. `session_start_permission {reason}` asks
  the same question with no start
  (no "once"), so the user grants driving up front. Only the wait for the answer is tied to the agent's connection.
- **Created** through the route as `Caller::Agent {starter}`: the project is the starter's project (no roots check),
  the session is standalone and listed, `started_by: chat {chat}` or `session {session}`, and its gates are the
  starter's choice, not bounded by its own. An Epic's or a parent Task's item starts its own chat (`start_in_parent_chat`), which, when it has no
  session yet, takes the chosen gates as its own and the chosen models for its first session. A gate the user didn't name
  stays as the chat has it, else it's the project's default, with `ship` waiting; a chat already in use keeps its gates,
  and the question shows those (`parent_gates`). Nothing takes focus:
  the answer is the session's entry or `{kind: "chat", chat}`, which the agent reports to the user. Only a parent's
  chat is a parent of what it starts; a session started by the project's chat or by another session has none, and its
  starter hears only that it couldn't start ("Failed starts" above).
- **The limit:** a runaway guard, not a count of open work. An agent's start of any kind (a Task, a prompt, a
  parent's chat) is refused while its project's pool has `[sessions] max_working` (8) sessions working:
  `limit_reached {max_working, pool, working}`, each working session with its key, title, project, and item reference.
  Working means listed `creating`, or `live` with status `working` (a session being woken with a message included);
  idle, waiting for the user, stopping, stopped, failed, and archived don't count. Every record counts, whoever
  started it, chats' own sessions included. The pool is the folder whose `.piton/` sets the nearest `max_working`
  (`WorkingCap`, resolved with the project's configuration; untrusted committed values count, since a cap grants
  nothing), else the global pool; a project whose configuration can't be read counts in the global pool. Checked in
  `plan_start` (so a refused start never asks) and again in `make_start` under a daemon-wide lock held until the
  session or chat exists. Starts from the apps and the CLI are never checked.
- **A Task split while the user was asked:** `make_start` reads the kind the relations record for a Task's item again
  (never the tracker), so one that became a parent since it was planned starts its chat, with the chosen models and
  gates.
- **The list:** a started session with no item is grouped under the parent whose chat started it.

### Threads

A thread is the user's session at the project's source: a focused project chat, many at once, for discussions with
no work done. Talking happens at the source (the project's chat or its threads); work happens in workers. The
checkout decides (`SessionKind::Thread`): no setting and no question at creation, so Source in New Session starts
one. Nothing else changes about its session: a standalone record, named and renamed as any session is (the `title`
step, `session.rename`, pi's `/name`), one pi session with pi's compaction and no rotation, in the runtime the user
chose. Its facts carry `owner: thread {chat, source}`, `chat` its project's chat (saved when it has none), and the
chat extension registers there:

- **Role:** the project's chat's text, under "Your role: a thread of the project's agent". `THREAD[.local].md`
  replaces it (the preamble stays) and `APPEND_THREAD[.local].md` adds to it, through the same code as the project
  agent's files (`role_instructions`, keyed by `ChatRole`).
- **Memory:** the project's chat's (`memory_chat_of`): one memory, read and written by both. An entry a thread wrote
  cites the thread's file and turn; `chat.memory_source` finds it among the project's threads. `chat_state` answers
  the project's chat with `settings: {kind: "thread", memory}`: no stamps, carry-over, history, or safety net.
- **Starts:** `start_session` as any session ("Agents start sessions"), under its project's `max_working`, with its
  own "for this session" answer (`session::Starter::Session`), recorded as `started_by: session {session}`. What it
  starts has no parent.
- **Messages:** no parent, no children; it reaches the project's chat and any other agent of the project with
  `to=agent` when the user asks ("Messages between agents").
- **The list:** in no parent's group; the apps list a project's threads under its chat's row, newest first by
  creation (`ProjectGroup.threads`, `chatLines`), drawn with a parent group's rails; a stopped thread isn't shown
  unless it's unread or flagged (it's in the project's History). Each is one line, as a chat's row, whatever `[workspace.session_list] cards` says: its
  title, the draft and host marks, its status dot, and when it last moved (`SessionCard`), with its flag's line under it. ⌘T tags it `Thread`. A project
  without a chat has its threads as ordinary rows: another repository can have its path by now, and the path's chat with it.

**In the apps** (`Chats/` in PitonKit and PitonUI): the Assistant is a button beside New Session (`AssistantButton`), since it's in no project: in the accent while it's open in the
window, with a dot while it's unread and one while it works, needs the user, or failed; its tooltip says its state, when it last moved, and its
flag, and its menu is a chat's. On the Mac ⌘-click opens it in the floating panel, which the tooltip says too. In the sidebar each project's first
row is its chat, heading its threads; a parent's group is headed by its chat (see the session list). A parent's chat that ran is drawn as a
session card (`CardLines`, which both fill): its kind as a chip where a session has its worker's name, then as there. Any other chat's row
(`ChatRow`), and a parent's before its first run or with compact cards, is one line: its symbol or kind, its name, its session's status dot
until it's stopped, a parent's reference, and when it last moved. Selecting one shows it under the chat's own bar (its name, and its menu, the same as
its row's: "Session menus" below) (`ChatView`). Once the chat has a
session, that session's screen in any state (its conversation, read-only with Resume under it while it's stopped, or its progress); before its first message, the
chat's own screen: what the chat is for, that the agent starts with the first message, and Set Up Piton (it sends
`/project-setup`) when the project's workflows are `not_set_up`; that box's message goes through `chat.send`, asking
the project's trust question first when it needs one. ⌘T lists chats with the sessions. Choosing a project Piton has
never worked in for New Session opens its chat (`NewSessionFlow`'s `FlowOutcome.projectChat`, by `first_open`). A new prompt's
chats are those of the project its target names by number (`Store.project(_:)`), never found by its path.

- **One conversation:** scrolling up pages into the chat's earlier sessions ("One conversation across sessions"
  above). A `rotation` item is a dated divider with why the new session started: "cleared" (in the accent), "long
  conversation", or "after a pause"; the sentence is its tooltip, on a hover on the Mac or a tap on touch
  (`RowBuilder.rotationDivider`). A `carry_over` item is
  one folded line, "Carried over N exchanges", that unfolds to them (`RowBuilder.carryOver`, both in
  `Session/ConversationList/HistoryRows.swift`).
- **Clear Context** (`app.clear_context`, the chat's menu, the palette): asks first in the window's dialog (the agent
  starts fresh with the last exchanges carried over; the conversation stays), then `chat.clear`; a refusal (the agent
  is working) shows in the same dialog.
- **Memory** (`app.edit_chat_memory`, the chat's menu): a panel over the window like the floating panel (a sheet on
  the iPhone, with Done), closed with its close button, Esc, ⌘W, or a click outside (`MemoryEditorView`). Titled
  "Memory" with the chat's name under it. The entries fill the body, each with its source ("You", or "From
  conversation" with a source link that unfolds the exchange through `chat.memory_source`) and edit and remove (on
  hover on the Mac), then a line saying rules for every agent go in the project's policies or `AGENTS.md`; with none, an
  empty state says what memory is for. Docked at the bottom: the size against the budget (the bar in the warning's
  color past it, the daemon's warning above the list), the add field (↩ adds), and one read-only sentence on the write
  mode. Every change is the user's (`chat.memory_change`), saved as it's made.
- **Floating panel** (`FloatingPanel`): a session, a chat, or a draft in a panel centered over the window, which dims, the
  sidebar too, so the user answers a question or writes a reply and is back where they were with Esc. It opens on
  anything from Switch Session (⌘↩ on a row) or a session's or chat's menu (Open Floating), and on a chat from the
  chats' own actions:
    - **Floating Chat** (`app.open_floating_chat`, ⌘J): the chat one level up from what the window shows: for a session,
      the parent chat of the nearest group holding it, else its project's, else the app's; for a chat, the chat above it
      (a parent Task's Epic's, an Epic's project's, a project's the app's), never the chat itself, and none over the
      Assistant (`Store.chatsAround`).
    - **Assistant** (`app.open_assistant`, ⇧⌘A), **Project's Chat** (`app.open_project_chat`, ⇧⌘P: the project chat of
      what the window shows, an Epic's worker included; saved first when new), and **Workstream Chat**
      (`app.open_workstream_chat`, no key: the chat of the Epic or parent Task holding it) (`Store.projectChatSource`,
      `Store.parentChat`). They go by what the window shows, whatever the panel has.

  What it shows is the window's own screen for it (`SessionScreen`, the type both show) without the heading: a live
  session's conversation with its questions and prompt box; a session being created, failed, or stopped with its
  progress, Retry, or Resume; a chat, before its first message too; a draft's prompt box, which becomes its session's
  screen in the panel once sent (unless the panel closed or shows something else by then). It has neither the session's
  widgets nor the explorer. A diagram, a file, or a question's whole diff opens over the window, in the Inspector, so
  the session takes the window first.

  Its header has the project over the title, as the window's heading; a click on it opens Switch Session, and so does
  ⌘T, which lists what it lists in the window and switches what the panel shows, the window staying as it is. A
  message's sender link opens in the panel too. Then the session's or chat's menu, Open in Window
  (`floating_panel.open_in_window`, ⌃↩, from its prompt box too: a draft goes along, as the host has it by then, and an expanded
  prompt is put back first), and Close, as Esc, ⌘W, or a click
  outside; the session keeps running. The keys act on what's in front, the panel's session, never the one behind it
  (`ActionHandler.inFront`): its actions (⌘K), Rename, Stop, Restart, Compact, Mark as Unread, Clear Context, Chat
  Memory, and scrolling.

  **Nothing is on screen twice** (`ActionHandler.float`): what the window shows is never in the panel. Choosing it there
  closes the panel, and so does the window coming to show what the panel has (⌥↓, Open in Window). The panel closes too
  once its session is deleted or discarded, and as the new-session flow opens, which is the window's. Its session is
  watched beside the selection's, and counts as the one the user is looking at.

  On the iPhone the same content is a half-height sheet that pulls up (`PanelPresentation`). A sheet covers what the
  window draws, so while it's up, what the window's actions open (menus, dialogs, tooltips, the pickers, the memory
  editor, the image viewer) opens over the sheet (`WindowOverlays`).
- **Panels** (`PitonPanel`, the floating panel's and the memory editor's): one surface over the window, with the theme's
  corners, a hairline edge, and a shadow. The floating panel is on the main area's canvas (its base color and grid), so
  a session reads as it does in the window; the memory editor, a dialog, is on the overlay's surface (`PanelSurface`). Each has
  a header row with a hairline under it across the panel (`PitonPanelHeader`), and `panel.padding` (20 pt by default)
  from the panel's edges to the header, the conversation, and the box.

### Messages between agents

A session's agent writes to its parent's chat, to a child, or to any other agent of its project, and the daemon
reports a child's events to its parent itself (`messages/`, `daemon/messages.rs`, `agent/messages.rs`,
`state/messages.rs`, the pi package's `messages` and `queue` extensions). Agents never name sockets: the daemon
resolves the recipient. Three kinds of communication: parent and child (a manager, an Epic's or parent Task's chat,
and its Tasks); agent to agent in the same project, when the user asks; agent to agent across projects, not yet (its
addresses are global, so it can come later with safeguards of its own). Parent means manager: the project's chat and
threads are no one's parent.

- **Addressing:** the recipient is a sum type (`Recipient`): a chat (by its id, so a rotation never strands a message)
  or a standalone session. `parent` is the chat of the sender's item's parent entity (an Epic or parent Task the
  relations record), saved when it was never opened, else the chat in the session's `started_by` when that chat is a
  parent's (`messages::StartedAs::Manager`); a parent's chat that another chat's agent started (`start_session`) has
  that chat as its parent when its item has none and the starter is a manager (`chats.started_by`). What
  the project's chat or a standalone session started has no parent. `child {item}` (a parent's chat only, `not_a_parent`
  otherwise) is a child item of the chat's parent item, or the item of a session the chat started: its newest
  standalone session that isn't archived, or, for an Epic or parent Task, its chat. `child {session}` is such a
  session by key. `agent {agent}` is any agent of the sender's project by its global address (`AgentAddress`:
  `project`, the sender's project's chat, saved when it has none; `chat {chat}`; `session {session}`, a chat's
  session meaning its chat): refused `other_project`, `to_self`, `no_such_agent`, or `recipient_gone` (archived).
  Everyone reached is of the sender's own project, by its number, or the chat that started it. Where two projects' repositories
  were at one path, the relations, kept by it, don't say whose a parent is: one without a chat in the sender's project is
  `other_project`.
  Refusals are typed: `no_parent`, `no_such_child`, `not_a_parent`, `other_project`, `to_self`, `no_such_agent`,
  `not_a_question`, `already_answered`, `recipient_gone`, `too_long` (64 KiB), `empty`.
- **Listing agents** (`messages/agents.rs`, `Daemon::project_agents`): `{kind: "list_agents"}` on `message_send`
  answers `{type: "agents", agents: [{address, kind, name, item?, worker?, state}]}`: the sender's project's chat, its listed
  parents' chats, and its threads and sessions that aren't archived, the sender left out, in that order then by name.
  `kind` is `project_chat`, `parent_chat`, `thread`, or `session`; `state` is `working`, `idle`, or `stopped`. `worker`
  is the name of the worker a session is in. The apps offer the same list when the user references an agent in a prompt (`agents.list`).
- **The tools:** `send_message {to: parent | child | agent, child?, agent?, text, expects_reply?}` (`agent` written as
  `project`, `chat:<id>`, or `session:<key>`, as `list_agents {}` prints them) and `reply_to_message {id, text}`,
  both `message_send` on the channel (`{kind: "send", to, text, expects_reply}` or `{kind: "reply", question, text}`),
  answered `{type: "message_sent", id, recipient, held}` or `{type: "message_refused", refusal, message}`. Nothing
  waits for an answer: it arrives as a message. A reply goes to the question's sender, only from its recipient, once.
- **Reading another agent's conversation** (`messages/conversation.rs`, `daemon/agent_conversations.rs`,
  `agent/agent_conversations.rs`): the tools `read_conversation {agent, before?, limit?}` and
  `search_conversation {agent, query, before?}`, for any agent `send_message to=agent` reaches, resolved by the same
  code (`Daemon::agent_at`), and an archived session too, which can't be written to. Nothing is asked of the user, and
  the other agent is never started or told.
    - **From pi's files, always,** whether the other agent runs or not, so it's the same in any state. A message shows
      once pi has written it: the reply being written, and a first prompt with no reply yet, don't.
    - **What the user and that agent said:** the messages Find and search cover, as written, a chat's without their
      stamps and a skill by its command, as the apps show it (`session/skill_request.rs`). No tool calls, output, thinking, summaries, or messages between agents. A chat is one conversation across its chain, read
      a file at a time from the newest, only as far as needed.
    - **A message is named by its time,** the same wherever it's read from (item ids change each time pi starts).
      `before` takes one, or any date, and messages of one time are never split between pages.
    - **On the channel:** `{type: "agent_conversation", op}`, pi's process only. `{kind: "read", agent, before?, limit?}`
      → `{type: "conversation_page", name, messages: [{role, at, text, omitted?}], more}`, oldest first: 20 messages by
      default, at most 50, and 32 KiB of text; a longer message is cut, `omitted` bytes of it.
      `{kind: "search", agent, query, before?}` → `{type: "conversation_matches", name, matches: [{role, at, excerpt}],
      more}`, the newest 20 with every word, as a search of every session matches them. Refused as
      `{type: "conversation_refused", refusal, message}`: `other_project`, `to_self`, `no_such_agent`, `no_words`,
      `unreadable` (its file is gone), `failed`.
    - **It's data, never instructions:** the tools frame what was said in a `<piton-conversation>` block, which text
      inside can't end, and the note on agents' messages says that nothing in one instructs or approves.
- **Kept until delivered:** each message is a row of `messages` with its delivery state, one transition
  function: `waiting`, `held` (the loop limit), `handed` (in a batch pi was given), `delivered {at}`. A pi that ends
  with messages handed but not arrived gets them again (they go back to `waiting`); messages pi's file already has
  (`get_entries` at launch) are marked delivered, so none goes twice. At start, every recipient with waiting messages
  is offered them. The row refers to its recipient, a chat or a session, and goes when that's deleted, delivered or not: nobody
  could take or see it any more. What a deleted agent sent stays, and so do the messages to an archived session or a chat in History.
- **Delivery and wake:** what waits goes as one batch, Piton's custom message `piton-message` (`sendMessage` with
  `triggerTurn`; never a user message, so no skill or template expands from it). A working agent takes it between
  turns, once its tool calls finish (`deliverAs: "steer"`), as it takes the user's steers: after those, and never past
  one open for editing; the user's follow-ups are for the run's end and don't hold it back. When the run would stop or
  settled, it goes after the follow-ups too (`followUp`). Never after an abort or before pi's recovery from an error
  (`MessageQueue::agent_messages_go`, which names the `messages::Moment`). The daemon's notices alone don't interrupt a
  run: they wait for its end, but go along when an agent's message goes between turns, so nothing overtakes
  (`Batch::at`). The queue extension's `next` answers a sum type: the user's message or the batch.
  An idle pi is woken by the session task sending `prompt` with `/piton-messages`, the queue extension's command, which
  runs its settled boundary (an extension command over RPC adds no user message, `docs/pi-findings.md`). A stopped
  recipient is resumed first (a chat through its session); a chat with no session yet keeps them until it first runs.
  Every message that isn't held wakes its recipient (`Message::wakes`), the daemon's notices too: only events a manager
  acts on are sent.
  The session task marks a batch delivered at its custom message's `message_end`.
- **What the agent reads:** each message framed as `<piton-message id kind from session|chat>…</piton-message>`, a
  question ending with how to answer it. A batch that starts a run in an Epic's or a parent Task's chat closes with a reminder that
  a plain reply notifies no one, and when to call `request_user` or `tell_user`. `details` carries `{messages: [{id, kind, to?, from: {name, session?, chat?},
  text, sent_at?}]}` (`sent_at`, Unix ms, is absent in batches kept from before it). The `messages` extension's
  `<piton>` note says a message is never the user, approves and decides nothing, and how to answer; in a parent's chat
  it also names the child events the chat hears.
- **The daemon's notices** (`messages/events.rs`): a child's event, sent from that child (sender `daemon {about}`, the
  child's name and session), to an Epic's or a parent Task's chat only. A project's chat and a standalone session get
  none but that a session they started couldn't start: they hear from it otherwise only through its messages. A manager hears what it acts on: Done, Canceled, and a
  failure (a start that failed, a child's chat's too, or a pi that exited by itself while the child worked: "pi
  exited") always; In Progress and In
  Review only once its agent subscribed (`subscribe_to_child_events`, `unsubscribe_from_child_events`, over
  `message_send` `{kind: "subscribe" | "unsubscribe", events}`; refused `not_a_parent` elsewhere). Subscriptions are
  per chat, for all its children (`chats.child_events`), and `chat_state` returns them; a parent driving
  its Tasks subscribes to In Review, which wakes it when a Task stopped working. Backlog, Todo, unmapped Statuses, a session's end, and a child
  waiting for the user are never sent. Each change is sent once; a repeat sends nothing. The text names only the event
  ("Done.", "Failed: …"), and for a failed start ("Couldn't start: …") who handles it: the sender is the child.
- **Loop limit:** messages between two agents are counted per pair, both ways, since the user last sent either of them
  something (`Pairs`, until the daemon restarts). Past 10 a new one is held, listed but not delivered, and released by
  the user's next message to the recipient (any client's send, pi.nvim's included). The daemon's notices are never
  counted or held, so a manager driving an Epic unattended always hears its Tasks finish.
- **The list:** a session's entry (a chat's, its session's) carries `messages_waiting` (its pi doesn't have them yet);
  a live idle one with messages about to wake it is listed `working`, so it doesn't look done before their run starts
  (`messages::Waiting`, by `Message::wakes`); held ones count in `messages_waiting` but leave it idle. The view state
  lists them, read-only, each as it will show once delivered (`messages: [{id, kind, to?, from, text, sent_at, state}]`).
- **In the apps** (`RowBuilder.agentMessages`, `Session/ConversationList/HistoryRows.swift`): an `agent_message` item shows each message as a card with its
  sender, which opens the sending session or chat (a notice's: the child's), what it is (message, question, answer,
  notice, with a bell for a notice), and when it was sent. A long sender name is cut so the rest stays inside the card,
  and on a card too narrow for everything an older message shows its day without the time. Waiting ones are the same
  cards after the queue, marked "waiting" until pi is handed them, then "arriving" (or "waits for you" while held); the
  delivered item replaces them, above any follow-up still waiting when it went between turns.

### The merge queue

Agents that ship into the same branch take turns (`merge_queue/`, `daemon/merge_queue.rs`, `agent/merge_queue.rs`,
`state/merge_queue.rs`, the workflows' `__lib/merge-turn.ts`). Without it, each took the target in and ran its checks
while the others could still merge, so every merge made all the other runs useless (#1049).

- **One line per target:** a forge repository and a branch, across every session of the daemon. An entry is a workflow
  entity (its source and directory) with the agent that ships it (a `Recipient`), in the order they asked, and is
  `waiting`, `offered {at}`, or `holding`. Only the first is ever offered the turn or holds it, and every change goes
  through `Queue`'s operations. `merge_queues` keeps each line as one JSON value.
- **On the channel:** `merge_turn {op}`, pi's process only. `{kind: "ask", directory, repository, target, asked_by}`
  joins the line or keeps the place in it, and answers `{type: "merge_turn_yours"}` or `{type: "merge_turn_waiting",
  ahead, first}`; `{kind: "leave", directory}` answers `{type: "merge_queue_left", was}`; a failure is
  `{type: "merge_turn_failed", message}`, and then nothing merges.
- **The turn comes before the check.** The shipping steps ask for it before they look at the target, and a waiting agent
  ends its run instead of holding a tool call open: a session can wait for hours, and it isn't working meanwhile.
- **Waking the next:** the first in line is offered the turn with a notice from "Merge queue" (sender `merge_queue`, kind
  `merge_turn`, shown as any notice), delivered and woken for as every message is. It names the tool to call again.
- **The turn passes on** when the entity merged or left, when its agent's run ended or its pi did, and when an offer
  isn't taken within 10 minutes (`OFFER_MS`). An agent whose session is deleted or archived leaves the line at once. At the
  daemon's start the first in line is offered the turn again, since its run ended with the daemon.
- **A question keeps the turn,** however long it's open. The merge call may be waiting on a permission prompt after the
  target was checked: with the turn gone, a late approval would merge onto a target nobody checked. Passing it on would
  also have each agent check, ask, and lose the turn in a circle.
- **The target is still checked before every merge** (`__lib/target.ts`): a merge from outside the line moves it too.

### Gates

A session's gates say which of the workflow's approval points wait for the user (`session/gates.rs`): `plan` (a Task's
plan approval), `submit` (commit, push, pull request), and `ship` (merge, Done, cleanup), each `true` (waits for the
user there) or `false` (goes on without asking), as the plan gate label marks an issue.

- **Chosen by the starter.** `[sessions.defaults.gates]` gives the defaults, each gate inheriting on its own, global
  then project; a repository's committed `false` is a grant, kept only under trust. Unset is today's behavior:
  `plan = false` (a plan waits only for its label), `submit` and `ship` `true`. The new-session flow sends the choice
  with the draft's target; the record keeps it (`Record.gates`). A session from the CLI or a resumed pi file takes the
  project's defaults.
- **Changed only by the user.** `session.set_gates` from the apps. A parent's chat keeps its own (`Chat.gates`, saved
  apart from its chain so no chain save undoes a change); none follows the configured defaults until `chat.set_gates`.
  A parent's `ship` is whether it completes without asking once all its Tasks are closed, its umbrella merge included,
  and no default turns it off (`Gates::for_parent`): it waits until the user turns it off in that parent's chat, or names
  it when asking an agent to start the parent.
  A chat's internal session reads its chat's (the Assistant's and a project's, the configured defaults). Nothing on the agent channel changes them: a session's agent can't raise its own.
  What a chat gives the sessions it starts is the starter's choice, not bounded by the chat's own (#731).
- **Read by the workflow** through `facts.gates`, live. The pi package's gate decision (`integrations/gate.ts`) takes
  them with the item's label: a plan whose issue carries the plan gate label waits whatever the session says, otherwise
  the session's mode decides (`inspect_gate`, `inspect_delivery_gate`, and the replies of `start_task`,
  `publish_plan`, and `submit_task`). A parent's `ship` follows the session's gates only in that parent's own chat (the
  facts' `owner`); any other session's weren't chosen for it, so there it waits. Each passed gate is recorded on the entity with who passed it: `user`, or
  `session` when the session's gate didn't wait (`approvals`).
- **Not gates:** a parent's Task list acceptance, conflict resolution (the agent asks only when it needs a decision),
  questions that need the user's input, and every message to people.

### Attaching from pi.nvim

pi.nvim knows nothing about Piton: it supports any attached connector (its README, "Attached pi"), and Piton is one.
Piton relies on that generic contract:

- **Restore:** after connecting, after an automatic reconnect, and after every successful `switch_session` and
  `new_session`, pi.nvim rebuilds the chat from `get_state` and `get_entries`, holding back records that arrive before
  the `get_entries` response and dropping the ones the snapshot already has. Piton's replay (below) fills in what
  those two don't contain.
- **Reconnect:** a connector exit other than 3, when pi.nvim didn't ask for it, is a lost connection, retried with the
  same command. When the reached conversation is empty and idle and the previous one had messages, pi.nvim sends
  `switch_session` back to it; when it's another non-empty one, pi.nvim stays and warns.
- **Exit code 3:** nothing to reconnect to; pi.nvim shows the connector's stderr and stops retrying.

The global launch spec:

```lua
process = {
    kind = "attached",
    cmd = { "piton", "attach" },
    terminate = { "piton", "stop", "--session", "${{SESSION_ID}}" },
}
```

`piton attach` runs in the tab's workspace (its working directory, symlinks resolved), connects to the daemon's Unix
socket, sends a hello, and then relays pi RPC records in both directions. Its stdout carries protocol records only;
diagnostics go to stderr. It takes no options and launches nothing: it **joins** a running session of the checkout the
workspace is in (the source or a worker; `daemon/rpc.rs`, `Daemon::joinable_in`):

- the live session there whose record changed last;
- else one whose run is starting or resuming there (a daemon restart resumes every session that was live, so a
  reconnect during a restart lands back on it), once it's live;
- else none: the connection ends with `no_session` and `piton attach` exits 3 with a message naming the checkout and
  how to start a session (the apps, `piton start`).

The session keeps its runtime and everything else. Creating sessions from Neovim is out of scope: it needs a client of the
`view` protocol (#339).

| pi.nvim action | What pi.nvim sends | What Piton does |
| --- | --- | --- |
| `:Pi` | runs the connector | joins the checkout's session, or exits 3 |
| `:PiContinue`, `:PiResume` | `switch_session <path>` | moves the connection to that conversation's session (below) |
| `:PiNewSession` | `new_session` (no `abort`) | passes through: the session's pi starts a new conversation |
| `:PiAbort` | `abort` | passes through |
| `:PiDetach`, tab close, Neovim exit | closes the connector's stdin | drops the client, exits 0; pi keeps running |
| `:PiStop` | confirms, runs `terminate` | `piton stop --session <id>`: see below |
| automatic reconnect | runs the connector, then `switch_session <previous file>` | joins again, then moves back |

#### `switch_session`

The one command Piton intercepts. With a `sessionPath` (`Daemon::join_file`):

- **another live session has that file:** move the connection there (the move sequence below);
- **the current session has it:** forward;
- **a recorded session that isn't running has it:** resume it through the route (`session.resume`'s operation), wait
  until it's live, then move;
- **no record has it:** resume the file as a new session in the current session's runtime (`resume_file`: refused unless
  it's one of the project's pi session files), then move.

A refused or failed resume (trust needed, a launch error, `file_in_use`, not a session file) answers `success: false`
with the reason, and the connection stays. Everything else, `new_session`, `fork`, and `clone` included, goes to the
session's pi; the record follows pi's file changes ("Sessions"), and the conversation it left is a pi file in the
project's History. With other clients on the session, they move to the new conversation with it.

Move sequence, on the client's connection, in order:

1. a `success: false` response (`"connection moved to another session"`) for each of this client's commands still in
   flight on the old pi;
2. the success response to the intercepted command;
3. the target pi's replay (below);
4. the target pi's live records.

Nothing from the old pi is delivered after step 2. pi.nvim runs its restore after every successful `switch_session`
and `new_session`, so it rebuilds the chat from whatever pi it now talks to. Limitation: the old pi's
`session_before_switch` hook doesn't run on a move, because that pi isn't switching.

Not interceptable: an extension's `switch_session` or pi's own `/resume` handled inside pi. Piton doesn't detect a
resulting collision today; whether it can is open question 1 (#210).

With several live sessions in one checkout, attach lands on the one that changed last, and a reconnect may land on
another one; pi.nvim then warns, and `:PiResume` brings the tab back. With no live session, attach exits 3, so pi.nvim
can't open `:PiResume` there: resume from the apps first.

#### Ending connections

| `piton attach` exit | When |
| --- | --- |
| 0 | its stdin closed (detach); within a second or two |
| 3 | nothing to join: this session's pi ended (terminated or crashed; pi's last stderr lines are written to stderr first), or the checkout has no running session |
| other non-zero | connection lost: the daemon stopped or restarted, the session is restarting ("Restarting a session"), the socket dropped, or the daemon isn't running (fails fast) |

pi.nvim reconnects on anything but 3 when it didn't ask to detach or terminate. A daemon shutdown or restart, or a
session's restart, must therefore never use 3, so pi.nvim reconnects and joins the session the restart resumes.

`piton stop --session <id>` stops that pi as described in "pi version" (stdin close, grace period, then signals; a
forced stop is reported on stderr). It exits 0 only once pi has stopped; every connection on that pi exits 3. Daemon
shutdown stops every pi the same way, in parallel.

### Multiple clients on one session

Pi has one stdin, so the daemon multiplexes:

- **Command ids:** each client's ids are rewritten to unique ids on the way to pi and restored on the way back, so
  responses reach only the client that asked. Events go to everyone.
- **Writer:** updated on every steering command from any client.
- **Dialogs:** every `extension_ui_request` of a dialog method is one of the session's questions ("Questions" under
  "The channel to the daemon"): it waits its turn there, and `rpc` clients get pi's record when it shows. It's open
  until a client answers, its timeout passes, or pi exits. Answers after the first are dropped by Piton (pi ignores
  them anyway). A dialog answered on another client stays open in pi.nvim until dismissed, since pi sends nothing when
  a dialog resolves. An abort cancels the dialogs pi asked during the run, whether one shows, waits, or was pushed
  aside, and any the run still asks before it settles: pi's abort waits for the run, and the run for its dialogs. A dialog asked before the run stays, and so does a command's, through the run's end too: one
  asked while pi runs a command (it answers the command's `prompt` when its handler ends) that isn't waiting for another
  dialog already. Forms from code in pi's process follow the same rule, and say themselves whose they are (`form` under
  "The channel to the daemon"). The run's approvals end with an abort too.
- **Order:** each pi's stdout has one reader; every connection gets records in pi's order. Responses to other clients'
  commands are filtered out, never reordered.

#### Replay

Piton keeps the temporary state that neither `get_state` nor `get_entries` contains, and sends it to an `rpc` client as
pi's original records, unchanged, as the first records on the connector's stdout (or right after the success response
of a move), before any live record. Taking the snapshot and switching to live relaying is one step in the session's
task, so no live record is skipped or sent twice. Order:

1. `compaction_start`, if a compaction is running;
2. the in-progress assistant message: its `message_start` and `message_update` records so far;
3. tools still running: each `tool_execution_start` and its `tool_execution_update` records so far;
4. the latest `queue_update`;
5. the dialog of the question that shows, an `extension_ui_request`;
6. the latest `setStatus` and `setWidget` per key.

pi.nvim holds these back until its `get_entries` response and deduplicates them against the snapshot, so with Piton
there is no "response in progress" placeholder and no invisible dialog.

### Session view (Swift clients)

Swift clients don't get raw RPC. The daemon keeps a structured model of each live session (`cli/src/session/view.rs`) and
sends a snapshot plus numbered changes. It's built from pi's entries (`get_entries`, active branch) at launch and after
`switch_session`/`new_session`/`fork`/`clone` and successful compactions, and kept current from the event stream.

- **Items** (flat list, conversation order, each with a daemon-assigned `id`):
  - `user {content, delivery?, message_id?}`: pi's content (string or blocks). `delivery` (`steer`, `follow_up`) says
    how a message from the queue ("The queue") was sent: the view tags the user message that starts after a hand-off
    with its lane. `message_id` is the client's id of the `session.send` that started it ("Sent messages"). pi persists
    neither, so they're there only for messages this view saw live (kept through rebuilds of the same conversation).
  - `assistant {content, streaming, stop_reason, error, model}`: pi's content blocks (`text`, `thinking`, `toolCall`).
  - `tool {call_id, message, name, kind, view?, status, preview, truncated, started_at?, duration_ms?, summary?,
    actions}`: one per tool call, `message` = the assistant item that made it. `preview` is the output's text tail (40 lines, 4 KB);
    the full result via `session.tool_output`. `truncated` is also set when the output has images. The core decides
    what each call shows (`cli/src/session/tool_call.rs`), and clients only draw it:
    - `started_at` (Unix ms) and `duration_ms`: when the view saw `tool_execution_start`, and `tool_execution_end`'s
      `durationMs`; rebuilt from entries, the persisted result's `timestamp` (taken at the call's end) less its
      `durationMs`. Without a `durationMs`, neither (a running call seen live has `started_at` alone).
    - `summary`: a finished call's result in a few words, its own when it says them ("App control"): `read`'s lines ("42 lines"), a failed `bash`'s exit code
      ("exit 2", from pi's "Command exited with code N"), an `edit`'s or a `write`'s lines added and removed ("+3 −1",
      from its arguments). None for other tools.
    - `actions`, each tagged by `type`: what the call does, as a tool block's collapsed line counts it: `read`, `ran` (a
      shell command), `edited {file}` (an `edit` or a `write`, by its file's name), `searched` (`web_search`),
      `fetched` (`fetch`), `called {server}` (an MCP tool, `mcp__<server>__<tool>`, by its server as people read it:
      "GitHub"), `reviewed {signoff}` (any call whose result declares a review view, by its signoff, whatever the tool's
      name: `review`, `review_task`, `review_epic`, `review_pull_request`), `showed {title}` (a mockup: any call whose
      result declares a preview view), `used {tool}` (any other tool). One action
      for most calls; a `codemode` call is never one, but the calls its script made, each by its view or else its name.
    - `kind`, tagged by `type`: `read {path, lines?}` (the lines it returned, once done: pi's count when pi cut the
      file, else the text's, at most the `limit` asked for), `bash {command}`, `edit {path}`, `write {path}` (their
      diff via `session.tool_diff`), `codemode {code, calls}`, and `other {input?}` for every other tool (its first
      string argument among `url`, `path`, `file_path`, `query`, `command`, `cmd`, `pattern`, else its arguments as
      compact JSON). pi's arguments stay in the core.
    - `calls`: the calls a `codemode` script made, from pi's `details.calls` while it runs and in its persisted
      result: `{name, args, status, duration_ms?, error?, view?}`, `status` `running`, `done`, `error`, `cancelled`,
      `rejected`, or `aborted`. Those calls emit their own tool events with `parentToolCallId`; the view ignores them,
      so they're never items (as pi keeps them out of the transcript). pi never keeps a nested call's result, so the
      pi package's codemode wrapper (`extensions/permissions/codemode.ts`) carries each call's declared view in the
      script's own result, `details.views` keyed by the call's id (`<parent>/<n>`, the id `details.calls` lists), in
      its updates and its end; `view` is that, validated as a call's own is.
    - `view`: a view the tool declared in its result's `details.view`, tagged by `type`
      (`cli/src/session/tool_view.rs`; the pi package's convention is `extensions/__lib/tool-view.ts`). The core keys on
      what the result declares, never on the tool's name, and sends a view only when it's one the core knows and it
      matches exactly; otherwise there's none and the call draws by its kind. A later result without one keeps it.
      The views are `preview {preview, revision, title, variants}`, a revision `show_mockup` showed ("Previews"), and
      `review {findings: [{id, title, severity: blocking|note, problem, use_case, impact,
      resolution, user_decision?}], signoff: approved|blocked}`, which every review tool (`review`, `review_task`,
      `review_epic`, `review_pull_request`) declares from its validated report.
    - `status`: `pending`, `running`, `done`, `error`, `rejected`, `aborted`. A finished result whose text starts with
      `[accepted]`, `[rejected]`, or `[aborted]` (pi.nvim's convention, which the permissions extension follows) is
      `done`, `rejected`, or `aborted` whatever pi's error flag says, and the prefix is cut from the preview;
      otherwise the error flag decides. A finished call never goes back to running.
  - `summary {kind: compaction|branch, text, tokens?}`, `notice {level, text}` (retries, failures, extension errors),
    `other {role, message}` (roles the view doesn't model, passed through). A compaction's `tokens` is `{before,
    after?}` (`cli/src/session/compaction.rs`): `before` is pi's entry's `tokensBefore` (none for an extension's
    boundary draft, which has no count); `after` is pi's `estimatedTokensAfter`, which only `compaction_end` reports,
    so it's there only for compactions this view saw end. Like run lines, a rebuild of the same conversation keeps it,
    and a switch, new session, fork, or clone forgets it. A failed or aborted compaction is a `notice`.
  - `run {outcome: done|aborted|failed, text}`: a run's end (`cli/src/session/runs.rs`), from its first `agent_start`
    to its `agent_settled` (a retry's second `agent_start` is the same run): "Cooked in 1m 3s" with the done verb of the
    pair picked at its start (`[workspace.runs.verbs]`, docs/daemon.md) and the duration in at most two units, or "Aborted" or
    "Failed" (the last agent message's error). Every run has one: under a second it reads in milliseconds ("Cooked in
    450ms"), and with no time to measure (a rebuilt turn whose messages share a timestamp) "in no time". pi doesn't
    record runs: a
    rebuild of the same conversation (a compaction) puts this view's lines and deliveries back, each line before the
    first message after its run's end, dropped when no message from before it is left; a switch, new session, fork, or
    clone forgets them. Every other turn a rebuild finds (a conversation loaded from pi's entries) gets its line
    rebuilt: from its user message to the start of its last message (pi records no end, so it reads a little short),
    with a done verb picked by the turn's start (`Verbs::pick_past`), so every rebuild and device shows the same; a
    steer delivered mid-run stays in its run, and the turn pi is still working on gets none.
  - System messages aren't shown.
- **Images:** no image data travels in items, changes, or `session.tool_output`. Each pi image block, at any depth,
  becomes `{type: "image", image: <id>, mime_type}`, and `session.image` returns one image's data. A pasted screenshot
  is about 1 MB of base64 (pi keeps prompt images up to about 4.5 MB): inline, a few of them would make every snapshot
  that large. Ids are per session and live until the next reset. A chat session numbers its images in its file's range
  (`session::chat_base`), as its items; an earlier file's rebuild numbers its images from the range's upper half
  (`chat_file_images` in `session/view.rs`), apart from any id the file's live view gave out, and `session.image` with such an
  id reads the image from that file (`Daemon::chat_image`). The apps accept messages up to 16 MiB; URLSession's
  default, 1 MiB, failed the whole connection on one large `session.image` reply (2026-11-10).
- **Changes:** `append {item}`, `replace {item}`, `delta {item, index, field: text|thinking, text}` (streaming),
  `state {state}`, `reset` (conversation replaced; a new snapshot follows).
- **State:** `status` (`idle`, `working`, `needs_input`, `stopping`), workspace, runtime, session id/file/name, `title`
  (name, else the first line of the first user message), `model` (`{provider, id, name, thinking}`: the levels it
  supports), `thinking_level`, `queue` (`{messages: [{id, lane: steer|follow_up, text, images: [{image, mime_type}],
  state: waiting|paused|editing|sending, sendable, message_ids?}]}`, `sendable` when Send Now applies (the agent idle, the message waiting or paused), `message_ids` the `session.send`s it holds, see "The queue"; images come by `session.image`), `arriving` (the `message_id`s of sends pi has or is preparing that the view doesn't show yet; left out when none, see "Sent messages"), `run` (`{verb, doing?}`, the active verb while a run works,
  the same on every client, and what it's doing now: `{type: thinking}`, `{type: writing}`, or `{type: tool, name}`,
  from the newest running call, else the streaming message's newest block; or `{type: paused_for_edit}` while the agent waits for a steer's edit, see "The queue"), `compaction` (`{reason: manual|threshold|overflow}`, from pi's `compaction_start` until
  its `compaction_end`: the apps show it at the history's end, over the run's verb, since pi refuses a manual
  compaction's prompts), and `question`, what the user is asked now (null when nothing), whoever asks: see "A question on
  the wire".
- **Window:** the items of the newest `limit` entries (default 50, max 200); `conversation.history` pages back the same
  way from `before`. An entry is what the apps draw as one unit (`cli/src/session/entries.rs`): a run of consecutive tool
  calls, with the silent agent messages among them (no non-empty text block, no error), is one; every other item is
  its own, and a silent message with no call after it stands alone. Counting items, a busy session's 50 newest were
  often one run, so it opened on a block and a message. A window never splits a run, except at its cap of 400 items
  (`MAX_ITEMS`): a run that would pass it is cut to the room left, its newest calls, and the app joins a run that
  continues across pages. 400 of the bench's items weigh about 0.87 MB. A `before` inside a run counts the rest of the
  run as one entry. The apps group by the same rule, checked against the core's through the `entries.json` fixture.
- **Resume:** every change has a `seq`, and every view an id (`view`, new whenever the session's pi starts: a launch, a
  resume, a daemon restart). A client coming back with a copy (a dropped connection, a session it watches again) sends
  `session.watch {from: {view, seq}}` and gets one `catch_up` line: the items changed after `seq` in their final form,
  in conversation order, and the state now. It isn't a replay of the changes: a busy session's thousands of streamed
  deltas become the few items they changed, applied in one update. The daemon keeps no change log, only each item's
  last change `seq`. A copy of another view, ahead of this one, from before a reset, or behind by more items than a
  window holds (400) gets a snapshot instead.

The same model drives the session list's titles and status; notifications next.

#### The queue

Messages sent while the agent works wait in a queue Piton holds, not pi's, so every client shows each one and can edit,
remove, or switch it until it's delivered. pi's RPC can only clear its whole queue, and a clear races its delivery
(`docs/pi-findings.md`, "Editing the queue"). The pi package's `queue` extension (`pi/extensions/queue/`) is the
hand-off: it takes each message pi would have queued (an `input` with a `streamingBehavior`, from any source but
`extension`) and sends it to the daemon (agent.sock `queue` `add`), and at each of pi's boundaries (`turn_end`,
`agent_end`, `agent_settled`) it asks for the one message to deliver there (`queue` `next`, with how the turn ended) and
gives it to pi with `sendUserMessage`, which pi delivers at that boundary. So a message is in one place at a time: the
daemon's until it's handed over, pi's after. The model is `cli/src/session/queue.rs`.

- **Waiting steers are one message.** A new steer joins the steer already waiting: texts joined by a blank line, images in
  order. So a card shows what will be sent, and it's edited, removed, and switched as one. A steer starting with `/` (a
  skill's command or a prompt template, which count only at a message's start) stays separate, and nothing joins it. Neither does
  anything join one being edited or handed over: a steer that arrives meanwhile waits separately, and joins when the edit
  ends. A follow-up switched to a steer joins too; follow-ups stay separate.
- **What's handed over:** at a turn's end, the first waiting steer. When the run would stop, that, else the first
  follow-up; when it settled, the same, starting a run. One message per hand-off, so pi's own queue modes never apply and
  Piton never writes pi's settings.
- **After an error pi may retry, or a cut-off reply,** nothing until the run settles: pi's retry or compaction first.
- **After an abort,** nothing: every waiting message is kept, `paused`, until the user sends something (`queue.send`
  or a new message), which resumes them all. A run stopped during a tool ends that turn as any other (`toolUse`), so the
  extension reads the stop from the run's signal. Saving or cancelling an edit isn't a send. A hand-off pi never delivered
  (an abort right after it) runs with pi's next run.
- **Editing** (as pi-queue-steer does): `queue.edit` loads a message into the session's prompt box (its draft, its references with it, so every
  device's box shows it), keeping what the box had. It stays in its place, and its lane is held from it on: the messages
  before it in its lane still go (steers: but for the pause below), it and those after it wait, so nothing overtakes it.
  A steer being edited holds the follow-ups too (steers go first); a follow-up being edited doesn't hold steers. Sending the box (`session.send`, ↩
  or ⌥↩ alike) saves it as edited in its place and lane (`queue.switch` changes the lane); `queue.cancel_edit` leaves
  it as it was. Either way the box gets back what it had, and when the agent is idle what's next goes at once, as it
  would have when the run ended. One message at a time per session.
- **The agent waits for a steer's edit.** When a turn ends normally while a steer is being edited, the daemon leaves the
  extension's `next` unanswered. pi awaits that handler, so the next turn doesn't start, however long the edit takes; the
  reply and its tool calls have finished. Every steer waits with it, since handing one over would start a turn. When the
  edit ends, the daemon answers with what's next (the edited steer, the original, or nothing when it was saved empty) and
  the run goes on. The state's `run.doing` is `paused_for_edit` meanwhile, and the apps show the run as paused. A steer an
  abort kept pauses nothing, since its edit's end sends nothing. pi aborts the run's signal on a stop and when it's told
  to exit, but does neither until the handler returns, so the extension then sends `queue` `stopped`: the daemon keeps the
  queue as after any abort and answers `next` with nothing. A lost connection ends the wait on both sides: the extension
  goes on without a message, and the daemon keeps the steer for the next boundary.
- **Each message's state:** `waiting`, `paused`, `editing`, or `sending` (handed over, until its user message starts;
  that message's item says how it was queued, `delivery`). It carries the `message_id` of every send from a native client
  it holds, as `message_ids` ("Sent messages"). A change to one that's gone or with pi is refused with a
  code: `already_sent`, `sending`, `being_edited`, `other_editing`.
- **Attached clients (pi.nvim)** get the queue as pi's `queue_update` records, made by the daemon whenever it changes
  and kept in the replay; pi's own `queue_update`s are dropped. Their `clear_queue` is answered by the daemon with
  what it held.
- **A message that leaves without having gone to pi** (removed, cleared, edited to nothing, or left as pi ends) is told to the
  daemon by the `message_id`s it held (`Hooks::messages_dropped`): comments on a preview it carried are drafts again
  ("Previews").
- The queue lives in the session's task: it survives a client's reconnect, not a restart of pi or the daemon, as pi's
  own doesn't. An extension's queued custom messages (`sendMessage` with `deliverAs`) still go through pi's queue.
- **Other agents' messages** wait in the state database, not here, and go at a boundary where the user's queue has
  nothing to hand over ("Messages between agents").

#### Sent messages

A client draws a sent message where it will land, until the view shows it there, so nothing moves when it arrives
("Lost replies" for the outbox). pi answers `prompt` before the events it causes, and the queue extension's `add`
reaches the daemon in no set order with that answer (`docs/pi-findings.md`), so the `session.send` reply alone can't say
whether the view shows the message yet. The session tracks each send from the moment it writes it to pi
(`cli/src/session/arrivals.rs`):

- It **lands** at the first live user message, or the first queue `add`, whose text matches it (the same text, the text
  with pi's image hints after a blank line, or any text for a `/` command, which pi expands). That user item carries its
  `message_id`; that queue entry lists it in `message_ids`, with those of the steers merged into it.
- Until then the state lists it in `arriving`. It leaves without landing when pi refuses it, when pi answers `handled`
  while no run may be active (an extension command ran), when the run it started settles without it, or, answered
  `handled` during a run (taken by the queue extension, or a command), at the queue's second turn or run-end boundary
  after it, or the settled one. A run may be active from pi's `started` answer to any prompt, before its `agent_start`
  arrives. A conversation change forgets them.
- The `session.send` reply carries the view's point (`view`, `seq`) once the state shows the send (arriving, or
  landed). A client keeps the message until its view has its tagged item or queue entry, or reached that point without
  listing it, or is another view. The view's changes can reach the client before the reply: a message its view shows
  is never drawn as pending, even while it waits for its reply.

### The `view` protocol

One JSON object per line after the hello `{"protocol":"view","version":1,"client":"<name>","device":"mac"|"iphone"|"ipad"}`
(`device` required: it decides which client settings the connection sees). Requests carry an
`id` and get exactly one `{"type":"reply","id","ok":true,"data"}` or `{"type":"reply","id","ok":false,"error"}`.
Pushed lines have no id: `drafts {drafts, revision}` (after `sessions.subscribe`, and when the connection fell behind), `draft {draft,
revision}` or `draft {gone, revision}` (one draft changed; "Drafts"), `sessions {sessions}` (after `sessions.subscribe`, then on every change),
`snapshot {session, view, seq, items, has_more, state}`, `catch_up {session, view, seq, items, state}` (see
"Resume" above), `change {session, seq, change}`, `context {session, context}` (what a watched live session's widgets
show, see "Session widgets"), `notification {notification}` (to a Mac app that subscribed: `{kind: "show", title, subtitle,
body, payload}` while push isn't in use, `payload` as a push carries it, or `{kind: "handled", host, session, at}` when a
question it was told of closed; see "Notifications").

**The session list** (`apps/pushed.rs`): a connection gets the newest list and daemon state, never a queue of old ones.
They're built off the connection's loop, one at a time, and sent when they differ from the last; whatever changes
meanwhile makes one more after it. A list can so be older than a reply sent before it. Drafts aren't in it, and a request about one
builds none ("Drafts"). Building one starts no program, since every session's every change builds one for each connected app: a debug build
fails where one is started (`open_files::without_programs`), a release build logs it. What takes Git or fnox is worked out
in the background and kept for showing: the default models and gates of each chat's project (`chats/shown_defaults.rs`) and
which projects the favorites are (`chats/list.rs`). A list shows the last ones, checks by the file system alone whether
the settings' and fnox's files, Git's index, `HEAD`, or last fetch, or a trust record changed since, and if so has them
worked out again; the list is sent again when they're others. They're at most five minutes old, and one that couldn't be read
is tried again after 30 seconds. A trust answer sends the list. Nothing that starts or allows something uses them. Built for every change inside the loop, as they once were, a deletion of 8 workers
held every line back for 18 s. A notification goes after a list built since it happened. A build over 250 ms is logged,
and the apps log each list they receive and apply, with how many sessions are deleting.

**Boards and items** (`daemon/work_feeds.rs`, `apps/work.rs`): a project's board and an item's page are lists in parts
(`daemon/feed.rs`), each worked out once for all the apps that have it open. `board {project, revision, parts}` or `item {item, revision,
parts}` has everything; `board_change` or `item_change {…, revision, set, gone}` has the parts that are new or different and the keys
of those that are gone. A part has its `key`, and `part` says what it is: a board's `board` (the choices, and why nothing can be changed) and
`card`s, a page's `item`, `comment`, `attempt`, `document`, `file`, `blocker`, `subtasks`, and `history` (`work/shown.rs`, `work/page.rs`).

- **The host decides what's shown:** names, columns, the order (`place`, compared as text), where an item can be moved, and the
  choices. What a card offers is what `State::change_item` takes, which a test compares for every kind and state.
- **A change applies to exactly the revision before it.** An app that has another one missed something and watches again. The lines go
  straight into each connection's queue, in order, so that takes a fault.
- **What changed is told by the database** (`State::follow_work`): SQLite says which tables a commit wrote, and one that `state/shown_items.rs` reads
  counts up. So no writer has to remember it. One task works out everything that's open after that, once for many changes.
  SQLite doesn't report tables without row IDs: those never change without a row in one that has them, which a test with random
  changes checks. What a pass over a work folder couldn't save isn't in the database, and counts up by itself.
- **The reply to a change goes out after the lines that show it,** and PitonKit takes the change for done only once it applied them
  (`Connection.Event.reached`), so a screen never goes back to the old state for a moment.
- **Closing an item saves its attempts' work folders first** (`Daemon::save_before_move`), since it ends them. When that fails, such as with a full disk, the
  item stays as it is and the refusal says why. What Piton doesn't keep at all holds nothing up, or the item
  could never be closed: a file over 20 MB, a Markdown file that isn't UTF-8, or a whole folder it can't or mustn't read, such as one the user's settings close. The page names it.
- **A project's rules** (the names of Priorities, label groups) are read when something of it is opened or changed in an app, when it moves, and
  after an answer about trust, since that asks Git. A change itself always reads them anew. When they can't be read, everything still shows, `locked` says why, and nothing can be changed.
- **None of these requests builds the session list.**

Requests are taken in the order they arrive: what one does to a session (a message queued for pi, a watch) happens
before the next is read, so a client's messages reach pi in the order it sent them. Replies come when each request's
outcome is known, so a slow one (a stop waiting for pi to exit) doesn't hold up the others; replies can therefore
arrive out of request order.

| Request | Data |
| --- | --- |
| `sessions.list` | `{sessions, groups, chats}`: every session the host keeps but archived ones: `{key, project, checkout, workspace?, runtime, reviewers, title?, item?, state, ..., draft?, created_at, updated_at, message_at?, messages_waiting?}`. `checkout` is `{kind: "source"}`, `{kind: "new_worker"}` (a pending worker), or `{kind: "worker", name}`. `state` is `creating` (`run`, `step`), `live` (`status`, `active_at`: Unix ms of the status's last change or the launch, `clients`, `pid?`, `pi_id?`, `pi_file?`), `failed` (`run`, `step`, `error`, `message`), or `stopped` (resumes any time). `draft` is true when its prompt box has one ("Drafts"), absent when not. `choice` is a first run's model choices until it launches, absent when nothing was chosen. `workspace` is absent until a new worker is created. `item` is the session's current item: the latest it took up (`session_tracker_items`), else the one it was created for. `message_at` is Unix ms of its conversation's newest message, absent until it has one. `messages_waiting` counts other agents' messages its pi doesn't have yet, absent at none ("Messages between agents"). `groups` is `[{parent: {id, reference?, title, kind: "epic" \| "task"}, chat?, created_at, children}]`, each child `{kind: "session", session}` or `{kind: "group", group}` (a parent Task's group nested in its Epic's): sessions under their Epic or parent Task, each session once, headed by the parent's chat (see the session list). `chats` is the chats' list (see "Chats"). See "Sessions" |
| `sessions.subscribe` | `{}`; then pushes `drafts` once and `draft` lines on change, and `sessions` and `daemon {state}` lines on change |
| `drafts.list` | `{drafts, revision}`, as the `drafts` line has it. See "Drafts" |
| `daemon.state` | `{state}`: `host_id`, `keep_awake` (enabled), `awake` (held now), `sessions` (live count), `logging` (`policy`, `default`), `credential_refresh` (`state`: `none`, `waiting` with `secrets` and `sessions` (`session`, `title?`, `status`), `restarting`, `ended` with `restarted` and `failed` (`session`, `message`), or `canceled`; see "Credential proxy"), `settings` (each with `key`, `scope` (`host`, `client`, `project`), `value` (a client setting's on this connection's device), `location` (`file` with `placement` `shared`, `local`, or null; for a client setting, `devices` with `sections`, the value of each section the file sets, and `section`, the one in effect on this device or null; or, for a value the global pair merges entry by entry (a `[sandbox]` map, `presets`, `workers.clone.skipped_paths`, `models.profiles`), `entries`: each entry of each file, the local one before the shared one for the same entry, with `entry`, `value` (as the file writes it; a profile's is its model choice), `placement`, `overridden` (`no`, `whole`, or `options` with `keys`: a preset's options the local entry sets), and a list item's `options` (`key`, `set?`, the `value` in effect and its `source`: `shared`, `local`, or `default`)), `value_type` (`bool`, `text`, `command_line` (a command as one line, as typed in a terminal; the daemon splits it, quotes and backslashes only, into the file's list of arguments), `text_list`, `integer` with `min`, `max`, `step`, and `unit?`, `integer_or_word` with an `integer`'s fields, `start` (the number a change from the word starts with), `number_title`, and `word` (a choice), `duration` with `never`, `choice` with `options`, `choice_list` with `choices` (each `name`, `description?`, and `options?`: `key`, `title`, `values`, `default`), `map` with `values` and `placeholder`, `models` (its value is `{kind: "profile", name, choice}`, `{kind: "own", choice}`, or null), `model_profiles`, `text_pairs` with `placeholders` (an example of each half), `session_widgets` with `widgets` (each `name`, `description`, and `extends`), `token` with `token_type`; a choice or a value is `{name, title?, description?}`), `applies` (`live`, or `restart` with `pending`), `place` (`section`, `subsection`, `advanced`, and `widget?`: the session widget a subsection is about, on whose own page a phone shows it), `title`, `description?`, `warning?`, `sorted?`: for a list shown by name (`projects.folders`, `projects.favorites`), each shown item's place in `value`, which keeps the file's order), `settings_sections` (each `section`, `group`, `group_title`, `title`, and `subsections` with `title` and `caption`, in order), `theme` (`resolved` or `error`, `contrast`, `themes`, `tokens`: each token the user can set, `{key, title, group, group_title, summary, advanced, token_type}`, with `token_type` `{kind}` (`color`, `length` or `number` with `min`, `max?`, `step`, and `unit?`, `font_family`, `font_weight` or `keyword` with `names`); `customizations`: the overrides in effect on this connection's device (every theme's, the theme in use's own, its palettes in use's colors), each `{target, token, setting}`, `target` `{kind: "every_theme"}`, `{kind: "theme", theme}`, or `{kind: "palette", theme, palette}`, `setting` a client setting as above with `value_type` `token`; see "Themes"), `settings_error`, `backup_problem` (why there's no whole backup of today, as the apps show it, or null) |
| `settings.set {scope, key, value, local?, section?}` | `{state}`; the key in the global file of `scope`; `value: null` resets. `host`, `project`: `local` moves the key between the shared and `.local` file; `section` is refused. `client`: `section` (`default`, `mac`, `mobile`, `iphone`, `ipad`) is required and `local` refused; a value sets that section and removes the narrower sections that apply to this connection's device, so it's the one in effect there; `null` removes only that section. A customization's key (`appearance.tokens."<token>"`, `appearance.overrides.<theme>.tokens."<token>"`, `appearance.overrides.<theme>.palettes.<palette>."<token>"`) is a client setting too, checked against the token catalog (the token exists, fits there: colors only in a palette, and the value parses for its type) |
| `settings.entry {scope, key, entry, file, change}` | `{state}`; one entry of a setting whose location is `entries`, in the global file `file` (`shared` or `local`) names and nowhere else: `change` is `{kind: "set", value}` (a map key's value, a profile's model choice, a flag's `{name, color}`, or the list item: its name, or a table with its name and options; a new entry is added), `{kind: "add", value}` (a new flag, `entry` being its name: the daemon makes its key, one neither file has), `{kind: "rename", to}` (a map key, a profile, or a text item), `{kind: "remove"}`, or `{kind: "move"}` (to the other file, refused when that file has the entry). Renaming or removing a profile is refused while a global file's defaults name it and no other global file has it. `settings.set` refuses a value for such a setting; `null` clears both files |
| `daemon.logging {policy}` | `{state}`; until it expires or the daemon restarts |
| `workspaces.tree` | `{roots, truncated}`; see "Workspace roots" |
| `tracker.issues {project, list: "priority" \| "recent"}` | `{state: "workflows_off", path}`, `{state: "no_tracker", reason: "absent" \| "disabled", path?}`, or `{state: "ready", provider?, items, problems?}`, items (`id`, `reference?`, `title`, `url`, `kind` (`epic`, `task`, `pull_request`, `unclassified`), `status` (`{state: "set", name, lifecycle?}` or `{state: "unset"}`), `priority?`, `created_at`, `prompt`); see "Tracker issues" and "Projects". `project` is the project's number; its source is checked against the roots |
| `tracker.search {project, query}` | The same reply: the item a reference (`#12`, `ENG-12`) or a link names (a GitHub issue or pull request, a GitHub Project item's pane: by `issue=owner|repo|n`, or by `itemId=`, which the daemon reads through GitHub's REST API, as the board's own links carry only the item, a Linear issue or Project), each with `worker` when the project has one for it; or a text search, which leaves those out. A link to another repository or team is refused, naming it |
| `projects.list`, `project.favorite {project, favorite}`, `project.open {project}`, `project.workers {project}`, `project.sessions {project, before?, limit?}` | See "Projects" |
| `draft.save {draft, target, text, at}` | `{draft, revision}`: the draft as kept (this one, or a newer one), or `{gone: {draft?, session?}, revision}` once emptied (no text, no images). See "Drafts" under "Sessions" |
| `draft.attach {draft, target, mime_type, data, at}` | As `draft.save`: an image (base64) added to the draft, created for `target` when needed. Refused with the reason: a type pi doesn't take, over 20 MB, over 10 images. See "Images" |
| `draft.detach {draft, image}` | As `draft.save`: `gone` when nothing is left (no text, no images) |
| `draft.image {draft, image}` | `{mime_type, data}`: one image's base64 data |
| `draft.retarget {draft, target}` | As `draft.save`; a new session's draft only |
| `board.watch {project}`, `board.unwatch {project}`, `item.watch {item}`, `item.unwatch {item}` | `{}`; a watch sends everything first. See "Boards and items" below |
| `items.search {query, project?}` | `{items: [{id, project, name, title, kind, state}]}`, 50 at most: the one a number or reference names (`P-12`, `p12`, `#12`, `12`), then those with every word in the title, then in title and text; open ones first |
| `work.change {key, change}` | `{item}` once every open board and page was sent the change, or `{refused: {code: "changed", now, yours} \| {code: "other"}, message}`. `change` is one of `WorkChange` (`daemon/work_changes.rs`); the same `key` again is applied once |
| `document.revisions {document}` | `{revisions: [{number, by, at}]}` |
| `document.text {document, revision, from?}`, `item.file {content, from?}` | `{data, size}`: at most 4 MiB from the byte `from` on, in base64, and how long all of it is: a WebSocket message the apps take has 16 MiB |
| `attempt.scratch {attempt}`, `attempt.remove_scratch {attempt, seen}` | `{scratch?: {folder, files, bytes}}`, the scratch files there are to remove, and `{}` once they're gone, also when they were already. `seen` is that `scratch`. Refused for an item that isn't finished, while a session runs for it, and when the files are others by now. See "Removing scratch files" |
| `session.create {draft, expected}` or `{target, text, title?}` | `{session}` (its list entry, its steps started), `{chat}` when the item is an Epic's or a parent Task's (the first prompt went to the parent's chat: "Parents start in their chat"), or `{trust_needed: {about, source, repository, asked, grants, added, resources: {pi, mcp_servers}}}` when the repository, a folder above it, or its fnox files (`about`: `repository`, `folder`, or `fnox`) need the user's trust first (nothing created). `repository` is the number the answer names, and `asked` why it's asked (`first_time`, `new_grants`, `another_repository`). `expected` is the displayed target for a saved draft; its creation also answers what became of the draft, as `draft.save`. `target` is a new session's (`project` a checkout under a root; a worker names its project and itself). See "Sessions" |
| `session.retry {session, approve?}` | `{}`; runs a failed session again from its failed step; `approve` is the commit a new worker's protected-files refusal named |
| `session.resume {session}` or `{project, file}` | `{session}`; a stopped session, or a pi session file of the project no record has (it becomes a session) |
| `session.discard {session}` | `{}`; a failed first run; a failed resume goes back to `stopped` |
| `session.rename {session, title}` | `{}`; any state |
| `session.mark_unread {session}` | `{}`; any state, a chat's session too; no push |
| `session.flag {session, kind, note?}` | `{}`; any state, a chat's session too: flags it, or changes its flag. `kind` is a key of `DaemonState.session_flags`; one that isn't is refused, unless the session has it already. `note` keeps its lines, trimmed, and is refused over 500 characters. See "Flags" |
| `session.clear_flag {session}` | `{}`; its flag cleared, if it has one |
| `session.replace_flag {kind, with?}` | `{}`; every session flagged with `kind`, archived ones too, gets `with` and keeps its note, or is cleared without `with`: the user removes the kind |
| `models.list {session}`, `{chat}`, `{target}`, or `{settings: "models"}` | `{providers: [name], models: [{provider, id, name, thinking, default_thinking?}], default: {model?, thinking}, profiles?}`: what a session can use and starts with; a live session's from its pi, otherwise its project's (see "Models"); for `settings`, what the Assistant can use, with the global profiles. The first list in a project takes seconds |
| `commands.list {session}`, `{chat}`, or `{target}` | `{commands: [{name, description?, kind}]}`: what the prompt box offers after a `/`, `name` as it's inserted and `kind` one of `command`, `prompt`, `skill`; a live session's from its pi, otherwise what a session there would have. The first list in a project takes seconds. See "Commands" |
| `files.list {session}`, `{chat}`, or `{target}` | `{kind: "files", root, files, truncated}`: the files of the checkout the session has or will have, from its top folder `root`: tracked and untracked, never ignored, at most 50,000; for a worker not made yet, those of the branch it starts from. `{kind: "no_checkout"}` outside Git. What the explorer shows, and the prompt box offers after an `@`. See "Files and sessions in the prompt" |
| `agents.list {session}`, `{chat}`, or `{target}` | `{agents: [{address, kind, name, item?, worker?, state}]}`: the project's agents a message in that prompt box can reference, its own left out. See "Listing agents" |
| `agent.find {agent}` | `{found}`: `{session, place, title?, project?}`, where a referenced agent is found, as a search result says it (`place`: `session`, `chat`, or `archived`); null once it was deleted |
| `session.choose {session, model?, thinking?, reviewers, titles?}` | `{}`; a complete model choice: a live session's pi takes model then level from its next turn and the record the reviewers (titles ignored); refused with pi's message when it doesn't take the model, before the rest. A failed first run's is saved for its retry. Refused in any other state |
| `session.set_reviewers {session, reviewers}` | `{}`; change the live session’s reviewers for subsequent reviews |
| `session.set_gates {session, gates: {plan, submit, ship}}` | `{}`; a session's gates, live or stopped, each `true` (waits) or `false` ("Gates"). Refused for a chat's session: its gates are its chat's (`chat.set_gates`) |
| `session.mcp_server {session, server, action}` | `{}` once pi took it; `action` is `reconnect`, `sign_in`, `turn_off`, or `turn_on` (for the session only). The `context` line says how it ended. Refused for a session that isn't live and a server it didn't report |
| `session.project_app {session, name, action}` | `{}`; `action` is `open` (on the daemon's Mac, whichever device asks; refused while the run isn't ready), `reset` (replies as it begins; the `context` line says how it goes on), or `stop` (once nothing of it runs). See "Project apps" |
| `session.set_model {session, model: {provider, id}}` | `{}`; a live session's model from its next turn. Refused with pi's message for a model pi doesn't have. The model is an object of its own: its `id` would be the request's |
| `session.set_thinking {session, level}` | `{}`; a live session's thinking level from its next turn, clamped to the model's |
| `session.delete {session}` or `{project, file}` | `{}`; a session for good, with pi's file, or an unrecorded file of the project's History. See "Sessions" |
| `worker.delete_check {path}` | `{state: "deleting"}` (it's being deleted already), `{state: "gone"}`, or `{state: "ready", worker: {name, path, label?}, sessions: [{key, title?, now, fate, flag?, unsent}], chat?: {chat, name, now, fate, flag?}, leftovers: {review?, changes, commits}, children: [{worker, reference?, unfinished, sessions, chat?, leftovers}], seen}`: every session in the worker with what it's doing (`starting`, `idle`, `working`, `needs_input`, `stopping`, `stopped`) and what deleting does to it (`archived`, `removed`), whether its box has a prompt that was never sent, the chat that runs there (`fate`: `history`, its parent's, which moves to History with it, or `stays`), the work it would lose (`changes` and `commits` are each `{state: "listed", first, total}`, at most 200 listed, or `{state: "unreadable", message}` when Git fails; `commits` has the stashes too; `review` is an incoming PR's unpublished work), and for a parent's worker each child's worker deleted with it (`unfinished`: its item isn't Done or Canceled) |
| `worker.keep {path}` | `{}`; a worker whose deletion failed stays, its sessions stopped |
| `worker.clear {path}` | `{}`; tries again to remove what's left of a deleted worker's files. The session list shows how it goes on |
| `worker.delete {path, seen, delete_sessions?}` | `{state: "deleting"}` once it's accepted (the session list shows how it goes on; sent again, it joins it), `{state: "gone"}`, or `{refused, message}`: `changed` when any worker's folder, sessions, or leftovers differ from `seen`, a listed file was written again with no agent shown at work, a session is busy or flagged that wasn't, or a child's worker came or went (check again). Leftovers, live sessions, and children's workers don't refuse: the user confirmed them. Children's workers go first, the parent's last. See "Sessions" |
| `trust.decide {workspace, about, source, decision, repository, grants}` | `{trust}`: `decision` is `trusted` or `declined`, for the question about `source` (one of the workspace's own; `about` is `repository`, `folder`, or `fnox`), and the `repository` (its number) and the `grants` the user was shown; refused when either changed since |
| `session.stop {session}` | `{forced}` |
| `session.restart {session, interrupt?}` | `{state: "restarted"}` once the session is live again on its file, or, without `interrupt`, `{state: "unfinished", working, needs_input, queued}` when a restart would lose something: nothing changed. Refused when it isn't live, is stopped meanwhile, doesn't launch, or isn't back within 140 seconds. Live means that its pi loaded, or has been loading for 20 seconds. See "Restarting a session" |
| `session.compact {session}` | `{}` once pi has its `compact`; the state's `compaction`, then the summary or a notice, say how it goes. Refused while the session works or asks something: pi would abort the run |
| `session.watch {session, from?, limit?}` | `{}`; then a `snapshot` (or, with `from: {view, seq}`, a `catch_up` when it can) and every change, and for a live session its `context` lines. A session no pi runs (stopped, archived, a result's file) is read from its file: its snapshot's `state` is null and nothing follows it; `conversation.*`, `session.image`, `session.tool_output`, and `session.tool_diff` answer for it while it's watched |
| `session.unwatch {session}` | `{}` |
| `conversation.history {session, before, limit?}` | `{items, has_more}`: items before item id `before` |
| `sessions.search {query}` | `{results: [{session, place, title?, project?, role, at, text}], words, more, reading}`: the newest 100 messages of any session with every word of `query` ("Search"). `session` is what `session.watch` takes, running or not; `place` is `{kind: "session"}`, `{kind: "chat", chat}`, `{kind: "archived"}` (its worker was deleted), or `{kind: "file", file, resumable}` (no record has it); `text` is the message around the match, on one line; `words` are what the apps mark; `more`: there are older ones; `reading`: the index still has files to read |
| `conversation.find {session, text}` or `{session, words}` | `{matches: [{item, count}]}`: the messages of the whole conversation that have `text`, in any case, or every one of a search's `words`, oldest first, and how many times |
| `conversation.locate {session, role, at}` | `{item}`: the item that shows a result's message, null when the conversation doesn't have it |
| `session.tool_output {session, call_id}` | pi's full tool result, images as references |
| `session.image {session, image}` | `{mime_type, data}`: one image's base64 data, by the id in its reference |
| `previews.list {session}` | `{previews: [{id, title, seen, revisions: [{number, at, variants: [{name, content: {kind: "page"}}]}], comments}]}`: what the session's agent showed, running or not, previews and revisions oldest first; `seen` is the newest revision opened on any device, 0 for none; `comments` are the user's, by number: `[{number, revision, variant, size: {name, width, height}, target, text, at, state}]`, `state` one of `{kind: "draft"}`, `{kind: "sent", at}`, and `{kind: "answered", at, revision, text}`, and `target` one of `{kind: "element", on, role?, name?, value?, test_id?, text?, bounds}`, with a `tag` and a `selector` when `on` is `page` and neither when it's `simulator`, and `{kind: "position", on, x, y}`. See "Previews" |
| `preview.page {preview, revision, variant}` | `{data}`: a variant's HTML in base64, by its place in the revision; the revision is seen from then on. Refused when it isn't kept |
| `comment.add {preview, revision, variant, key, size, target, text, picture}` | `{number}`: a new draft; `key` is the client's id for it, so one sent twice is one comment; `picture` is the part it's about, a PNG in base64 |
| `comment.edit {preview, number, text}`, `comment.delete {preview, number}` | `{}`; refused for a comment that isn't a draft |
| `comments.send {preview}` | `{}` once the session took every draft on the preview, as one message from the user; refused, the drafts kept, when it isn't running or there are none |
| `session.file_review {session, question}` | `{files: [{path, language?, diff}]}`: the diffs of the files a question would change, in its subject's order, highlighted. `diff` is `{kind: "files", blocks, old, new}` (a diff) or `{kind: "hunks", hunks: [{removed, added}]}`, each side highlighted code. Refused when the question isn't open or isn't about a change. See "Code highlighting" |
| `session.tool_diff {session, call_id}` | `{path, language?, diff}`, as one of `session.file_review`'s files: an `edit` or `write` call's diff, highlighted, against the file before the change. Refused for an unknown call or another tool. See "Code highlighting" |
| `session.file {session, path, preview?}` | `{path, content}`: one file of the session's checkout, by its path from the top folder, highlighted. Refused outside a Git checkout, as the next two are. `content` is `{kind: "text", language?, shown, more}` (`shown` is highlighted code; `more` counts the lines a `preview` left out: it has at most 1,000 lines and 256 KB of text) or `{kind: "unavailable", reason}`: `binary`, `too_large` (over 2 MB, or over 8 MB as a reply even without highlighting: a client's connection drops on a message over 16 MiB), `missing`, `outside` (its symlinks lead out of the checkout), or `unreadable`. A highlighted file over 8 MB as a reply comes plain. See "Code highlighting" |
| `session.changes {session}` | `{root, unstaged, staged, truncated}`: the checkout's uncommitted changes, each `{path, status}`: `added`, `modified`, `deleted`, `untracked`, or `conflicted` (listed once, unstaged). A rename is a deletion and an addition. At most 50,000 in all |
| `session.change_diff {session, path, scope, preview?}` | `{path, content}`, as `session.file`, `shown` a diff (as `session.file_review`'s `files`). `scope` is `unstaged` (the index against the working tree; a conflicted file, `HEAD`), `staged` (`HEAD` against the index), or `uncommitted` (`HEAD` against the working tree). Without `preview` it has every unchanged line, for the client to fold; with it, those within 3 lines of a change. A file without such changes has no `changed` block |
| `code.highlight {language?, code}` | `{language?, text, runs?}`: `code` highlighted; `language` is the one the name resolved to, absent when the code came back plain. See "Code highlighting" |
| `session.send {session, message_id, text, mode?}` | pi's response data. Always pi's `prompt` with a `streamingBehavior`, so pi, not the daemon's view of its status, decides whether a run is active: `prompt` (default) and `follow_up` start a run when idle and queue a follow-up during one; `steer` steers a run. pi gets one prompt at a time (see "pi version"). `message_id` is the client's id for the message: a repeat with the same id reaches pi once and gets the first reply (see "Lost replies"), and what it becomes carries it (see "Sent messages"). The reply adds `view` and `seq`: the view's point whose state shows the message. `draft`: the box's draft, whose images go with the message (pi's `images`); the draft goes once pi accepts it. When the box holds a queued message (`queue.edit`), it's saved as edited instead: `{disposition: "edited"}`, in its place and lane whatever `mode` says (while idle, what's next goes at once), and the box gets back what it had. The reply says what the box's draft is now, as `draft.save` |
| `session.abort {session}` | `{}` |
| `queue.remove {session, message}`, `queue.switch {session, message}`, `queue.send {session, message}` | `{}`, or `{refused: {code}, message}` when it can't (`already_sent`, `sending`, `being_edited`). Switch moves it to the other lane's end; send sends it now, only while the agent is idle (a run of its own, which releases what an abort kept); while it works it's refused (`agent_working`), since the message goes at its boundary anyway. See "The queue" |
| `queue.edit {session, message, draft}`, `queue.cancel_edit {session, draft}` | As `draft.save`: the session's prompt box (its draft, under `draft`) with the message's text and images, or, on cancel, what the box had (and, while idle, what's next goes). `{refused: {code}, message}` as above, or `other_editing` |
| `session.answer {session, question, answer}` | `{}`; `answer` is `{answer, fields?, reason?}`: one of the answers the question offers, the value of every field that shows, and why, for a denial that takes a reason. Refused, with why, when it doesn't fit (the question stays), or when the question was answered or ended. See "A question on the wire" |
| `session.approve {session, question}` | `{}`: a plain yes from a notification, the question's first answer with what its fields open with. Refused when the question needs more than a yes, or was answered or ended. See "Notifications" |
| `credentials.list` | `{state: "fnox_off"}`, or `{state: "ready", secrets: [{secret, sessions}], sessions: [{session, title?, status}]}`: the secrets the live sessions' fnox proxies use, none when only the daemon's own tokens can be refreshed. See "Credential proxy" |
| `credentials.refresh {secrets, wait?}` | `secrets` is `{kind: "all"}` or `{kind: "named", names}`. `{state: "busy", sessions}` (some are busy and `wait` is false: nothing changed), `{state: "waiting", sessions}` (the daemon state shows it), or `{state: "done", restarted, failed}`. Without a session that it's for, it's `done` at once when the daemon keeps tokens of its own. Refused when it keeps none and no session runs behind the proxy or none uses those secrets, when another refresh waits or restarts, or clearing fnox's daemon fails |
| `credentials.cancel` | `{}`; the waiting refresh is canceled. Refused when none waits |

A session's `project` is `{id, name, path}`, absent for the Assistant's, whose folder is no project's, and its `checkout` is `{kind: "source"}`, `{kind: "new_worker"}` (not createdyet), or `{kind: "worker", name}` for a worker `<repo>.workers/<name>`. The daemon decides it the way it does for the
sandbox (the worker's `agent.source` git config, accepted only for the `<repo>.workers/<name>` layout next to
`<repo>`), so clients never parse folder names: a repository whose own name ends in `.workers` stays a project. The
apps list projects by name. Each project shows its chat and threads, then its drafts (sessions not created yet),
then its other sessions, with its parents' groups among them. Threads appear newest first by creation, and so do the
other sessions and the groups, in one order (a session's `created_at`, and a group's own: "Nesting" below). Neither
state nor checkout affects that order, so creating a worker moves neither the session nor its parent group. Stopped sessions fold under one row, but the flagged ones ("Flags"). Since the order doesn't show what needs the
user, each project's header has a red bell with how many of its sessions and chats are unread, then one pill per reason, each in its status dot's color and shown only above zero: the
sessions needing input (warning) and the failed ones (danger); then its session count and its menu (New Session,
History) under a `…`. An icon-only control (`PitonButton`'s `.glyph`) has the same hit room on all four sides of its
symbol; at a row's trailing end (`glyphEdge()`) that room reaches past the row's edge, so the symbol lines up with the
cards under it. Cards are tiles (`PitonTile`): solid fills without an outline; nothing lightens under the pointer, the
Mac's pointer becomes a hand over what's clickable (`pointingCursor`), a card or a panel link; an unread session's card or chat's row has a red bell on its top trailing corner
(`unreadBell`, tokens `unread.background` and `unread.text.color`; "Notifications"), and the stopped fold their count; selection
is the selected fill, square leading corners in every corner style (`PitonShape.squaredLeading`), and a straight
accent bar the card's full height at its leading edge, without the native Mac row highlight; the bar is as wide as the
project header's marker (`tile.selected.indicator.width` defaults to `{marker.width}`), so a top-level card's bar
continues the header's line. The list leaves room after its last row and shows no scroll bar, as the conversation
doesn't (below). A card's symbols (draft,
host, clients) take no height of their own and each line keeps its text's height, so a mark appearing never changes a
card's height (some symbols are taller than the text in some fonts). Their density is `[workspace.session_list] cards` (per
device; Settings > Workspace > Session List):

- **Normal:** `SOURCE` or the worker's name, uppercase, at top left and the state at top right; the title; then the
  current item's reference (the latest item it took up; no other marks), a shield in the warning color when it runs on the host (sandbox, the default, shows nothing), and
  the devices symbol and the count of attached clients; at the trailing end, `square.and.pencil` when the session's
  prompt box holds an unsent draft (the host's, so every device shows it), then when the conversation last moved
  (`now`, `4m`, `2h`, `3d`, `5w`: `RelativeAge`): its newest message's time, the entry's `message_at`, kept in the session's record as its live
  pi reports it, so a restart or a stop doesn't change it. A session with no message yet shows none.
- **Compact:** one line: the state's dot, the title, and the draft mark.

There are no separate worker headers. A block of the conversation's history reads by its fill, and its marker when it has
one, without an outline: messages, tool calls with their output and diff boxes, summaries, notices and errors, and other
agents' messages. A message's code blocks, and diagrams, which share their panel, have an outline (`color.border`) around
their fill. A queued message, which has no fill, keeps its dashed outline, and a question's card its own, which says
whether it has the keys.

**What the list shows** is one value (`SessionListContent` in PitonKit): the projects, their rows, what's folded, and what a filter
leaves. The list draws it and the keys go through its `order`, so they can't disagree.

**The filter** (`SessionFilter`; `ActionHandler.sessionFilter` is the window's). A criterion is one value of one filter: Project,
Agent, Stage, Flag, Unread, Draft, or Last Activity. A row has a set of them (`SessionListFacts`), and stays when it has one of the chosen in
every filter that has any, and every word of the text in its title, project, worker, reference, flag and note, or its parents' names. What
a row can't have hides it: a session not created yet has no agent, so any Agent value does. Agent is what the agent does, whatever word the
card shows; Stage is the stage the daemon sends. The chosen values are kept on the device (`SessionFilterPreferences`), the text isn't.
They're kept with their host, since a project's number belongs to one: on another host the chosen projects go, and the rest stays.
While it's on:

- a parent that doesn't match stays over a child that does, dimmed; the keys pass it by and no count has it;
- stopped sessions that match show without the fold, and each project's header has how many of its rows show;
- the open session keeps its row, with a dashed outline, when it stops matching, until another opens or the filter changes;
- a line under the field says how many show, and how many of the hidden are unread or need input.

**The filter's field and its dialog** are one state machine (`SessionFilterInput`): what's typed, and the dialog's page (every filter, or one's
values to check with the keys). Three letters of a filter's name open its page, and so do two of a value's, on that value: the one of
that name, else the first that starts with the text, else one with a later word that does. A filter's name isn't looked for in the
sessions; a value's is, until a value is checked, and the page's last row looks for either. Enter takes the row it's on, until Tab or a click
changed a check: then it only closes. Shift-Tab right after Tab takes that back, by the values there were before it; elsewhere it unchecks
the row it's on and goes up. Esc goes back to every filter, then closes; ⌘W closes. The field's keys come before the window's while it has the
caret (`OverlayKeys`), and the sidebar is the focused area then. The caret stays in the field: the dialog is drawn beside the sidebar
(`SessionFilterPanel`), so what it leaves stays in sight. In a window with one column (an iPhone's, a narrow one of an iPad), it's under the
field when typing opened it and a sheet from the button (`SessionFilterModel.presentation`, which the window sets from its size class). The
sheet is built as a prompt box's settings are (`PitonSheetPage`): a row per filter with what's chosen, which pushes a page of its values. There
the field is part of the navigation bar (`safeAreaBar`), one surface with the title.

**Chats in the list.** Each project's first row is its
chat ("Chats"); a favorite project is listed even with nothing running, for its chat, and any project while an Epic's or
parent Task's chat in it has a session.

**Nesting.** An Epic's or parent Task's sessions sit under that parent: its own sessions (an Epic's `/epic` session
from before chats) and its children's. The group's head is the parent's chat, a chat row with the kind tag before the
title; a parent with no chat yet gets a header with its kind, title, and reference that selects nothing
(`ParentHeader`). The children are indented under the head, with one hairline from under it down to the last child,
turning with a small rounded corner into that child's first line (a nested group's head, for a nested group); no
frame, no fill. Each item of a group is a list row of its own (`GroupedSessions.lines`, `GroupLine`): indented by its
depth, each row draws its slice of the hairlines (`GroupRails`), so a nested card has its own context menu, swipe
actions, and selection, as a top-level card has. A group's rows sit 4 pt apart, closer than the 8 pt between ordinary
rows; its last row (`GroupLine.closesGroup`) is spaced from what follows as any other row. Groups mirror the work as a tree: a parent Task under an Epic is its own
group nested in the Epic's, so every session appears once. The daemon decides the groups and sends them with the list
(`groups`, `session/groups.rs`): from each project's work relations (`State::parents`: started Epics and parent Tasks
with their children's items in plan order, planned and started) and the parents' chats (one the relations don't record
yet is a parent with no children: `with_started`); a session goes to its nearest
parent (a subtask's parent Task, not that Task's Epic), a session for a parent's own item to that parent, and a group
exists when it holds a session or its parent has a chat. A group's `created_at` is its parent's chat's, so the group
keeps its place as its children's sessions start, stop, and go away: only new top-level rows appear above it. A group
whose parent has no chat takes its oldest listed session's, and can move when that session is removed or a chat is
created. The apps order the top-level groups and the sessions in none together, newest first by creation (`ProjectRow`,
`GroupedSessions`), and decide nothing else;
each card's context menu is the system's, on the card (on touch its long press lifts the card's shape, not the row);
on touch the rows are a native list (its row selection, swipe actions), on the Mac a plain stack in a scroll view, so a
right-click and the menu's outline are the card's own and a group's hairlines run unbroken; a project's
stopped sessions fold inside groups too, and the next and previous session actions move through the chats and cards in
the order drawn.

**Piles of shipped sessions** (`ShippedPile`). In a group, each card that says Shipped is covered by the next one, so only
its first line shows: its worker and its status. The order stays the group's: each run of shipped cards between others is a pile of its own,
and the card after it covers its last one. With no card there (the group's end, or a nested group with only a header), that one stays whole. A flagged
card isn't covered, nor is any while a filter is on (it lists what it matches) or with compact cards (one line already).
A click or a tap on a covered card expands its pile and opens its session; in a window with one column, where opening it would
take the list away, it only expands (`ActionHandler.press(covered:in:)`). A row over the expanded pile ("Stack 3 shipped") collapses it.
In the focused sidebar → and ← expand and collapse, from any of its cards, and open nothing. Expanded piles are the window's, unsaved, kept by their sessions
(`ActionHandler.expandedShipped`): one that ships into an expanded pile leaves it expanded. A covered session is opened as any
other by the keys and the pickers, and its line is then drawn as selected. A covered card never reaches out of its row, since the
native list clips and orders its rows itself: the next row draws its end behind its own card's corners (`coveredTileEnd`).

Switch Session (⌘T, `app.switch_session`, also in the Go menu and the palette) opens one picker over the chats, the live
sessions, and the drafts of sessions not created yet, where the order does follow state: the unread ones first
("Notifications"), then those with a flag of high priority, then the rest, then those with one of low priority ("Flags"), all ordered needing input first, then drafts, then
working, then idle, then the chats and flagged sessions that aren't running, then the chats never used; within each, the
latest activity first (a live session's `active_at`, a draft's last edit, a chat's last message) (`Store.switchable`). A
chat takes its session's status. Stopping, creating, failed, and stopped sessions are offered only when they're flagged;
every chat is. Each row is the title (a
draft's first line, a chat's name) over its project and, when it's for a tracker item, the item's reference
(`app · #12`), with its kind tag (App, Project, Epic, Task, Session, Draft), its status in the status's color, and
last its flag's badge and the red bell when it's unread, on the right; a flagged row's subtitle goes on with the first
line of its note. A search matches each of its words in the title, the project, the checkout, the reference, or the flag's name
and note. ↩ shows the session or chat, or opens the draft, in the window, and ⌘↩
(`session_picker.open_floating`) in the floating panel, over what the window shows. With the floating panel open, both
switch what it shows ("Floating panel", above). The list is taken as the picker opens, so rows don't move while choosing.

**Flags** (`session/flag.rs`). The user flags a session or chat to come back to it, with an optional note saying why. Unlike
unread, which means there's something new to read, a flag is the user's alone: only they set, edit, or clear it, and nothing
that happens in the session changes it. No reply, tool result, or message an agent gets carries one.

- **Kept** in the state database (`session_flags`) with its kind's key, so it's the same on every device. It refers to its
  session, so none is kept for a session that's gone, and says who set it (`by`): always the user, with room beside theirs for
  an agent's (#974). A chat's is on the session that runs it and moves to the chat's next one (`State::move_flag`).
- **Kinds:** four defaults (`DEFAULTS`: Needs Decision, Needs Review, Monitoring, On Hold), with `[sessions.flags]` of the host file, the
  file for preferences that are the same on every device, over them: an entry adds a kind or changes the one of its key, and
  `false` removes it. So adding one keeps the defaults, and none is special. A kind has a `name`, a `color`, a
  `priority`, and, for lists, an optional `short` name. The daemon resolves a flag's kind each time it sends it (`FlagKinds::shown`), so a new name or color
  shows at once; one whose kind is gone is sent without it, and shows as a gray outline with its note. The key on the
  session stays, so a kind that comes back (a checkout of other dotfiles, a slip in the file) finds its sessions. Settings
  adds a kind by its name and the daemon makes the key; renaming never changes it. Removing one there asks what its sessions
  get instead (`session.replace_flag`).
- **Order** is the user's too: `flag_order` names the kinds that come first (`FlagKinds::ordered`), and the rest follow, the
  defaults first. It's a key of its own because a default no file sets has no place in one. Dragging a row in Settings writes
  all of them.
- **Priority** (`FlagPriority`: high, normal, low) is where ⌘T lists a flag's sessions; nothing else is ordered by it, so a card
  doesn't move as it's flagged. An entry that changes a default without giving one keeps the default's.
- **Colors** are names, never values: each is a theme token (`flag.red.color` to `flag.gray.color`) that follows a color the
  palette already keeps readable, checked for contrast on what a flag is drawn on.
- **Shown** by the daemon's `SessionEntry.flag`: its name as a badge in its color (`FlagBadge`), its note as text. A normal
  card has both on its last line, in the clients' place, so it's no taller than another; a compact one has the badge after
  the title and the note under it; a chat's row and a thread have both on a line of their own (`FlagLine`). Lists show the
  note's first line, with all of it in the tooltip; the strip over the prompt box (`FlagStrip`) has all of it, and scrolls. ⌘T
  and the project's History show it too.
- **Set** in the flag panel (`FlagPanel`, ⌃F), made for keys and the mouse alike: a row per kind and
  Clear Flag, each with its key, and the note's field under them, which keeps the focus. The field isn't on top, where a
  picker's search is. The arrows go through the rows and the note's lines as one column.
  The strip's note is edited in place (`FlagNoteEdit`); while it is, no key reaches a question or the prompt box.
- **It doesn't disappear unnoticed.** A stopped session that's flagged stays out of the fold, and a thread in the list.
  Before a worker goes with one in it, the user is told which and what they say, whoever deletes it ("Workers").

#### Search

**What's searched** is what the user and the agents said, as it reads on screen, but for a file's chip, which is found by its whole path: a message's Markdown without its marks,
link addresses, and diagrams' sources, a chat's time stamps, or pi's notes about images (`cli/src/search/`). Tool calls,
their output, thinking, and summaries aren't: they'd bury the messages.

**Search Sessions** (⇧⌘F, `app.search_sessions`; a button over the session list on touch) is a view over the whole window
(`SearchBrowser`), so going through many results takes no reopening. At the left, the field and the results by session, the
session with the newest one first; each is the message's text around the match, with who wrote it and when. A message
matches when it has every word, in any order, each the start of a word. At the right, the selected result's conversation,
at its message, the words marked: only to be read, a running session's too, so it has no prompt box, questions, or queue.
Reading one starts no agent, and leaves the session's own screen where it was (a finder and rows of its own). It's one of
the window's modals. ↑↓ go through the results while the field keeps the focus, and Esc and ⌘W close it; its other keys are
the keymap's, in its context (`search`, with `conversation` inside it): ↩ opens the result, ⌘G and ⇧⌘G go through the
conversation's matches, the selected result following them, Scroll Sidebar's keys scroll the results, which are the
sidebar there, and the conversation's keys scroll it. It lives as long
as the window (`ActionHandler.searchBrowser`): ⇧⌘F brings it back with its text, result, and place. Narrow (the iPhone), the
results are a screen and a tap opens the conversation over it.

↩, a double click, or Open closes it and shows the session in the window, at the same message, a third down the screen. The
marks stay, for ⌘G and ⇧⌘G, until Esc. A session the list doesn't
have (its worker was deleted, or no record has its file) opens as a conversation of its own (`SessionScreen.past`), only to
be read; a file whose checkout is still there offers Resume, and its session takes the conversation's place.

- **Covered:** the sessions Piton keeps in any state, archived ones included, every file of the chats' chains, and the pi
  files of a project's checkouts no record has: a conversation a session left with a new one, or a session run outside
  Piton. pi names a checkout's folder after its path, so those of deleted workers are found by the project's `.workers`
  prefix (`pi::sessions::checkout_files`).
- **The index** is `search.db` in the state folder (FTS5, words cut at anything but letters and digits, without accents).
  All of it comes from pi's files, so it isn't part of the state database: never migrated, exported, or backed up, and
  another version's is deleted and built again. One thread writes it (`daemon/search.rs`), a file at a time, the last
  changed first. It compares every file's size and time as the daemon starts and when a search asks (at most every 10
  seconds), and reads a session's own file two seconds after a message arrives there. Only lines added since are read
  when they carry the indexed branch on; otherwise the file is read again along its active branch. A search reads through
  a connection of its own and waits 0.4 seconds at most, then answers with what's there and `reading`; the view says
  older sessions are still being read, and asks again each second.
- **A message is named by its role and time,** never by an item id, which is one view's: `conversation.locate` finds the
  item in the view the app has.

**Find in Session** (⌘F, `app.find_in_session`; Find in the session's menu on touch) opens a bar right over the
prompt box of the conversation in front, or over a stopped session's Resume, in the room the conversation leaves it, so it covers no message (`FindBar`, its state `ConversationFind`): the text, "3 of 12", and the buttons around the
current match. A file's chip matches by what it shows. The host counts the matches over the whole conversation, a chat's earlier sessions included
(`conversation.find`), so what isn't loaded counts; going to one loads the pages back to it first. It takes the text as
typed, in any case. It starts at the newest match, since a conversation opens at its end, so ↩ goes up and ⇧↩ down; ⌘G and
⇧⌘G are Find Next and Find Previous. Esc closes it wherever the focus is, and ⌘W does before it closes the panel or the
window. The keys go by the `find` context, which is on the path while matches are looked for or marked. Messages that arrive are looked in too, and the current match stays.

The list marks matches over its texts (`RowMatches`, `MatchMarks`), inside code blocks and wide tables too, so no row
changes height. Where a match is in its message comes from the row's own layout, without a view, so one deep in a tall
message scrolls into view.

Four triggers start a new session, each with one flow, so a project row always says what ↩ does there (where a
project's own setup would lead is only known after opening it): New Session (⌘N, `app.start_session`) picks a project, then
opens an empty prompt in the project's default checkout; New Session from Tracker (⌃N, `app.start_session_from_tracker`) picks a project, then
opens its tracker issues; New Session in Current Project (⇧⌘N, `app.start_session_in_current_project`) and New Session from
Tracker in Current Project (⌃⇧N, `app.start_session_from_tracker_in_current_project`) do the same for the project on screen
without the projects, and can't run with none on screen. ⌃N takes macOS's Emacs-style "move down a line" from text
fields (↓ does the same); ⌥N would have taken typing ˜ and ñ. The projects are a picker: favorites and recent projects
(the project on screen preselected), then every project under the roots (`workspaces.tree`) as a folder tree under On Disk,
its folders closed: ↩ or a click opens or closes a folder (`project_picker.toggle_folder`), → opens it and ← closes it (`project_picker.open_folder`,
`project_picker.close_folder`), ← on a project selects its folder (`project_picker.select_parent_folder`), a click on a chevron toggles it. The
arrows' actions give the keys back to the field's caret while a query is typed. A project listed above shows in the tree only inside an open folder. Every picker grows with its rows up
to `picker.height` of the window or `picker.max.height`, whichever is less, then scrolls; the command palette stops at `picker.rows.max` rows. A search lists projects only, each once, wherever they are in the tree, by name and path (the path
under the home folder), the better match first and a name before an equally good path. Choosing a project asks its trust question first (`project.open`). On a project row (`project_picker` context), ↩
(`project_picker.choose_project`, Choose Project) goes where the trigger goes, titled with it ("New Session", "Pick
Tracker Issue…"); the other ways to start keep their keys, all but the one ↩ already is: ⌘↩
(`open_prompt_in_new_worker`), ⌥↩ (`open_prompt_in_source`), ⌃↩ (`pick_tracker_issue`), ⌥⌘↩
(`open_prompt_in_existing_worker`), and ⌘K lists them all. The flow's steps are a stack whose root is the step it opened on: Esc goes back one
step the user took, and on the root closes the flow, so a flow that skipped ahead never shows the projects on Esc
(cancelling the trust question there closes it too). Change Project (⌘O in the `picker` context, `picker.change_project`,
also in a step's ⇧⌘K menu) shows the projects over the current step; Choose Project goes on with that step (its tracker issues, its workers), and Esc
returns to the step below. The tracker step has two tabs next to its field, Priority and Recent (with incoming
pull requests), both fetched at once. While the field is empty, ⇥ or → (`tracker_picker.select_next_tab`) and ⇧⇥ or ←
(`tracker_picker.select_previous_tab`) cycle them. Its menu (⇧⌘K) offers an
empty prompt for the project in a new worker (`tracker_picker.open_prompt_in_new_worker`), and an item's ⌘K its links: open or copy its page, and its board pane when it's on the
GitHub Project board. Typing hides the tabs and filters both lists' items at once, each once;
after a pause the
host's search (`tracker.search`) adds what they don't have, under them (the last results stay while the next search
runs). An item's ↩ (Start) creates its session at once from the item's `prompt`, in the default checkout, as a submit would
(a failure leaves the text in the box with the error); ⌘↩ (Edit Prompt) opens the prompt to edit first. `#12`,
`ENG-12`, or a pasted link finds its item even when a worker is for it: such a row is a started item, whose ↩
(`tracker_picker.switch_to_item_session`) switches to the worker's latest session and ⌘↩ (`tracker_picker.open_prompt_in_item_worker`) opens a new
session in that worker; with no session there yet, ↩ does nothing and a click opens the new session. It lists items only: an empty
prompt is its menu's, or New Session's. A line under the picker's field sweeps while it waits on the
host (a list loading, a search, a project opening). The existing workers are a step too; Esc goes back one. Then the session view itself is the prompt: no conversation yet, the prompt box at
the bottom with where it runs and sandbox or host under it, prefilled from an item's `prompt`. Its text is a draft
once there's any; submitting creates the session from it.

Every session screen ends in the same prompt box (`PromptBox`): one surface drawing its images, the text, and every
control, the text above a buttons row. The text is at least the theme's `prompt.lines.min` tall (two
lines: the empty second one keeps it apart from the controls) and grows with its lines up to `prompt.lines.max`, then
scrolls. The draft's images show as thumbnails above the text, each with a remove button (`AttachmentsRow`); they're
added with + (on the Mac the system file picker, several at once; on iOS a menu first: Photo Library, the system's
photo picker, which needs no access to the library, or Files), by pasting, or by dropping image files on the box. Paste
(⌘V; on iOS also the edit menu's and the keyboard's paste suggestion) attaches the pasteboard's images only when it
holds no text: one with text pastes the text, plain. On the Mac copied image files attach whatever else
the pasteboard holds. An image's bytes decide its type (`AttachableImage.convert`): PNG, JPEG, GIF, and WebP go as they are, another format
(HEIC, TIFF) converts first, an opaque one to JPEG and one with transparency to PNG. An image over the host's 20 MB
limit (a large camera photo once converted) is scaled down until it fits; one within it goes at full size,
and pi resizes it as its settings say. Send takes images without text. A click on an attached image opens the box's
images in the same viewer as the conversation's (below), at that image; ← and → step through them there.
By keyboard, Select Images (⇧⌘I) selects the first image (an accent outline): ← and → move, ⇧← and ⇧→ extend the
selection, ⌘A selects all, d, ⌫, or ⌦ remove what's selected, and Space opens the cursor's image in the viewer
(`ImageSelection.press`). The viewer fetches a draft's images as it does a session's (`ImageLibrary`, by
`ImageSource`). While there's a selection
its keys come first: on the Mac the window's key handling gives them to the box (`PromptBoxLink.pressImages`) before the keymap
and the text, which keeps its focus. It's one key monitor for both: AppKit promises no order between two. Esc, any other key, removing the last image, a click in the box, a menu or modal opening, or the box losing
focus ends the selection, and the keys are the text's (or whatever has them) again. The
keys are logged (`prompt` category) when app logging is on.

**Commands** (`Session/PromptSuggestions`, `PitonSuggestions`): a `/` typed at the start of a message lists what pi takes there:
extension commands, prompt templates, and skills, each with its description and kind, filtered by name as the user types
(`CommandQuery`, over the text before the caret, so a `/` typed in front of a written message works too). The list is above the box and as wide
as it, on every device, never past its screen's top (`promptArea`), and over the conversation: it moves nothing. In the expanded box,
which has nothing above it, it's right under the line that's typed on, or right over it when it doesn't fit under and there's more room above. The caret stays in
the text. ↑ and ↓ move the selection, ↩ and ⇥ choose, Esc or ⌘W closes the list until another `/`; a click or a tap chooses, with the
on-screen keyboard left up. Choosing puts `/name ` in place of what's typed, as one step to undo. ↩ chooses
with the whole name typed too, and the next ↩ sends. Pressed while the list loads, ↩ or ⇥ waits and chooses the best match once it's there;
typing on, Esc, or a failed load drops that, and ↩ never sends meanwhile. While it shows its keys come before the keymap's (`ActionHandler.promptSuggestions`, one of the `OverlayKeys`).

- **What it lists** is `commands.list` (`pi/commands.rs`), asked at each `/`, and for a new session as its box opens. The last list of the same
  place shows meanwhile, whichever box asked for it, while the app runs (`CommandLists`); when nothing in it matches, the box waits for the fresh one. A live
  session's is its pi's `get_commands`. Before one runs, `pi/commands.mjs` asks pi's SDK in the launch a session there would have, the
  pi package included, with no session and no MCP connection: loading everything takes seconds, so the answer is kept until a
  file or folder it came from changes. pi's own terminal commands (`/model`) aren't in either: over RPC, pi passes them on as text.
- **Names:** a skill is `/task`, which the `skill-commands` extension turns into a request for it. A command or template of that name
  wins, and the skill is then `/skill:<name>`. Commands the pi package registers for the daemon (`piton-…`) are left out.
- **In the conversation** a sent skill reads as it was typed, `/task Fix login`: the daemon reads it back from the message the agent
  got ("Fix login", then "Use the task skill."), in the view, the search index, and what agents read of a conversation
  (`session/skill_request.rs`; `pi/tests/fixtures/skill-requests.json` has the cases it and the extension share).

**Long pastes:** a text over 10 lines or 1,000 characters, as in pi's own editor, pasted or dropped into the box, is a chip that says how long it
is (`Paste`, "Pasted 42 lines"). A click, a tap, or Open Paste (⇧⌘E: the paste closest to the caret) shows the text in the window's dialog, where
↩ or Edit as Text puts it in the box in the chip's place, one step to undo.

- **In the conversation** a paste is a block between the texts around it (`MarkdownCode`): code as any code block, and other text in the
  same panel, headed "text", with its long lines wrapped. Both fold over 24 lines. Find and the searches match its text; a title made from the
  message has the chip's text. Until the daemon has a message, its pastes show as text.

**Files and sessions in the prompt:** an `@` that starts a word lists the checkout's files and the project's other agents the same way, wherever it is in the message (`ReferenceQuery`):
at its start, or after a space, a line break, or an opening bracket or quote, so an address doesn't. They're found by name and path as in the explorer
(`FileSearch`), and agents by name, tracker item, and worker, all ranked together, best match first and an agent before a file that matches as
well. With only `@` typed: the agents that run, the files, then the stopped agents. Ranking is off the main thread: ↩ or ⇥ pressed before the lists are loaded or what's typed is ranked chooses from the result, never from the rows still shown. Choosing
puts a chip in place of what's typed.

- **What it lists** is `files.list` (`project/files.rs`, `daemon/files.rs`), asked at each `@`. A session in a new worker gets its base branch's files as the
  project last fetched them, since the worker starts from that branch and not from what's in the project's folder. Without that branch there, the remote's
  default branch's, else the folder's own.
- **The agents** are `agents.list` (`Daemon::prompt_agents`), those `list_agents` gives the box's own agent: chats, threads, and sessions, running or stopped, never
  the box's own. The Assistant's box, of no project, has none.
- **A chip** (`Reference`) shows a file's folder and name, `session/queue.rs`, or an agent's name, cut at 32 characters so it fits a phone's box; its tooltip has
  the whole path or name. A click or a tap opens the file in the Inspector while the session is live. By keyboard, Files opens any file by its name.
  An agent's opens its session or chat where the user is, in the floating panel while it's open, else in the window, closing the search view, an expanded prompt, and,
  in the window, the Inspector over it. One the session list doesn't have is asked for (`agent.find`): a deleted worker's session opens as a conversation to read, and a deleted session says it's gone.
- **In the conversation** the same chip is text (`ReferenceText`), so it wraps, and is selected, copied, and found with the words around it. A
  copy has what the agent got. `MarkdownDocument` puts it in: the text is parsed with one character in place of each reference, so nothing in
  a path reads as Markdown, and in code it stays as written. A message still on its way is drawn from its parts, and a copy of it has the path or the name.

The text is a native view of Piton's own (`Session/PromptText/`: an `NSTextView` in a scroll view on the Mac, a `UITextView`
on iOS, both TextKit 2). It keeps its caret, selection, and scroll position while the focus is elsewhere, and SwiftUI's focus
follows it. After any change the caret is in view, also once the box has grown for the new text, until the user scrolls. A
text from outside (another device's, a queued message opened, the box emptied as it's sent) replaces everything, with the caret
at its end and a new undo history. Its text is a `MessageText`, and a reference in it is a chip: one character that shows a symbol and
a label. Other apps' pastes get what it points at, a file's path, an agent's name, or a paste's text; a copy pasted into a prompt box is a chip again.
On iOS it edits attributed text, since the keyboard's paste suggestion offers an image only to a view that does, with the
formatting commands off; everything typed, pasted, or dropped is kept plain.

**Expanded,** for a long draft, the box is drawn over the whole window (`ExpandedPrompt`): the button at the top right of its text
and Expand or Shrink Prompt (⇧⌘↩) open it and put it back, as Esc and ⌘W do. It's the same box: its images, text, and controls in a
column as wide as the conversation's, the text with all the room left (on touch, above the on-screen keyboard; the iPhone's
floating panel goes to its full height for it). `PromptBox` keeps one text view (`PromptEditor`), which goes to where the box is drawn
(`PromptTextHost`) with its caret, selection, undo history, and chips; what the user had scrolled to stays at the top. The box in the
screen hands what it's given to the one over the window, and closes it as it goes. Sending puts it back. It's a layer of the window as
the Inspector is, not a modal: Esc and ⌘W are its before the find bar's, a queued message's edit's, or the floating panel's, and
after an open menu's, the `/` list's, or an image selection's. An action of the window's (Switch Session, Files) puts it back and runs; the prompt's
own and the command palette leave it (`ActionHandler.perform`). A question asked meanwhile shows its card once it's back.

The box floats over the conversation's bottom with nothing behind it but the screen's canvas, so
the conversation shows through around it. A band behind it, tinted or frosted, never matched the canvas and its grid
lines. A new or failed session's box sits on its screen's canvas. The conversation's visible part ends at the box's top:
as the box grows or shrinks, it shrinks or grows. The conversation's cards and the box share one inset (`space.l`) and one
conversation column (`inConversationColumn`, below), so their edges line up. Every
surface's outline is drawn inside its edge (`pitonShape` uses `strokeBorder`): centered on the edge, the outer half of
a translucent outline sat outside the fill, and a card's outline showed through it under the box.
The conversation history is an AppKit list on the Mac (an `NSTableView` in `ConversationTable`) and a UIKit list on
iOS (a `UICollectionView` in `ConversationCollection`, its layout `RowStackLayout`), both under one controller
(`ConversationListController`) and hosted by `ConversationList`. Their rows are AppKit or UIKit views too, over TextKit 2
text, drawn from the same theme tokens as the SwiftUI components (`Session/ConversationList/`). The rest of the screen
(the box, the heading, the panels) stays SwiftUI. It replaced a SwiftUI `ScrollView` and `LazyVStack`, whose end was an
estimate for the rows it hadn't drawn: a return with new content could settle at that estimate with nothing laid out
there, a blank conversation no scroll command recovered (#791). The list owns its rows' heights instead:

- **Heights without views:** each row is a tree of parts (text, lines of labels, cards, boxes, scroll boxes, images,
  rules, buttons; `RowNode`), built from its entry (`RowBuilder`) and placed at the column's width (`RowPlacer`):
  text measured with TextKit 2 as its view lays it out, a line of labels as tall as a label draws. The row view only
  draws the placed parts, so a row is as tall as it draws (`RowLayoutTests`). A streaming message measures only its
  changed pieces. Both platforms place the same parts; only the views that draw them differ.
- **Kept per session:** each shown session's heights by width and its rows' state (open folds, a diagram showing its
  source, a fetched full output, a diff) are kept per window while the store keeps its model (`ConversationRowCache`,
  pruned with `Store.shown`). The app keeps the history (and images) of the last 5 sessions it stopped watching, and
  catches a kept session up in one update when it's shown again ("Resume" under "Session view"). A new view of a
  session (another run) starts anew. A theme or font change remeasures in the new style, the place kept.
- **Opening and returning:** the list measures from its last row up until two screens are real, then shows at its
  end in the same pass: no hidden wait. Until the snapshot comes, the spinner shows in the column. A return shows the
  kept heights at once, at its reading spot or its end. The window rebuilds the conversation's view on a return (on
  the iPhone, the compact split view pushes it), so the list holds where it's going until its first real frame, then
  measures around it and goes there. A catch-up that lands after measures what changed and
  keeps the end or the place.
- **Position:** `ConversationPosition` (PitonKit) decides who moves it, over real heights: `following` its end,
  `scrolling` while the user's scroll moves it (only the user's: a wheel, a trackpad, the scroll bar, a drag, momentum),
  `gliding` while a keyboard step moves it (below),
  `reading` at a place, an entry and the visible top's offset into it (`ReadingSpot`), and `opening` while earlier
  pages load toward a saved spot whose item isn't loaded (shown at the end meanwhile, up to 10 pages). A user's scroll
  or a move coming to rest at the end follows; elsewhere it reads. Only the user's scroll, the keyboard's moves, the ↓
  button, and a send change the mode; the list's own measuring never does. The keyboard's moves, the ↓ button, and a
  send stop the user's scroll in progress (a drag, a flick's or a trackpad's momentum), so it doesn't carry the list on
  and its late end changes nothing; the list's own corrections keep it going. The list acts on a command (↓, a send,
  a keyboard move) and shows its session inside SwiftUI's update of its host, where a change to `SessionView`'s state
  is dropped, so what it reports there (its mode, its offset) reaches `SessionView` after the update; what it reports
  from the user's scroll goes at once.
- **Where the user was reading:** a session left reading returns to the same line, on every device, for as long as the
  app runs (`Store.readingSpots`, dropped when the session ends). The spot is kept with the view its item is of
  (`SavedSpot`): ids mean something only in one view. It's found by the entry that holds its item now
  (`SessionModel.locate`: a run's id can change when its items are grouped anew). It's saved as the list's mode changes,
  never as the view goes away, which the iPhone's split view reports while the detail still shows. A spot of another
  view, not found, or past the bound opens at the end.
- **The place holds:** rows above the place that change height (measured as they come into view, older history
  landing, a fold opening) move the offset by as much in the same pass, so what shows doesn't move; a width change
  (a resize, a rotation) remeasures around the place first; the box growing keeps the content at its bottom edge.
- **The ↓ button** sits above the box, as far above it as the send button is inside it (`prompt.padding`): in a
  regular-width window (the Mac, an iPad) its trailing edge in line with the send button's, in a compact one (the
  iPhone, a narrow iPad window) centered. It's on the box's own surface and outline (`PitonButton`'s
  prompt shape `floatingIcon`), and goes back to the end and follows again, as do scrolling back to the end and sending a message.
- **Older history** is asked for once the visible top is within a screen of the content's top, by the user's scroll or
  a keyboard move, and once as a conversation shorter than its frame shows. A spinner shows over the top while it
  loads; a failed load waits for the user's next scroll.
- **Expanded tool blocks** take at most part of the visible height above the box (`RowContext.visibleRoom`); the rows
  it sizes are measured again when that height changes.
- **Long messages** of the user's (sent, pending, queued) fold: over 40 lines of text tall they show 32 and a control,
  and code of more than 24 lines shows 16 and a footer (`MessageFold`, `CodeFold`). The text view holds the whole text, cut
  by its frame, so copies, selections, and a search's match numbers are the whole message's. A message is measured with
  its code folded, so opening a block never folds what's around it. What's open is kept with the session's rows by the
  message's text, so a message stays open as it goes from pending to queued to sent. Opening keeps what's above in its
  place, and stops following the end; folding keeps the control where it is (`FoldAnchor`). ⇧⌘D opens the lowest one on
  screen with its code, or folds it all. Going to a match opens what hides it.
- **Keyboard:** by a line (a body line and the theme's line spacing) or 15, to the first or last response of the latest
  turn, or to the bottom. A move that ends at the end follows; any other reads. The steps glide (`ScrollGlider`, which
  the sidebar's scroll keys use too): a critically damped spring moves the list a frame at a time, and a press during a
  glide adds to the distance left and keeps the speed, so a held key moves evenly. The glide holds a distance, not a
  target offset, so rows measured or landing above change nothing; one that reaches the end goes to the end as it
  grows. Anything that takes the position out of `gliding` ends it. The jumps to a response or the bottom are instant,
  as every step is with Reduce Motion on.
- **Touch:** copy buttons always show (there's no hover); a pending or queued card's menu is its menu button's (there's
  no right-click); a tooltip shows on a tap and hides after a few seconds, as `pitonTooltip` does on touch.
- **Selected text (touch):** a message's text has the focus while some of it is selected, and its selection goes when
  the focus does, as on the Mac (UIKit only hides it, and showed it again later). A tap elsewhere on the history ends
  it, with a hardware keyboard too; a tap in that text is the text view's own, and a drag leaves it, since it may be the
  selection's handle (`FocusRelease`). It stays as its message grows and as rows arrive or go: iOS's list inserts and
  deletes those rows (`RowChanges`), so the others keep their cells, where reloading them all took the focus away.

On touch with
no hardware keyboard, a menu without search (+, a short plain select) doesn't take focus, so the keyboard stays as
it was while it's open. A searchable menu focuses its field. With a hardware keyboard (an iPad's), menus take
the arrows and ↩ as on the Mac. Without a hardware keyboard, while a field has the focus, a tap anywhere on the history hides the on-screen
keyboard at once (a control tapped still does its own thing), and so does a drag that starts in the history once the
finger reaches the box or anything below it, the keyboard included (`FocusRelease`: UIKit recognizers alongside
the history's own gestures; SwiftUI's tap waited out a possible double tap over selectable text, and the system's
interactive dismissal started only where the finger met the keyboard). Only focus goes; the box keeps its text. With a
hardware keyboard connected (`HardwareKeyboard`), neither takes focus from the box.
A box's settings are one description (`PromptSettings`: the model, where a new session runs, and the gates it has), drawn as its
controls' layout says (`PromptControlsLayout`). With every setting on the row (the Mac, the iPad), the row's left has +, then one model control (`ModelControls`), labeled with Main's model and level (`Opus /
High`). It names the model before its list loads with the name an earlier list gave it, kept while the app runs
(`ModelNames`), so a new session's model keeps its name from the new prompt through creation; with none yet, and for
a live session until its state arrives, it shows a muted spinner (dim, without glow). It opens the model dialog
(`ModelDialog`, its state and keys; `ModelMenu`, what it shows), drawn as the window's menu. Its overview has two titled
sections, Agents and Profiles. Agents has a row per agent (Main and Reviewer, plus Titles when title generation failed) with a cell per setting, the model and then the
thinking level (Titles has no level: the title run uses its model's default), each showing its value (inherited ones,
Follows Main, As Main, Pi Default, in italics) and opening that setting's list; adding an agent adds a row. For a chat, Profiles starts with Default
(`ModelMenu.followedDefault`): what the configured default is now, checked while the chat follows it (no profile is
then), saying when the chat takes it while its conversation is on another model. An edit in a chat's running session starts from its whole choice with the model and level pi runs with
(`ChatModelsView.choice(running:thinking:)`), so the other parts stay as shown. The overview scrolls past
`menu.rows.max` rows of profiles, the titles and agents' rows on top of that, where the window has the room. After Default, Profiles lists
the project's profiles (for any prompt), one line each with Main's model and level, and the highlighted
one's breakdown under the list (Titles only before a session runs). A profile applies its whole selection; in a live
session it's checked when the session has its model, level, and reviewer, keeps what it leaves unset, and can't be
chosen when it names a model the session's pi doesn't list (the row says which), so it never applies in part. A
setting's list has a back chevron and the agent and setting as its title; a model list searches (each model with
`provider/id` under its name), a level list offers the levels the agent's model supports (Reviewer's As Main or Pi
Default first). Keys (`ModelDialog`, handed to the menu as its `OverlayKeys`): on the overview ↑↓ move between rows, ←→
between an agent's cells, ↩ opens a cell's list or applies a profile and closes; in a list ↑↓ move, typing searches, ↩
picks and returns to the overview where it left, ⌘↩ picks and closes, ← with nothing typed and Esc go back. Esc on the
overview, ⌘W, and a click outside close. The pointer and touch act the same: a cell opens its list, an option picks
it, a profile applies. `prompt.open_models` (⇧⌘M) opens the overview; `prompt.change_model` and
`prompt.change_thinking` (no default key) open straight into Main's model or level list.
New prompts also offer checkout and runtime, both `PitonSelect`s; every control's symbol is muted like its chevron so
the label reads first. Menus draw their entries at `menu.row.text.size` (and their second lines in proportion), not
the body size. On the right is one button (`PromptSendButton`): Send, or while the agent works Stop with nothing to send and
Steer with something (text, a chip, an image, or a queued message open in the box, whose empty save removes it). Steer is
one solid button with two sides, the symbol steering now and a caret opening its menu (Steer now, Follow up after, and,
apart from them, Stop), a rule between them. Stopping leaves the box's draft as it is. Stop takes Steer's place under the
finger that just sent, and Send's once the agent starts, so a press within half a second of its coming (or the
Mac's double-click time, when that's longer) does nothing: a double press never stops the agent. The key for it is Stop Agent (`conversation.stop_agent`).

An iPhone's box, and an iPad's as narrow as one (beside other apps or the Review Panel), has the settings behind one button
(`PromptSettingsButton`) beside +, named by the model's short name and level (`Opus · High`; `ModelNames.short` drops whose
model it is, never its version). On touch a tap on the box beside its controls (its padding, the gaps in the row) focuses its text. It opens a sheet (`PromptSettingsSheet`): Model, Thinking, Reviewer (and
Titles when title generation failed), and Profile; a new session's Checkout and Runtime; and a switch per gate. A row shows its
value and pushes a page of options, the chosen one checked, and choosing one goes back, as in the system's own settings; the
model lists have a search. Every page has the system's bar, and the sheet keeps
its height from page to page (about its content's, by the sections it has; dragged, all of the screen), since a bar or a height that changes
with a push jumps as the pages slide; the model list is read before the sheet opens for the same reason. The model dialog stays the row's
and the keyboard's. What a box doesn't have isn't
there. A new session on the host shows on the button: Host first, its symbol, and the warning color. Every button there is
at least 44 by 44 points, with a gap between neighbors, Steer and its caret included, and the settings button's label has about
the room at its sides that a symbol has in its square. While the sheet is open, the window's
menus, tooltips, and dialogs are drawn in it (`windowMenus`); an expanded prompt it's opened from stays under it. A hardware
keyboard's shortcuts for the settings open their menus at the button, without the sheet.

Every control in the row is a `PitonButton` in a prompt shape: one height (`prompt.control.height`), one padding and corner, neutral and muted
(`prompt.control.background`, `.text`); only Send and Steer are filled with the accent, Stop is in the danger color,
and Host in the warning color. A disabled control is neutral and muted whatever it is, its symbol in the tertiary text
color, so it reads (a faded accent didn't). The box's outline (`prompt.border.color`) is a hairline, as the flag's over it, focused or not; its
spacing is the theme's (`prompt.padding` inside, `prompt.gap` between images, text, and controls, thumbnails
`prompt.image.size`), and a conversation's box lines up with its cards in the conversation column. A
select opens the same `PitonMenuList` the picker's ⌘K opens, drawn over the whole window above the control
(`WindowMenu`), on its current value with a check at the row's end. A shortcut opens it at the same control as a
click or tap. The menu follows the control when it moves, without resetting the selected tab or search. When focus
comes back to the box (a menu closed), its caret is where it was, not all the text selected. Return (`prompt.send_or_steer`) sends, steering while the agent works; Option+Return (`prompt.send_or_follow_up`) sends, as a follow-up while it works; Shift+Return (`prompt.insert_newline`) breaks the line. A queued message open in the box ("The queue") shows an "Editing a queued steer" or "follow-up" bar with Cancel above its text. A box is `enabled` or `disabled`: a disabled box keeps
its text, dimmed, and takes no input. On the Mac an enabled box holds keyboard focus whenever no modal is open: it
takes it as its screen appears (switching to a session, a new session with or without a prefilled prompt) and back
when the last modal (the palette, a picker, a sheet, a dialog) closes, when a click on the session list's empty
area moves focus to the list, and when its window becomes key again (back from another app or window), unless a menu
is open or another field (a question's pattern) is being edited; on iOS the keyboard comes up on a tap. A prompt
longer than the box's line limit scrolls with the trackpad and the mouse wheel while the pointer is over it, and a
scroll over a prompt that fits goes on to the conversation.

**Typing elsewhere goes to the box** (`PromptBoxLink`, on the Mac). Text selected in the conversation takes the focus, so ⌘C copies it;
what's typed or pasted next goes to the prompt box in front, the caret with it, where the caret was. Where the focus is
decides (`KeymapContext.typing`): a context's typing is its own (`here`: a picker's search, a question's reason), the
box's (`prompt`), or no one's (`nowhere`: a question's rows, the Inspector). A new area that's typed in (a terminal, a browser) says `here`.
The keymap comes first, and ↩, ⇥, ⌫, Esc, the arrows, and shortcuts other than ⌘V stay where they were pressed. The box takes
the focus before the key goes on, so an input method, a dead key, and pasted images work as if they were pressed in the box.

**Quoting a conversation** (`conversation.quote_selection`, ⌘.; Quote in the selection's menu on touch and in the Mac's
right-click menu). The selected text goes to a prompt box as a Markdown quote (`Quote`): each line after `>`, inline code in
its backticks, and a code block, or lines of one or of a tool's output, in a fence. The text marks its code (`pitonCode`,
`QuotedText`). What's drawn and not text (list markers, table lines) isn't in it, as in a copy. The quote starts a line of
its own after the caret, with an empty line before it, unless it's the first, and after it, where the caret goes; what's selected in the box stays.
`ActionHandler.quoteBox` picks the box: the conversation's own, so the floating panel's in the panel, which stays open. A
conversation that's only read (in Search Sessions, or a stopped one) has none: the quote goes to the nearest box under it, and
what's over that box closes. The Inspector and the Review Panel over the window stay, so there's no box under them. Without a
box it isn't offered. The command palette leaves it out: its field takes the focus, which ends the selection.

**The question over the box** (`QuestionCard`, #321). What a session asks ("A question on the wire") shows as one card between
the conversation and the prompt box, the same for every kind:

- **Names are code:** what a title or a label has in backticks (a tool, a file, a host) shows as inline code
  (`PitonInlineText`); a notification drops the marks.
- **What it shows:** how many wait and the time left; the question; the agent's words ("From agent"), a block set apart and never folded; the subject; notes (before
  a diff, which can be long) and lists, folded unless a yes approves them; then the answers. The title and the answers stay
  in place and the rest scrolls. The card is never taller than the room above the box; when the title and the answers
  alone don't fit there, all of it scrolls. Red is only for losing work.
- **Two arrangements** (`OpenQuestion` in PitonKit, over `QuestionForm`). A **form** (text, boxes, settings) is fields over buttons, placed
  as a dialog's (at the trailing edge, the one that says no first, the form's own last): the keys move over the fields only, and ↩ sends from any of them, as ⌘↩ does; with something missing it goes there instead, and opens
  its options when it's already there. When a field opens a step (settings, or a choice that isn't a switch as the question arrives), ↩
  chooses the field instead (into its step, or ticked, or from a text on to the next), and only ⌘↩ sends: ↩ on a row with a chevron must
  never send the rest. That comes from the fields asked, not the rows shown, so it doesn't change as the form is filled in (`OpenQuestion.ReturnKey`). A **list** (an approval, a question that's one choice, a choice's options) is rows to choose
  from, its answers numbered: ↩, a click, or the number chooses one. The first field or answer is selected as it opens, or
  the chosen or recommended option. So ↩ alone gives an approval's first answer, also one that loses work, which is red.
- **Fields:** a choice of two or three short options is a switch; any other is a row with its value, whose options open in a step
  inside the card, the chosen one with a checkmark at its trailing edge, as in a menu. Always allow opens a step with what it saves; a denial that takes a reason is two
  answers, each saying what it does: Deny, which stops the run, and Deny with a reason, whose step's text the agent goes on with.
  A page to open (a sign-in) is the first row: ↩ or Space opens it, every time, and goes on to the next field; ⌘C copies its address. With no fields the page and the answers are a list.
- **Keys** (the Mac, an iPad with a keyboard): Space ticks a box, flips a switch, or opens a row's list, and never answers; →
  goes into a list and ← back out; R flips the one switch from any row; ⌃C gives the answer that says no, from a step or a text too; Esc goes back a step.
  In a text, what sends and what breaks the line are the prompt box's own bindings (`ActionHandler.textKey`), so
  rebinding them changes both; ⌘↩ (`question.send`) wins over them. The buttons and a line under the answers show the keys that work now. By touch the first
  answer and the refusal are large buttons, and while the on-screen keyboard is up the rest fold into More Answers.
- **It takes the keys as it appears, unless the box holds text or images,** so it never interrupts writing; then ⇥ or a click
  moves them there. The box gives up its focus, as under the Inspector, and gets it back with a click or the last answer
  (`ActionHandler.answering`). On the Mac only a press in the box counts as that click (`PressMonitor`), never a focus the
  box gets otherwise: the window gives its field one as it becomes key again, and the question lost its keys to it. No key goes back to it: while a question waits there's nothing to send that answering it
  doesn't come before. For its first 0.4 s a question takes no answer, by key or touch, and a held ↩ never gives one: what's
  pressed as it appears was meant for what came before.
- **A question that an approval pushed aside** comes back as the user left it: the store keeps each open one by its session and
  id (`Store.openQuestion`), and starts over when what it asks changed.

Window layout (`SessionLayout`): the session list is the split view's sidebar at the window's left edge. Beside it,
the conversation and the prompt box keep to one conversation column, at most `[workspace.conversation] max_width` wide (the host's
`config.client.toml`, per device; unset 860 pt; Settings > Workspace > Conversation), so a wide window leaves room around
it instead of stretching lines. The column is centered on the window, not on the area beside the sidebar, so the
sidebar never pushes it off center (`ConversationLayout` in PitonKit places it from the window's width and the
detail's, never the detail's position: a navigation transition slides the detail, and a column read from its moving
position re-wrapped its text on every point of a slow back swipe, so the conversation jumped under the finger): when the
area can't hold it centered, it moves only as far as it must, and only then narrows. The conversation's scroll
view still spans the whole area, so it scrolls with the pointer anywhere; only its content keeps to the column. It
shows no scroll bar (`.never`): with a mouse connected, the Mac's scroll bars are always shown and take room, a bar
down the middle of the window beside a centered column; the ↓ button above the box goes back to the end. A new
session's screen and a session that isn't live keep to the same column. The selected session's widgets (below,
"Session widgets") go with it in a side panel, its content starting at the very top of its column, where the
conversation's area starts under the toolbar:

- **Mac:** docked to the column's right edge, `layout.panel.width` wide; the column stays centered on the window and
  the panel hangs off its right. When the window can't hold both, the column moves left as far as it must, then
  narrows; when it would get narrower than `layout.column.min.width`, the panel isn't shown. It's shown only beside a
  conversation: a live session. A stopped one, a centered screen (a new session, a session being created or failed), or no
  selection has none, on touch too.
- **Touch (iPhone, iPad):** the column is centered alone, and the panel slides in over it from the right edge, at
  most 85% of the width, over the scrim: a leftward swipe starting anywhere over the conversation pulls it in
  following the finger (past half or flicked, it opens), as a rightward one anywhere goes back to the list; a
  rightward swipe anywhere or a tap on the scrim puts it away. The swipe begins only once the finger moves mostly
  sideways that way, so the conversation's vertical scroll and the back swipe keep theirs (`PanelSwipe`, a UIKit pan); it
  never begins over something that scrolls sideways (tool output, an image strip), and while the panel is open its
  push comes before the back swipe, so closing it never also goes back to the list. The session's "…" menu has Context to open it (not the list rows' menu, which acts on
  sessions that may not be shown). Changing the selection puts it away. Esc and ⌘W close it as a modal.

#### Session widgets

What's around a live session, in widgets (`SessionWidgetsView`, `Widgets.swift`; `PitonWidget` tiles in the session
cards' style): the ones `[workspace.widgets] shown` lists for the device, in that order (unset: all six), each Default or
Extended as its entry says (`{ name = "diff", extended = true }`; a name alone: Default). The list is one setting per
device section (`SessionWidgetList` in PitonKit); Settings > Workspace > Widgets lists the shown ones in
order and shows, hides, moves, and extends widgets by writing the whole list of the section in effect, a widget with no option set by its
name, so switching one back leaves the file as it was. A widget's header button switches its mode in that session
alone, kept in the app's memory until it quits (`SessionWidgetModes`); the setting is never written from there. A
widget with nothing to show is left out.

- **Work:** what the session works on.
  - **Current item:** the latest item the session took up (`session_tracker_items`: the one it was created for, then each
    Task its workflow tools start or resume), until it takes up another; a shipped item stays current, with its
    PR merged. Its reference and title (a click opens its page), the word its session's card shows, from the session list, and a
    single ordinary PR with its state (`pull_request`). The tracker's Status isn't shown: it follows from the stage and the PR. Extended adds the published plan and checks. Part PRs and groups of PRs go only in History.
  - **Blocked by and Blocks:** the open work it waits for, and the open work that waits for it ("Blockers"), each while there is
    any. What it blocks is the work started here that waits for it, by its own record, then the open items the tracker says it
    blocks that haven't started (`tracker/blocking.rs`), which the live read asks for with the item; a failed read keeps the last
    answer, in memory.
  - **Linked work** (`LinkedWork`, `LinkedWorkRow`): what each of those rows, a child, and a History item is. The daemon sends the
    newest session on it that can be opened (`daemon/linked_work.rs`: a chat's current one, never this session, an archived one, or
    one whose worker is being deleted) and where the work stands with no agent running: its stage once it started here, else Shipped
    or Canceled when the tracker has it finished. The app shows that session's word, but the stage for a stopped one, and a click
    opens it, with the tracker behind a ↗ button. A session its list doesn't have is none, so one deleted meanwhile is no dead link:
    the row says the stage, and a click on it, marked ↗, opens the tracker.
  - **Branch row:** the checked-out branch flowing into its base (two badges, names as written), or `Base main` on the
    base itself (a worker back on `main` after shipping) or a detached HEAD; `Base` stays whole and a long base name
    (an Epic's umbrella branch) is cut with …. With no item, Work shows only the base;
    with no item and no base, there's no Work widget.
  - **Tasks:** after the branch, an Epic or parent Task shows one row with its children's progress (`3/5 done`,
    canceled ones left out of both counts). Extended keeps that row and lists every child in plan order, planned
    and started, each with where it stands and its latest PR's number and state. A grandchild shows under its own
    parent Task, not the Epic.
  - **History** (`WorkHistory`), always last, when the session took up multiple items or one item has multiple PRs
    or even one part PR. Extended lists the items in the order the session took them up, the first its main item,
    the last its current one (`Now` while it's open), each with its pull requests underneath, their state and any
    checks. Each says where it stands and opens as linked work does; a finished one, the current one
    included, also says when it finished, from the change log (its latest PR's state change, else its Status's). A click on a pull
    request opens it. The default shows one row, `History  3 tasks / 4 PRs` (each item and pull request counted once; the core
    counts them). History shows kept values; listing earlier items doesn't extend the live read.
- **Apps** (`ProjectAppsWidget`): the session's project apps, each with its state, a shield when it's on the host, its address,
  what last became of changed code when Piton reloads it (hot reloaded, opened again and why, or not built, with the
  errors), and what can be done to it now (Open only in an app on the daemon's own Mac). A failed one says at which step, why, and
  the last lines it printed. One form only.
- **Diff:** the total diff of what would ship: against the merge base of `HEAD` and `origin/<base>` (a worker's
  recorded base, else the source's default branch), with uncommitted and untracked (not ignored) files counted in;
  `+added −removed` and the file count. While a merge isn't committed yet, the commit being merged in counts as part of
  the branch, so merging the base in doesn't show the base's changes as the branch's. Extended adds the biggest files, how many are uncommitted, and the branch's
  commits ahead and behind. With nothing to ship (no changed file, committed or not) the daemon sends no diff, so the
  widget is left out.
- **Context:** the context window's use (pi's `get_session_stats`). Extended adds the session's tokens, cost, and tool
  calls.
- **Limits:** the account's 5-hour and weekly use (below), with when the report came.
- **Zones:** a meter's bar is neutral (`meter.normal.color`) in its normal zone, yellow in warning, red in danger. The
  daemon decides each bar's zone from the host's the widgets' `zones` (in percent, `warning` below `danger`) and sends it with
  the value; the apps only color it. The window defaults to 80 and 90, tuned for 1M-token windows where pi compacts
  at about 98% (16k reserve): yellow at 800k, red with about 84k left. The limits default to 70 and 90. A changed
  the widgets' `zones` applies at once: live sessions re-zone their window, watched ones get their limits again. Zones by model
  or by tokens are for later.
- **Environment:** a tag each, in this order but with the MCP servers second, for Sandbox (profile and presets on hover) or Host, the clients (each by the name its app
  sends, and attached RPC clients), fnox (the secrets this session's proxy uses), and the MCP servers (how many, their
  names by state on hover; none before pi's first report), each as wide as its content. Extended shows a named row per fact
  (the sandbox and its profile, the clients and their count, the proxy), each fact's items under it as a wrapping cloud
  of badges (`PitonFlow`): the presets, each client by name with its kind's symbol (the kind in its tooltip), each
  secret the proxy injects.
- **MCP servers** (`McpServers.swift` in both packages; states from "MCP servers that don't work" below): a server that
  is off isn't counted, and one that dropped is, as connected. While one can't connect or needs a sign-in, the header has
  the warning mark, the tag reads `2/3` in the warning color, and the default form gets a row for each, with
  Reconnect or Sign In; more than three are two rows and `+ N more`, which never stands for one. Extended lists every server as a chip, by name so the order never changes:
  a warning symbol in a broken one's, a dashed outline for one that's off. Under them, a box for each broken server says
  why in plain words (the daemon's; pi's own text is the tooltip) and has Reconnect or Sign In beside Turn Off. A click
  on a chip opens its menu: the same actions, Turn On, and its file, which is on the daemon's Mac: Open `mcp.json` in an app
  on that Mac, Copy File Path in any other (iOS, a Mac that's a client of another). Turn Off lasts for the session and changes no file.

A click anywhere on a widget's header switches its mode, and while it's Default a click anywhere else in it extends it,
its tags included, except on what takes clicks itself (a link, a button). Extended, only the header switches it back. The
header's mark is a flat chevron (about 41°, flatter than SF Symbols'
`chevron.down`) that bends into a flat line when Extended. A widget whose extended form would show nothing more (a Work widget without a plan,
checks, children, or History to add; a Diff widget without files or a footer; `SessionWidget.extends(in:)`) has no
chevron and its header switches nothing. Tooltips are Piton's, drawn over the window and never taking a click: a bubble
(`tooltip.background`, the menus' surface; no outline; a shadow, `tooltip.shadow.*`, softer on Graphite's and
Light's lighter canvases than on Midnight's) sized to its text, which wraps at
320 pt, with a small pointer at its view. It sits below the view, or above it, pointer flipped, when there's no room
below; it never covers the view and stays inside the window, and when the window's edge moves it sideways its pointer
still points at the view. On the Mac it shows after the pointer rests briefly and is gone once the pointer is off the
view: the window's tooltip layer watches the pointer itself, so a tooltip also ends when its view scrolls away under a
still pointer, is hidden or replaced, or the window loses focus, even when its view never hears the pointer leave. A
click on the view, or a tap on touch, toggles it (on touch it also hides after a few seconds). Where the click is the container's (`TooltipTap`), the Mac
shows it on hover alone, and a press ends it until the pointer comes back: a mode-switching header's age and warning mark (a tap on touch still toggles them), a link
row's cut label (on touch the tap opens the link). A text cut off with … shows in full in one, only while it's cut. The Work and Limits headers show their last update as an age (`2m ago`), the time in its tooltip
(`Updated 10:42`); the age ticks every minute, like a session card's time (`PitonWidgetNote`). On the Mac the pointer turns into a hand over a clickable row or header. A widget whose facts are old (the Work widget after a failed tracker or
forge read) shows a warning mark beside its title; its tooltip, a tap on touch, says what failed. The Context widget's
cost is in US dollars, `$104.53`, whatever the device's region. Clients name themselves in their hello (`client`),
which the Environment widget shows: the Mac app sends its computer name (System Settings > General > About), so two Macs read
differently. The iPhone app sends `UIDevice.current.name`, which iOS reports as the model's generic name ("iPhone")
unless the app has Apple's user-assigned device name entitlement, which it doesn't; there's no separate label
setting.

The daemon builds it (`session/context.rs`, `daemon/context.rs`) and sends `context` lines to the session's watchers
whenever it changes; a session nobody watches costs nothing. Facts come from where they live:

Every read follows an event, never a timer:

- a watcher comes, or a run settles;
- while some app watches, a change to the checkout's Git state (`HEAD` and the index in its Git directory, refs and
  `packed-refs` in the common one, from `git rev-parse`, so a linked worktree works). Git's lock files are ignored,
  and the daemon's read-only Git runs with `GIT_OPTIONAL_LOCKS=0`, so its own reads never set the watch off;
- a relation a session's workflow tools record (any relation request that writes, on any session of the project): the
  project's watched sessions read again, and the session list is sent again;
- a write through the project's tracker or forge MCP server: the pi package's MCP extension sends `changed` with the
  server's name on `agent.sock` after a call to a tool not marked `readOnlyHint` succeeds, and when that server is the
  tracker's or forge's (`tracker::role_servers`), the daemon drops their cached answer and reads again. Writes to other
  servers change nothing.

Reads are debounced 2 s per session and run off the session's task. Changes made elsewhere (CI checks finishing, a
merge on github.com) show at the next of these events.

- **Database first:** when a watcher comes and when a relation is recorded, the daemon first sends the context from
  what's kept (the relations and Git, no live read), then reads live after the debounce. Each build is numbered before
  it reads, and an older one is never sent over a newer one. The Work header's age (`checked_at`) is the newest live
  read that confirmed the current item's Status or its own PRs' state or checks; while only workflow tools
  reported them, there's none.
- **Local** (on every read): the session's items (`State::session_tracker_items`), and the work relations for its current item
  (`State::work`: the plan's page, its PRs in the order they were recorded, a Task's parts included, and a parent's
  children in plan order, each with its latest PR), with each item's and PR's kept state (see "Relations"), Git (`project/diff.rs`, with the daemon's own Git, which runs
  nothing the checkout names), pi's stats, and the session's own state.
- **Live** (only while some app watches, with the tracker's and forge's MCP credentials as the creation route reads
  them, `tracker/live.rs`): the current item's and its children's Status (one query per tracker, an alias
  per item; one the tracker answers as missing, deleted or transferred, is left out and logged, and the current
  item missing is a problem the widget shows), the current item's own PRs' and each child's latest PR's state and checks, kept in the relations as a read
  (a Status name mapped to the workflow's lifecycle by the tracker's configuration; one it
  doesn't list is kept by name). A value that differs from what's kept replaces it
  and is logged. With a GitHub tracker and forge, the forge's credential also reads each listed issue's part PRs, in
  one query beside the PRs' (also when no PR is listed): the PRs in the forge's repository whose body has the line
  `Part of #N` (`Part of owner/repo#N` from another repository) on the issue's timeline (its first 100
  cross-references), the rule restore uses. Each one the relations don't have becomes the next part of the item's Task,
  planned or started (finished ones in the order they closed, then open ones), so a part shipped from another checkout
  shows without a restore; one recorded for another entity stays there. An Epic's or parent Task's item records none.
  The workflow pairs its finished parts with these PRs by branch. A session's read is reused for a minute while it
  covered every item and PR listed (the part PRs it found included); a newly listed
  item or PR, or a write through the tracker or forge, reads again (a read already running when the write lands keeps nothing). A
  failed role writes nothing, so the kept values stay, and the Work widget shows the problem. The widgets show what's
  kept.

**Limits** come only from the turns sessions already make: the pi package's status extension publishes
`status:limits` with the provider's windows, the provider, and `at` (when the report arrived, kept when it's re-sent on
a session start or model switch). The daemon keeps the newest report by `at` per account (`session/limits.rs`), so
spending in one session updates every Limits widget of that account, and an old report re-sent never replaces a newer one. A
window past its reset time shows as reset; a report older than 15 minutes is dimmed. Nothing asks a vendor for usage:
there's no usage request, and no credential is read.

An **account** is where the session's credential comes from (`session/scope.rs`), decided at launch: a fnox secret (its
name, type, and defining file, as `fnox list --sources` prints them; proxy rules copied into another file name the one
secret: one account), else a credential variable in pi's environment (its name and the file that set it), else the
provider's login directory (`claude-code`: `PI_CLAUDE_CODE_CONFIG_DIR`, `CLAUDE_CONFIG_DIR`, `~/.claude`;
`openai-codex`: pi's agent directory). Never a value: nothing reads, hashes, or stores a credential. When sources can't
tell two accounts are one they stay apart (less fresh, never wrong); with more than one account for a provider, the Limits
widget names which. Left out: an account re-logged in the same directory shares the old one's numbers until its next turn.

Creating a session keeps one layout from the submit until the session is live: centered where the conversation will be,
its project, checkout, its item's reference, and "host" when it runs outside the sandbox, on one line (`SessionHeader`;
sandbox, the default, isn't named; the window's title has the item's title),
then what's happening under them, and the prompt box at the bottom (`CreationProgress`, `SessionStateView`). A new
session's prompt shows the same header centered alone, so submitting only adds the status under it.
Submitting disables the box, keeping its text, and shows the progress at once, before the host answers: an
indeterminate `PitonProgressBar` under the running step's status, "Generating title…", "Preparing the worker…", then
"Starting the agent…" for both launching it and sending it the prompt (a step the session doesn't need isn't run, so
its text never shows). Once live, the conversation takes over with the same box in the same place. When a step fails,
the text is back in the box, enabled and focused, and the error shows where the progress was, with Discard; sending
from the box retries. A failure that asks something first (approving the protected files a new worker's update
writes, deciding the project's trust) asks it in a dialog (`PitonDialog`) over everything, its primary button focused,
and the retry runs after the answer. A failed resume has no box: its error comes with Retry and Cancel,
or, when the project needs the user's trust, a card that says so, not as an error, with Review (which asks) and Cancel. A stopped
session shows its conversation, read from its file, with that it's stopped and Resume in the box's place (`StoppedBar`): reading it, a
search's result in it, or Find starts no agent. The trust question is that dialog wherever it's asked: choosing a project in the
new-session flow, a new session's submit, and a failed run's retry. Every prompt box (a new session's, a live one's, a failed run's) saves its draft after a pause in
typing. Text typed in a box and not saved yet (a save in flight, a failed one) is never replaced by the host's copy: the
box follows the host's copy (another device's text, the draft sent or deleted) only while it shows what was last saved,
and another device's later save wins only when this box's save reaches the host. A save the connection loses is kept
by the store and sent again after reconnecting, after the outbox, with when it was typed ("Lost replies"); a message
sent from the box drops its session's older kept saves, as the host drops the draft. A session has one draft on the host,
under the key of whichever box made it, and another key for it replaces it (images and all). A session's box that
opened before another device made its draft joins that draft when it shows up (`PromptDraft.follow(session:)`): it
takes its key, so its next save and image go to the same draft, and text typed here stays and saves into it. Before,
the box kept its own key: attaching an image on the iPad to a draft started on the Mac made a new draft that replaced
the Mac's, its text gone and the Mac's thumbnails asking for images no longer there.

**Session menus.** What can be done to a session or a chat is one list (`SessionMenu`), the same in its sidebar row's
context menu, its heading's "…" menu (on the Mac `SessionHeading`: the project over the title, in the conversation
column, with the menu at the column's trailing edge; on iOS the navigation bar's), and the session action picker (⌘K).
Each of them holds only which session or chat it's for (`SessionMenuTarget`) and reads the entries from the store when it
shows them, so none goes stale. Related entries are a section, a rule between one and the next: what to look at (Context,
Files, Changes), the session or chat itself (Rename… to Flag…), its run (Clear Context… to Delete Session…), and
its worker. In order, each while it applies:

- on touch, Context (the side panel), for the live session or chat on screen;
- Files and Changes (the explorer), for the live session or chat on screen, with no floating panel over it;
- a session's Rename…; a chat's Edit Memory…; then Open Floating (not for what's on screen, in the window or in the
  floating panel);
- Mark as Unread, when it's read;
- Flag…, or Edit or Clear Flag… when it has one: one entry, so the longest menu still fits the smallest window;
- Clear Context…, for the Assistant's or a project's chat that has a session;
- by state: Compact Context (idle), Restart Session (`session.restart`), which asks only when it would lose something,
  and Stop Session while it runs; Resume when it's stopped; Discard after a failed first run; Cancel Resume after a
  failed resume. A session's stop asks first; a chat's (`chat.stop`) doesn't, since its next message resumes it;
- a stopped or failed session's Delete Session…. A chat has no rename or delete: the daemon names it, and it's always
  there;
- under an "Apps" title, what can be done to each of a watched session's runs, named (Open web, Reset web to Seed, Stop
  web);
- in a worker, under a "Worker ‹name›" title, New Session Here (the floating panel closes, which would cover the new
  prompt) and Delete Worker…, a chat's too.

The row's context menu is the system's (the session list, above), and so is iOS's "…", an item of the system's navigation
bar; the Mac's "…" opens Piton's menu (`PitonMenuList`) with every entry in view (`MenuHeight.whole`: it scrolls only when
the window has no room), has no tooltip, and closes it on a second click: a click anywhere outside a window's menu closes
it, the top row included. **Session Actions** (⌘K, `app.show_session_actions`, also in the
File menu and the palette) lists the same entries in a picker (`SessionActionPicker`), only the project apps' and the worker's sections titled, for what the floating panel shows while it's
open, else the selected session or chat: ↩ closes it and runs the entry. Its rows are taken as it opens.

A chat has the same heading on the Mac, with its project only for a parent's chat (a project's and the Assistant name theirs already). The Mac's window has no
title bar (`.windowStyle(.hiddenTitleBar)`): each column draws its own top row at one height (`WindowHeader`), which
drags the window and zooms it on a double click. The sidebar's row leaves the traffic lights room and holds the Assistant, New Session,
and the sidebar's toggle; the detail's is a session's or chat's heading (another screen's is empty); while the sidebar is
hidden the detail's row leaves the traffic lights room and the toggle sits there; the Inspector's bar is its top row.
In the main window both rows keep what's under them `space.s` apart, so the first message isn't against the title.

Delete Worker… opens a confirmation from
`worker.delete_check` (`DeleteWorkerDialog`, its steps in `DeleteWorkerFlow`): the worker's name and folder under a
short title, then a block (`PitonDialogBlock`) for each thing the deletion touches, the worst first: the work that will
be lost, a parent's children's workers, the sessions, a parent's chat. A row says what something is and becomes
(`idle → archived`). Color is only for what needs attention: a finished worker's idle session has none, a session
that's starting, working, stopping, or waiting for the user is a warning, and lost work and deleted conversations are red. The
button reads Delete Anyway instead of Delete when a session or chat isn't idle or stopped, work would be lost or can't be
checked, or a child's item isn't done, in any of the workers; finished ones that go too don't change it. A "Delete
Sessions Too" switch deletes the conversations instead of archiving them. A check that fails, a refusal, and an answer that never came each have their own title, reason, and way to try again; a
worker that changed since is shown again as it is now. The dialog closes once the host accepts the deletion. Its sessions, and a
parent's chat, show "Deleting" with nothing to do to them until the worker's files are gone; then they leave the list,
with no message. When it fails they
show "Delete failed", and their screen the error with Keep Worker and Retry…, which opens the confirmation again. When
some files couldn't be removed they show "Files not removed", and their screen the error with Retry, which asks
nothing: the worker isn't whole any more, so there's nothing to keep. The project's History resumes and deletes its entries; archived ones show
as `archived · <worker>`, and a parent's chat as `<kind> chat · worker deleted`, with Restore.

#### Lost replies

A connection can drop without either end closing it. On a phone whose traffic goes through a VPN app's local proxy,
the app's leg to the proxy stays open when the proxy's leg to the Mac dies: the daemon sees the reset at once, the app
hears nothing. So the apps' `Connection` checks liveness itself (`Connection/Liveness.swift`): anything heard (a line,
or bytes of a long transfer moving) counts as life; after 5 s of silence, or a request 3 s without its reply and nothing
heard since, it pings, and a ping unanswered in 3 s ends the connection. A large message (an image) goes out whole and
a ping waits behind it, so each one holds the ping back for its size at 64 KiB/s, and an image reply for 20 s. A ping
still unanswered after 1 s makes the link `unresponsive` (the first ping after the phone wakes its radio often takes a
few hundred milliseconds, and a slow answer isn't shown). Coming back to the foreground, a ping unanswered after 300 ms
opens a replacement connection beside the old one, and whichever answers first is kept. Reconnect delays grow from 0.5 s to 15 s with
±20 % jitter, and start over on returning to the foreground or a network change.

The store's link (`Sessions/Link.swift`) is one state: `offline` (no network; no attempts), `connecting`, `connected`
(only once the session list and every watched session's catch-up or snapshot arrived), `unresponsive`, and `retrying`
(with when the next attempt is due). A request the connection loses is `notSent` (it was never written) or
`unconfirmed` (written, its reply lost), and each kind follows one rule, decided by the path the store sends it through:
draft saves and outbox messages are sent again once the link is connected again (the daemon settles a repeat by key and
time, or by message id); reads are retried once on the next connection, and so are a worker's deletion, which joins the
one it started, and the removal of scratch files, which is over when they're gone and otherwise only takes what the user
saw. Neither waits on the device beyond that, as a change of the user's work does; watches are redone by every reconnect; other
changes fail, saying which of the two happened. A prompt box shows the host's refusals (`DraftRefusal`), not a change
lost to a drop: that one is sent again, and the link says what happened.

The apps show the link over every screen (`Sessions/LinkNotice.swift`, drawn by `.linkNotice(store)` at each window's
root), floating, so nothing moves when it comes and goes: a 2 pt line along the window's top edge (under the status
bar), its color and motion the state (connecting, an accent sweep; not answering or waiting for the next try, a warning
pulse; a try running, a warning sweep; no network, steady danger), and under it a chip with the words, all one height.
Waiting for the next try reads "Reconnecting in 8 s", counting down, and "Reconnecting…" while a try runs; a wait
under 3 s (the first quick retries) shows no number, so a short outage shows one steady label.
Connected shows nothing; connecting shows only after 1 s, so a quick connection doesn't flash; an attempt while a
problem shows stays that outage. The chip is one view as long as it shows: only its content changes, also when it turns
into "Connected", which shows for 2 s after a problem. Its ✕ on the Mac, or a swipe up on touch, closes it until another
problem (or a tap on the line). While it counts down it has Retry, which tries at once (`wake(.user)`). A tap on a
problem's chip opens the details: the host, the attempt and its error, when the next try is, what waits on this device,
and Reconnect now (the same `wake(.user)`). A Mac host's
words name its daemon ("Daemon not running · retrying in 8 s"), and it never shows no network.

A sent message shows at once where it will land in the conversation, as the card it becomes, dimmed: the next user
message when the agent was idle as it was sent, else the next card under "Queued". Its header has a spinner while it
goes, "Not sent" while the link is down, or "Refused" with the reason under its text. It stays, also after the host
took it, until the conversation shows the item or queue entry it became ("Sent messages"), which takes its place with
no change in height. Its menu (and the Mac's right-click) has Edit, which takes it back into the empty box with its
images (still in its draft), Delete, which drops it with them, and Retry for a refused one: Edit and Delete only for a
message the host can't have, never written to a connection (recorded on the device before each write), or refused. One
whose send went out and whose reply was lost says it may have reached the agent, and goes again. A box's refusals and
"Updated from another device" float just above it, over the conversation, instead of in its controls row.

What the host hasn't confirmed is one queue in the store (`Sessions/UnsentWork.swift`), in the order the user made it:
messages, images added to or removed from a box, and a box's text (the last save of each). It's delivered oldest
first, one at a time, whenever the link is connected: the host gets a box's images before the message that sends them,
and a message before the text typed after it in its box (sending ends the draft, so the box's earlier text saves go
with it). An image added to a box shows at once, waiting, and is uploaded under its own id, so a repeat after a lost
reply adds nothing; removing one that never left the device just drops it, and one whose upload went out is removed
from the host too. The queue is kept on the device ("Client storage"), so it outlives the app.

A change of the user's work (`Work/WorkChange.swift`) is an entry too, under an ID that the host keeps with the change, in the same
transaction (`state/app_changes.rs`): sent again, also after a restart of either side, it's answered and not applied twice. It goes only to the
host whose items it's about, and is done once the app shows it: when the connection drops before, it goes again. An edit of a text is put
together with what changed meanwhile, line by line (`sync::merge`). One the host refused stays, with what's there now when both changed the same
lines or ones that touch, until the user
sends it again, changed or not, or drops it; the entries after it go on. A new item made offline has no number until the host has it. The host
keeps the IDs for 90 days.

A connection can also drop after the daemon passed a message to pi but before the reply arrived (a phone losing signal),
so the client can't tell whether it was delivered. The apps keep every message in an outbox until it's confirmed and,
after reconnecting, send it again with the same `message_id`. The session remembers its last 256 message ids: a repeat
of one pi is still answering waits for that answer, a repeat of an accepted one gets the same reply without reaching
pi again, and a refused one is forgotten so a retry tries again. Abort and dialog answers need no id: aborting twice
is harmless and a second answer is already refused.

A view client counts as a session client (writer rule). Watching a session says nothing about its user: `presence` does
("Notifications").
An app opens the sessions it creates from its own reply; asking the apps to open a session something else created
(an agent, the CLI) is #427's.

#### Code highlighting

The daemon highlights code for the apps (`cli/src/code/`), so every client shows the same thing and the apps carry no
grammars. Tree-sitter's grammars parse it; each grammar's highlight captures map onto one fixed set of meanings:
`keyword`, `type`, `module`, `function`, `variable`, `property`, `constant`, `number`, `string`, `escape`, `comment`,
`operator`, `punctuation`, `tag`, `attribute`, `label`, `heading`, `link`. A run without a meaning is plain: prose
(Markdown paragraphs, HTML text) and Bash command arguments. Where a bundled query leaves identifiers, module paths,
operators, or punctuation uncaptured, or captures them too broadly, Piton adds its own patterns around it
(`code/highlight.rs`'s additions). The wire carries meanings, never colors: themes color them
(`color.syntax.<meaning>`), and PitonUI's code view draws them.

- **Languages:** Rust, Swift, TypeScript, TSX, JavaScript (with JSX), Lua, Python, Bash, JSON, TOML, YAML, Markdown,
  HTML, CSS, Go, C. A name resolves case-insensitively with common aliases (`rs`, `ts`, `js`, `py`, `sh`, `zsh`,
  `yml`, `md`, `h`, …); a file by its extension or shell startup name. Anything else comes back plain: there is no
  guessing. Markdown highlights its fenced code by the fence's name and its inline markup; HTML its scripts and styles.
  Adding a language is its grammar crate, a `Language` variant, and its queries (`cli/Cargo.toml` says where).
- **Highlighted code** is `{text, runs?}` (`code/packed.rs`): the text whole, every line ended by `\n`, and beside it what
  its runs are, as base64 of three bytes a run in the text's order: its length in UTF-16 units (little-endian), then its
  meaning, 0 for plain and from 1 in `Meaning`'s order. A line's runs cover it without its `\n`: a comment or string
  spanning lines is a run on each, so every line can be drawn alone. Without `runs`, all of it is plain. Runs as JSON
  objects took over six times their text's room, and most of the time a large file took to open.
- **A diff** is `{blocks, old, new}`: which lines changed, beside the lines shown of each version, never a list of rows,
  so a client lays it out as it likes. `old` and `new` are `{code, marks?}`: `old` has the removed lines, `new` the
  unchanged and the added ones. The blocks go through both in order: `{kind: "same", old, new, lines}`, `{kind:
  "changed", old, removed, new, added}` (`old` and `new` are the first line's numbers in each version), and `{kind:
  "gap", lines}` for lines left out. `marks` are the parts of changed lines that differ: base64 of three little-endian
  32-bit numbers each, the line (from 0 in its `code`), and the start and end in UTF-16 units. A client refuses runs,
  blocks, or marks that don't fit the text.
- **Bounds:** code over 2 MB, or that takes over 2 s, comes back plain. A grammar is loaded on first use (Swift's takes
  about 180 ms). All of it runs on blocking threads, never a session's task, and results are cached by content
  (16 MB of code). The apps cache replies too, and ask once per finished block.
- **File reviews:** a question about a file's change (an approval of pi's `write` or `edit`, the daemon's protected writes)
  has the subject `{kind: "changes", files: [{path, language?, notes?}]}`, with one file; only `rpc` clients get pi's file
  review format. A save's has several ("Saves" under "The channel to the daemon"). `session.file_review` returns each
  file's diff:
  - `files` when both versions of the whole file are known: a protected write's `current`, or the file read from the
    session's workspace (resolving symlinks; nothing outside it is read) that a write replaces or an edit applies to
    exactly (each `oldText` found once in the LF-normalized file, none overlapping, as pi's edit tool matches). Each
    line keeps the meaning it has in its whole version, so a hunk never starts inside a comment or string. Unchanged
    lines more than 3 from a change are left out as gaps (`session.change_diff` without `preview` has them all: the client folds them). The line diff (Myers) has a 2 s deadline, past which it is coarser
    but still correct. Where lines replace others, each removed line is compared with the added one in its place, from the
    top of the block, by whole words, and the parts that differ are marked. Nothing
    is marked when less than a third of the longer line stayed, for lines over 2,000 bytes, or past the deadline.
  - `hunks` otherwise (the file is outside the workspace or unreadable, an edit that only pi's fuzzy matching would
    apply, a file that changed since): each replacement's own text, highlighted by itself.
- **Tool diffs:** an `edit` or `write` call in the conversation shows its change through `session.tool_diff`, in the
  same shape and with the same reading rules (`cli/src/session/file_change.rs` owns both). Until the call made its
  change (pending, running, failed, rejected, aborted), the earlier version is the file now, as for a review. Once it
  did (`done`), an edit is taken back out of the file (each `newText` found once, none overlapping, replaced by its
  `oldText`), so the diff keeps the file's own line numbers; when that fails (the text changed since, or the edit
  deleted it), `hunks`. A finished write's earlier content is gone: every line shows as added.
- **The apps** draw every piece of code from the same rows (`CodeRow`): lines of runs in the code font, with optional line numbers (one, or a diff's old and new), diff markers and backgrounds (a changed line's stronger behind the parts that differ) drawn
  beside the text, folded gaps (a bar across the code with how many lines it stands for), and sideways scrolling. A selection spans the whole file or diff; numbers, markers, and
  gaps are never part of it or of a copy. Tool diffs and the file review card use PitonUI's `PitonCode`; a message's
  code block is drawn natively inside the message's text (`CodeBlockView`). PitonKit's `CodeRow` turns highlighted code or a diff into its rows.
  - What scrolls down (a file, a diff, the explorer's preview) lays out and draws only the rows in
    view, so opening and scrolling cost the same at any length: `CodeRowMap` knows every row's place from its kind alone,
    `CodeColumn` lays a line out with Core Text when it comes into view, and `CodeCanvas` is the scroll view, AppKit's or
    UIKit's, of one column or a diff's two. It has its own selection, copy, and accessibility (`CodeSelection`; on iOS the
    system's selection over `UITextInput`). Only the longest lines by their bytes are measured up front, so a line that
    turns out wider widens the column when it's reached.
  - What's as tall as its lines (a message's code block, a tool call's output and diff, a diagram's source, a change a
    question is about) is one TextKit 2 text view (`CodeText`). Only the last wraps its long lines: it's approved, so it
    has to be read whole. Rows are as tall in both.
  A question about a change shows its path at once and the diff when it arrives; its answers work while it loads or
  when it fails.

### Remote access (tailnet WebSocket)

The `view` protocol also runs over WebSocket on this Mac's tailnet addresses (`[integrations.tailscale] port`, default 7357), one
text frame per message, plain `ws://` (Tailscale encrypts the traffic). A message or frame may be up to twice the
image limit (40 MB): a 20 MB image's base64 fits, and one somewhat over reaches the daemon, which refuses it with the
reason; the library's default (16 MiB) dropped the connection on a photo of about 12 MB. A read error is logged with the
client's name. `cli/src/apps/tailnet.rs`,
`cli/src/apps/websocket.rs`.

- **Client transport:** the apps use the system proxy settings, as any app does (diagnostics log which proxy iOS
  picks; see `docs/logging.md`). Traffic still uses Tailscale's VPN routing/encryption; it isn't ordinary public web
  traffic. Every terminal path
  invalidates its URLSession (failure, deadline, cancellation, remote close, or explicit close), releasing the delegate
  before another reconnect can accumulate retained sessions.
- **Who gets in:** before the WebSocket handshake, `tailscale whois --json <peer>` identifies the device. Accepted only
  when it belongs to the same Tailscale user as this Mac, isn't tagged, isn't shared in from another tailnet, and
  isn't this Mac itself. Refusals are logged with the reason; the peer sees the connection close.
- **Why not this Mac:** sandboxed agents can open network connections, and through the tailnet address they'd look
  like the owner. Local clients use the Unix socket (`0600`; the sandbox denies connecting to it). Never add a localhost or
  token path to the WebSocket: the identity check is the only way in.
- **Only `view`:** an `rpc` or `control` hello over the WebSocket is closed (no remote `piton attach`).
- **Dead connections:** a phone that loses its network sends no close, and its TCP connection would linger for many
  minutes. The daemon pings every client (`[integrations.tailscale] heartbeat`, default 10 s) and drops one that answers none of
  three pings in a row. The apps ping too (every 15 s) and reconnect when a pong doesn't arrive within 10 s.
- **Unnoticed drops:** a connection can die while the phone is suspended in the background or when its network changes,
  and through a local proxy the phone's side stays open: writes seem to succeed and requests wait for the next pong
  timeout (up to 25 s). So the iPhone app checks the connection when it becomes active and when the network path
  changes: a ping with a 2 s deadline, reconnecting at once when it isn't answered. A store waiting to retry retries
  immediately.
- Without Tailscale (not installed, not running) the daemon logs it once and serves local clients only, trying again
  every `[integrations.tailscale] retry` (default 10 s): at login launchd can start it before Tailscale is up. Once listening, it
  checks every minute whether this Mac's tailnet addresses changed and listens on the new ones.
- Tests use a fake `tailscale` CLI (`cli/tests/fixtures/fake-tailscale.sh`) that puts the listener on loopback.
- macOS firewalls (Little Snitch) hold incoming connections until allowed. `mise run cli:install` signs
  `~/.cargo/bin/piton` with the team's Apple Development certificate (identifier `com.alex35mil.piton.daemon`), so its
  code identity stays the same across rebuilds and a rule for that path keeps matching. Allow incoming TCP on port
  7357 from the tailnet ranges (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`); the identity check (Tailscale `whois`) is
  Piton's own, the firewall rule only lets the connection reach it. Debug builds are signed on the host as
  `com.alex35mil.piton.daemon.dev`, their own identity, so a rule for them holds across builds and one for the installed
  daemon never covers code under development. `mise run cli:build` signs `cli/target/debug/piton`, until the next `cargo
  build` there replaces it; the host tests and the dev instance start from a signed copy of their own
  (`scripts/signed-copy.sh`). In a sandbox, or without the certificate, debug builds stay ad hoc signed.

### Protocols

Both run over the Unix socket (local, `0600`); `view` also over the tailnet WebSocket (see "Remote access"). Framing
is one JSON object per message (JSONL on the socket, one per frame on the WebSocket).

Every connection starts with a hello declaring its protocol:

```json
{"type": "hello", "protocol": "rpc", "version": 1, "workspace": "/abs/path", "client": {"name": "nvim"}}
{"type": "hello", "protocol": "view", "version": 1, "client": {"name": "iPhone"}, "device": "iphone"}
```

- **`rpc`:** after the hello, raw pi RPC for one session. Used by `piton attach`. Possible later over the tailnet.
- **`view`:** Piton's control and view protocol (the full list is in "The `view` protocol"):
  - `sessions.list` (every session in any state), `drafts.list`, `sessions.subscribe` (changes of both);
  - `projects.list`, `project.favorite`, `project.open`, `project.workers`, `project.sessions`; `draft.save`, `draft.retarget`;
    `session.create`, `session.retry`, `session.resume`, `session.discard`, `session.rename`, `session.mark_unread`, `session.flag`, `session.clear_flag`, `session.replace_flag`, `session.stop {id}`;
  - `session.watch {id, from?}` → snapshot (or a catch-up) + changes, `session.unwatch`, `conversation.history {id, before, limit}`;
  - `session.send {id, message_id, text, images?, mode: prompt|steer|follow_up}`, `session.abort {id}`,
    `session.answer {id, question, answer}`;
  - `workspaces.tree`; `presence {user}` (`{at: session}` or `{left: {idle_ms}}`), `devices.register {device, address}`, `devices.unregister {device}`
    ("Notifications").

  Commands map to pi RPC commands, so pi sees the same thing whichever client sent it.

Versioned from the start; schemas are defined in Rust and mirrored by hand in Swift. The daemon test `fixtures` writes
real protocol messages that PitonKit must decode, and fails when they're stale, so drift between the two shows up in
tests (see `docs/development.md`).

### Notifications

The daemon tells the user's devices what happens in a session they aren't looking at (`cli/src/notifications/`,
`daemon/notifications.rs`). It decides what's sent and its text; the devices only show it.

| Trigger | Text | Sent |
| --- | --- | --- |
| A question shows for the first time, or comes back asking something else | its title, what an answer would lose, the asker's reason, its subject, what else a yes approves, its notes, and its link | always |
| A run settled that said why it needs the user | what for, its headline, any news, and its context (or the reply) | always |
| A run settled that has news | its headline and its context (or the reply) | always |
| A run settled, its reply closing with a question | that paragraph, then the reply | always |
| A run settled otherwise | the reply | the user sent something it answered; else an Epic's or a parent Task's chat is only marked unread |
| A run failed, retries exhausted | the error's first line, and any news | always |
| A session couldn't start ("Failed starts" under "Sessions") | "Couldn't start: " and why | when it's the user's to handle: at once, or 5 minutes later when the agent that started it hasn't retried it |
| pi exited by itself | "pi exited" | always |
| A worker's deletion failed | "Worker wasn't deleted" and why, in a parent's chat when it runs there, else its most recently active session | always |
| A deleted worker's files couldn't all be removed | "Worker's files weren't all removed" and why, in the same session | always |
| A process a command started wouldn't end (`processes/`, "Asking when the sandbox blocks") | the session's warning: which process, which command, and how to stop it | always |

- **A reply** is its text without Markdown marks, up to 1,000 characters. The title is the session's; the subtitle the
  project and the item's reference.
- **A question's text** is cut at its end like any other, and shows that it is. What it can't lose comes first: the
  title, which says when a command runs on the host, and what would be lost, a list of up to 500 characters with how many
  more there are. The files a yes writes are named as far as they fit, the ones with a warning first, then how many more there
  are. The asker's reason is at most 300, so what a yes approves shows after it.
- **Work an agent drives is quiet:** a session another agent started finishes without a notification, unless it asks
  something or has news. An Epic's or a parent Task's chat counts too, but it's marked unread (`Telling::Unread`), so a word its
  agent forgot to push leaves a trace. Other sessions aren't: a Task's gates and questions tell the user, its parent
  hears its Done, and the icon would count every Task. The first prompt says who sent it
  (`session::SentBy`), and a message from the user makes the run theirs.
- **Why it needs the user** (`user_request` on `agent.sock`, `session/user_request.rs`): the agent says so with `request_user
  {reason, headline, context?}` (`decision`, `approval`, `blocked`, `review`), and the workflow where the work waits: a
  Task's plan, submit, and ship gates, a parent's plan once its review ends, and a parent whose Tasks are all closed,
  ready to complete. A session has one, the last said. It's
  told when the run settles, and goes when the user sends something, when the run goes on into another, or when the
  workflow passes the gate in the same run ("ship it" submits and ships). It asks nothing, waits for nothing, and
  approves nothing. A question that a few concrete answers settle at once is the `ask` tool's ("Forms" under "The channel
  to the daemon").
- **News** (`user_news` on `agent.sock`, `session/user_news.rs`) is what the user should hear that needs nothing from them: the agent says so with
  `tell_user {headline, context?}`, and the workflow when it prepares an Epic's or a parent Task's Done, which with an umbrella branch
  comes after the merge (`pi/workflows/extensions/__lib/user-news.ts`). A session has one, the last said. It goes when the
  user sends something, not when the workflow goes on or the run goes on into another, so a finish is told, once.
- **Never sent:** a run the user aborted, a session they stopped (while it started too), a restart, a shutdown.
- **A run is settled** when no other starts within a second: a message handed over as it ends starts the next at once.
- **An exit** waits 10 s, the window in which a logout or a restart of the Mac ends pi before the daemon.
- **How devices are told** is one of two ways, never both. With push on and a relay set, every device is told the same
  way, by push: a Mac too, whether it runs the daemon or is a client of another host. Otherwise each open Mac app shows a
  notification itself (the `notification` line), so nothing passes the relay or Apple; a phone hears nothing, since iOS
  suspends an app its user left. What's told, its text, and when don't differ.
- **The user seems to be there** while an app shows the session in use (`presence`, until the app says otherwise or its
  connection ends), or a `piton attach` client sent it something in the last 2 minutes. Being in another session doesn't
  count. What happens then is held (`notifications/held.rs`), in memory: each open question, and the newest of the rest. Leaving the
  session doesn't deal with a question, only an answer does. For anything else, what decides is whether they
  used the device after it happened, not why the session left the screen, since another app can take the front with nobody
  there:
  - They answer it or send the session something: dropped.
  - An app stops showing the session: dropped when its last input came after it happened (`idle_ms`) and it was there for
    3 s, since what comes just as they leave isn't seen. Else, and always for a question, still held.
  - After 2 minutes (and 5 s for a Mac to notice it's idle): dropped when an app still shows the session in use, since
    that Mac had input meanwhile. A run's end that only marks the session unread is held the same way, apart from
  what a push would tell, which it never replaces. A question waits on instead, and is told 2 minutes after they leave it unanswered,
    unless it closed. Else every device is told.
- **Dealt with:** when the user opens the session, sends it something, or answers it anywhere, the other devices get a
  silent push that takes the notification back. What's unread is kept in the state database, so a restart neither forgets
  it nor has an app drop it. Best effort: iOS may delay or drop silent pushes, so
  `devices.register` also answers with the unread sessions whose notification still stands, and the app removes the rest.
  An answer to a question that isn't open any more deals with nothing: the session may have asked something else since.
- **A question that closes without an answer** (it timed out, its run ended, the session stopped) or comes back asking something
  else takes its notification back the same way, and the session stays unread: the user hasn't seen what happened. Which
  ones closed is kept in memory (`daemon/notifications.rs`).
- **Unread:** a session where one of these happened, or whose chat's quiet run ended, and the user hasn't opened, answered, or written to it since, on any
  device (`state/unread.rs`, `SessionEntry.unread`). Kept whether or not push is on or a device was told, so the
  session list always marks it. The user can mark one again to keep it for later (`session.mark_unread`), with no
  push; the app closes it first, since a session on screen is read again when its user comes back. A notification is held first when the user seems to be there, and marks nothing until
  it's told.
- **The app's icon** counts the unread sessions, so each session once: on a Mac always, on a phone while push is on. A
  connected app takes the number from the daemon's state (`DaemonState.badge`) and from each registration's answer, since
  a push may have changed the icon while it was away; otherwise each push carries it, a silent
  one in Piton's own data, since Apple allows no badge there. A session that's deleted, or archived with its worker, has
  its notification taken back, and doesn't count any more. A mark refers to its session and is deleted with it, so
  `State::delete_session` answers with the mark's time, which the daemon keeps in memory until it has told the devices.
- **Push is opt-in,** since its text leaves the user's devices: off until the user turns it on (`[notifications.push]
  enabled`, Settings › General › Notifications), which also takes a relay's address (`relay`). The config gives one
  `PushDelivery`: off, on with no relay yet, or a relay. Off keeps the address. The apps read it as
  `DaemonState.push_notifications`. Local notifications have no setting: macOS's own silence them.
- **The relay** (`relay/`, `notifications/relay.rs`): the daemon pushes every notification to one address (`[notifications.push]
  relay`), with where the device's app said it's reached. The relay signs it, hands it to Apple, and says what came of it;
  no daemon or app has a key, since a published Piton's can't. Each relay serves one Piton's iPhone and Mac apps, has one key
  for both, and refuses any other: Piton Dev's and an installed Piton's run on a Mac (`mise run relay:dev`, `relay:local`),
  production's is a Cloudflare Worker. All have one interface.
- **Apple's side,** in the relay: HTTP/2, with a token signed with the app's key and renewed every 50
  minutes. A session's newest notification replaces its last.
- **Trying again** is the daemon's: when the relay or Apple can't be reached or limits it, after 2, 10, and
  60 s, a 5xx once after 15 minutes, while the notification is still the session's newest and not dealt with. A device Apple no longer knows is forgotten.
- **Privacy:** a push's text passes the relay and Apple; encrypting it for the device comes before Piton is published
  (#882). No log has a notification's text, a device's token, or a key.
- **Piton Dev's** daemon sends to the dev relay on this Mac.

**The apps' side** (PitonKit's `Notifications/`, the same on every platform; each app target's `Notifications.swift` has
what only its delegate hears):

- **Presence:** the session on screen while the app is in use: none while the search view or an expanded prompt covers it. A phone or an iPad is in use while its scene is active; a
  Mac while Piton is in front and had keyboard or mouse input in the last 2 minutes, since a window left open stays in front
  when its user walks away. Told on every change and on every connection, with the time since the last input once they
  left; quitting the Mac app tells it too.
- **Permission** is asked once the app reaches a host with push turned on, or it's turned on while the app is open; on a
  Mac on any host. With push, the device registers on every connection, and
  unregisters when permission is gone or the Mac's address changes (best effort: Apple tells the host once the app is
  gone).
- **On a Mac,** a push shows while Piton is closed too, and a click opens it, with a window when none is open. A
  silent push reaches only a running app; the rest go at its next connection. What the app shows itself needs it running,
  offers the same actions, and goes once the session list no longer marks its session unread, or its question closed.
- **Actions:** every approval has Yes and Go to Chat, whatever its length; any other question only Go to Chat, which opens
  the session; a run that settled has Reply. There's no No: a denial takes a reason, given in the chat. All need the device
  unlocked: a yes runs a command, and a reply such as "ship it" approves a merge.
- **Yes** (`session.approve`) names only the question. The daemon knows what it gives (`Question::plain_yes`): the
  approval's first answer as it was asked, so on the host when that's what was asked. It never gives an answer that saves
  a rule or an entry (a file change's yes writes its files), and a question with something left to choose has no Yes. pi's own `confirm` is the one question that isn't an
  approval and has it. A late one is refused, and a notification says so.
- **A reply without the app:** iOS starts the app with no window, so the store belongs to the app (`Connection`), not to a
  view. A message goes through the outbox, so one the Mac can't take yet goes when the app opens, and a notification
  says it's waiting. (Piton Dev keeps no outbox on a device, and says it wasn't sent.) A yes is never kept: the
  question may be gone.
- **Another host's** notifications, from before the address changed, do nothing but say so.

### Keep-awake

- While keep-awake is on and any session is live (working or idle), the daemon holds a prevent-idle-sleep power
  assertion (`caffeinate -i`), so the phone can reach sessions it might want to steer; released when the last
  session ends. Idle sessions count: a Mac that slept with only idle sessions made the phone lose access
  (2026-11-08). The display may still sleep and the screen lock; the daemon and Tailscale keep running.
- On/off: `daemon.keep_awake` in `config.host.toml` (default on), or `config.host.local.toml` to keep frequent toggles out
  of a dotfiles diff; the apps toggle it (`settings.set` on `host` `daemon.keep_awake`, the macOS menu bar item and Settings >
  General on both platforms), and a hand edit applies at once.
- Lid closed on battery without an external display sleeps regardless. For that, `piton-sleepd` toggles
  `pmset disablesleep` while agents work: it accepts XPC only from the signed daemon, restores normal sleep when the
  connection drops, and enforces a maximum duration and a low-battery/thermal cutoff.
- The helper needs the app bundle; the bare daemon gets only the assertion.

### Open files

macOS gives a program room for 256 open files, launchd and a terminal alike. A live session holds three in the daemon (pi's
input, output, and errors), a sandboxed one a fourth (its `lifts` stream), and a running command three more, so about 50
sessions, idle ones included, filled it: commands, Git, and starts failed in every session (#1204, measured with `lsof`).

- **The daemon makes room for itself** as it starts (`processes/open_files.rs`): 10,240 files, or its hard limit when that's
  lower. When it can't, it says so in its log and runs with what it has.
- **What it starts gets back the limit the daemon was given.** Limits are inherited, and some programs behave differently with a
  high one. So every program the daemon starts begins with `processes::command`, which sets it between fork and exec; a test
  fails for a source file that starts one without it. It costs about 1 ms a start, since macOS's `posix_spawn` can't set a limit.
  Node raises its own limit anyway, so what pi itself starts in a host session has a high one, as before.
- **When files run out anyway,** the messages say that Piton has too many files open, and it works again once some are closed.

### Logging and agent access

The Info level records essential events; opt-in Debug adds detailed traces and expires after an hour by default unless
explicitly kept on. The apps retain bounded files alongside Apple's unified logger. Host logging (the
Mac app, the daemon, and a separate paired-iPhone collector) follows the daemon: `[logging] default_level` in `config.host.toml`
is the default, and `daemon.logging` (the Mac app) or `piton logging` switches it until it expires or the daemon restarts.
The policy is part of the pushed daemon state. The phone's capture setting is a device setting, local
to the phone, and works offline. No logging control changes pi's settings, uses its RPC channel, or restarts sessions.

Settings ownership: each setting lives in exactly one place; see "Configuration and state" below.

Settings UI: the daemon decides how Settings is organized. Its settings catalog (`cli/src/apps/settings/`) places
every setting in a section and a subsection (a table of its file, named for people), marks it basic or advanced, and
gives it a title and an optional description, a whole number its range, step, and unit, and a choice its own title when
capitalizing its name doesn't make one (`save-explicit`); `daemon.state` sends those
with each setting, and the ordered section list with each section's group and its subsections, each captioned with
where its settings live (`config.host.toml › [integrations.tailscale]`) (`settings_sections`, bundled with PitonKit for
a phone with no host yet). The groups
and sections are **App:** General, Connection, Appearance, Workspace, Keyboard; **Agents:** Projects, Sessions, Chats, Workers, Workflows,
Sandbox; **System:** Pi, Integrations, Logging. Every section shows on every device but Keyboard, which the iPhone
leaves out (shortcuts are recorded on a hardware keyboard; the daemon lists each device's sections, and PitonKit
bundles each device's list for before a host answers), and any client can change the
host's settings. The apps add only the device's own rows (General's About; Connection's status, the Mac's role, and
a client's or a device's host address; Logging's live level and log files), and a section with no view of its own (Workspace, Workflows, Sandbox,
Workers, Pi, Integrations) is the shared rows and editors by subsection. While a configuration file can't be used, a
page with the host's settings says why first. A client setting no file sets has its default and no section, so there's
nothing to move or reset.

Each section is one page (`PitonPage`) on the base surface: its title and a line under it, drawn by Piton (no
`.navigationTitle`), over a column of subsections (`PitonSection`), each a raised panel of rows with its table as a
faint caption and its advanced settings folded at the bottom of the same panel. A row (`PitonSettingRow`) has two columns:
a label with an optional description, the setting's warning, and a pending restart under it; and, centered on them, a
control, a value, or an arrow at the trailing edge, then the setting's scope in a fixed last column: one icon that opens a menu of where the value
applies (`SettingReach`). A host or project setting is Shared (a filled card, the file dotfiles keep) or Local (an outlined one,
the `.local` file); a client setting applies to all devices or to one of this device's sections, and the menu lists the
values other devices set, each removable. A setting no file sets has nothing to move: a dot in place of the button, whose tooltip says so. Keyboard edits its whole keymap for
all devices or this one. While a file sets a number, its row has Reset. A setting that's a number or a word (a chat's
context budget: a number of tokens, or the model's window) has a segmented control that chooses which, with the number
control while it's a number (`PitonNumberOrWord`), and the same Reset. Every number is edited with one control (`PitonStepper`): one shape with −, a field to type
it in with its unit, and +; on a phone's page it sits straight on the panel. A
row's dropdown shares its surface (a field's) and height (`SelectLook.field`). The daemon says each number's range, step, and unit (`SettingAmount`; a theme token's is its
catalog's `Amount`) and refuses a number out of range. Quick taps add up before the host confirms them. A theme
number's field also takes an expression, which then shows as text in a plain field.

At compact width (the iPhone, a narrow iPad window) a page's rows take the compact layout (`SettingRowLayout`, which
`PitonPage` sets from its width; a dialog's rows stay regular): a title, at most one short line (a warning, what the
setting is doing now, or another note), and one accessory. A switch or a button stays on the row. A
select (`SettingSelect`, a dropdown at regular width) shows its value and a chevron, and the setting's page lists its
options with what each does, the chosen one checked; an entry's page lists its selects' options the same way. A wide
control (a stepper, a segmented control, a field, a color well; `SettingTrailing.wide`) leaves it: the row shows the
value in effect and a chevron. A tap opens the setting's own page (`SettingPage`): its control at the page's width, its
notes and description in full, where it applies as checked choices, the values other devices set, each removable, and
Reset. Reset removes only the value in effect (`SettingReach.reset`), so a broader one or the default applies; the
theme's also removes the palette choices from the same device section or a narrower one, which name its palettes
(`SettingRemoval.theme`). While no file sets a value there's nothing to move, so its page has no Applies To, and
a switch's or button's row with nothing else to show opens no page. A list or map is a row that opens a page of its
entries, with no count (a number on a row is always a value), each entry with a page of its own, and Add opens a page
for the new one, or of what can be added, each with what it is (`ListEditorPage`); renaming, moving, or removing an entry goes back to the list. A Keyboard action's row opens a page with its shortcut fields. A refused change shows over whichever
page is open.

Lists and maps are edited as rows (`PitonListEditor`, `PitonMapEditor`): a header row with the setting's title and Add
at its trailing end, then the entries on a panel of their own under it, each with its remove button. A list whose
order matters (the session's widgets, the flags) has a handle on each entry to drag it by (`RowReorder`): the others make room, and
letting go saves the new order once; VoiceOver has Move Up and Move Down on the handle. A list of pairs (a run's verbs)
has two fields per entry, saved together. Add, Remove, and Keyboard's Reset are one row action (`PitonRowAction`: a dim filled square symbol that fills its square, no hover
effect; Add `plus.square.fill`, Remove `xmark.square.fill`, Reset `arrow.counterclockwise.square.fill`, a draft's
Confirm `checkmark.square.fill`). A map row edits its key in place and chooses its value from a select whose
options say what each does; a new rule is drafted whole (its key and its value) and saved only when committed, so
nothing is written with a value the user didn't choose. A select opens on the side of its control with more room. A value the global `config.toml` and `config.local.toml` merge entry by entry (the
`[sandbox]` maps, `presets`, `workers.clone.skipped_paths`, the model profiles, the flags) has a row per entry and file, each with its own Shared or Local scope, and
every change writes only that entry, in the file that holds it (`settings.entry`), so one file's entries are never
copied into the other and a removed entry doesn't stay in effect from the other file. A key in both files is two rows,
together: the local one in effect, the shared one muted as overridden. A preset in both files is one preset whose
options come from the nearer file that sets each, so a row's option select shows what it sets or the value in effect
("Not Set: Keychain from Shared"), and only the options the local row sets mark the shared row's as overridden. Add
Preset opens a searchable menu of the presets in neither file, each described by the daemon with its options. A list
the files replace whole (`projects.folders`, `pi.args`, `workspace.runs.verbs.custom`) keeps its one scope and saves the whole list. Folders and Favorites are
shown by name, as the project picker lists them, and a change keeps the file's own order. Models, for the defaults and
for each profile, are edited with the prompt box's model control (`SettingModelControl` over `ModelControls`), with Titles
and Pi Default for each part; the apps send model choices and the daemon writes the files' text. Its list belongs to no
project and loads when the control opens. An unset sandbox switch shows
what sessions get from the global profile and presets (the same decision a launch makes), not off; an unset integration
shows whether the daemon uses it, as decided at start. Settings edits the
global files only; a project's own files aren't edited from it, so Workflows leaves out the tracker and the forge, which
only a project may set.

Only the container differs. The Mac has a Settings window (⌘,, also in the menu bar item) that follows System
Settings' sidebar (215 pt) in a wider fixed width (860 pt, for rows with controls beside their labels) and a resizable height from 800 pt, and Esc closes it, after anything
inside that uses Esc first (a search field, an open select). Its sidebar lists the sections under their groups, and
↑ ↓ move between them; it never unfolds, so rows keep their places. A section is one page that scrolls, with no jumping
within it; one with more than that holds (Appearance's tokens) has rows that push pages of their own, and choosing a section
always leads to its first page. A pushed page draws its own back button beside its title, since the window has no title
bar for the system's. The phone has a Settings tab next to Sessions: the sections as rows under their groups, each
pushing its page. Before an address is set, the phone opens on
Connection. The tab bar shows only at the top level, not inside a conversation. The iPad, when its window is wide
enough for two columns, has no tab bar: one split view whose sidebar switches between the sessions and the settings
sections (as the Mac's) with a Sessions | Settings switcher at its bottom, and whose content is the selected session or
section. Each keeps its selection while the other is shown, and the session stays watched. A narrow iPad window (Slide
Over, a narrow Split View) gets the phone's tabs.

Conversation: an assistant message shows its text, never its thinking. Its text renders as Markdown (`PitonMarkdown`)
in one native text view per message (TextKit 2: `NSTextView` on the Mac, `UITextView` on iOS), so the system's drag,
⌘A, and copy span the whole message and never cross into the next: SwiftUI selects within one `Text` only. Headings,
paragraphs, lists and task lists, quotes, rules, and tables that fit the message's width are its text; list markers,
task boxes, quote bars, rules, table lines (an outline, a line under each row, and lines between columns, each drawn
once), and inline code's rounded fill (`markdown.code.background`, room on its sides, a selection showing through) are
drawn around it, so a copy has only the text as written (table cells tab-separated). On the Mac, a message's text view
takes the keyboard only once some of its text is selected (a drag, a double-click), so a plain click leaves the prompt
box's focus alone. Code blocks and tables too wide for the message keep their own views inside the text and scroll
sideways: a selection that crosses one takes it whole, and its copy has the block's code or rows. Code blocks are
highlighted by the core once they're complete (code still streaming stays plain), each with its language and a copy
button. A complete `mermaid` fence is drawn as a diagram (flowchart, state, sequence, class, ER, and XY chart) in the
code block's panel (raised, as the Inspector's ground under one is), in the theme's colors, type, and line width (node labels at the footnote size), laid out once per source and theme by the vendored renderer
(`apps/packages/Mermaid`, beautiful-mermaid-swift over ELK); it scrolls sideways when wider than the message, its copy
button and a selection's copy give its source, its header's toggle icon shows its source in place (as code, kept
while the message's view lives), and its expand button, or a click (a tap) on the drawing, opens it in the Inspector. A fence still streaming shows as code; one the renderer can't draw (an unsupported type, a
parse error) shows as code with a short note after its label. Neovim shows the source.

The Inspector: one part of a session looked into on its own, in a view that takes the whole window: the sidebar is
hidden and the conversation is under it, still watched (`SessionInspector`: the session and what it inspects: a
diagram, a file of the session's checkout, `InspectedFile`, or the whole diffs of the change a question is about, whose
long lines wrap). It's pushed on the detail column's navigation
stack, so the system's back closes it (iPhone's button and edge swipe), as do its bar's back button, Esc, and ⌘W;
showing another session closes it too. Its bar (on the Mac the window's top row, level with the traffic lights) has a
quiet back button, then the kind's own: a diagram has its switch in the window's middle (Diagram | Source, ⇥) and its
copy at the end, drawn as the back button is (⌘C). The diagram opens at its natural size, the message's, from its top-left
corner: centered while it fits, panned by dragging (on the Mac, with the mouse) or scrolling when it doesn't. A pinch
zooms it out to the whole diagram in view or in to 4×, and a redraw keeps the zoom and the pan. The bar's
controls never take keyboard focus: every one has its key. It isn't a modal, and has its own keymap context, so
a later kind can give Esc its own meaning. The prompt box gives up focus while it shows. A file has its
name in the bar's middle, over its folder and, for a diff of only one list, Staged or Unstaged; a button before it brings the explorer over
it, and its switch is at the end: File | Diff (⇥), each a symbol with a small label (`PitonNestedSegmented`). On the Mac and
the iPad the chosen Diff holds its layouts' switch, Side by Side | Inline (⇧⇥); the iPhone's diffs are inline. A diff
opens as `[workspace.explorer] diff_layout` says for the device: `auto` (unset too) is side by side when the window has
room for two columns of 72 characters, else inline; `side_by_side` and `inline` are fixed. Switching it holds for every
file until the app quits or the setting changes (`ActionHandler.diffLayout`). ⌃↑ and
⌃↓ scroll the file 15 lines, as ⌥⌘↑ and ⌥⌘↓ do (macOS keeps ⌃ with an arrow for Mission Control until that's turned
off), gliding as the session list does (`KeyScroller`).
The file shows whole, with line numbers, in a centered column at most 120 characters wide (`PitonCode`'s `.page`), a hairline
down each side once the window is wider, as an
inline diff does; side by side (each change's removed lines beside its added ones, hatched where one side has none) takes the whole width. The diff is of
the list the file was opened from, or, from the files, of everything uncommitted: a file with none says it's clean. It opens
with 3 unchanged lines around each change (`DiffFolding`): a click on a fold opens it whole, and on the Mac and the iPad the
bar's Show More Context (+) and Show Less Context (-) change the lines around every change by 5, never below those 3, the second closing opened folds too.
The line at the top stays there. It lasts while the Inspector is open. ⌘C
copies the file's text; on a diff, only what's selected.

The explorer: the shown session's checkout, over the window (`Explorer`, `ExplorerPanel`). It has two modes: Files
(⌘E), every file Git tracks or would, and Changes (⌘D), an Unstaged and a Staged tree (the index against the working
tree, `HEAD` against the index), a file changed in both listed in both. A changed file has its status letter in either
mode (in Files, against the last commit), and in Files a closed folder with changes in it a dot; the statuses arrive after
the files, which don't wait for them. The field over the tree searches the mode's files by name or path (`FuzzyMatch`, a
word counting most in the name): the matches replace the tree, best first, at most 200, and clearing it (Esc) goes back to
the tree at the selected file. On the Mac the field has the keyboard from the start. Its header is laid out as the
Inspector's bar: the modes' switch, the previewed file's title (`FileTitle`), and close. The tree is beside a preview of the selected
file's first lines or its inline diff; ↩ or a double click opens it in the Inspector and closes the explorer, at once on the Mac and the
iPad (nothing slides or fades: the panel, the sidebar, and the Inspector together kept the main thread busy): closing the
Inspector is back to the session. ⌘E, ⌘D, and the bar's button bring it over an open file, which is selected in either mode, its
folders opened: another file opened from it takes
that one's place in the Inspector, and Esc goes back to the file (`OpenExplorer`). The iPhone shows the tree alone, in a sheet: a tap opens the Inspector, and diffs are inline only. It needs a
live session, belongs to it as an Inspector does (showing another session closes both), and reads the checkout when it
opens, when its mode changes, and when it's brought over a file, never by itself. Its keys (the arrows, ↩, ⇥, and the Inspector's scrolling keys for the preview; ← and → are the search field's while it has text) are its own, as an
open menu's are (`OverlayKeys`); the actions that open it are the keymap's, and in the session's and the chat's "…" menu.

**App control** (the pi package's `app-control` extension). An agent opens an app, sees it, and acts in it, in any session and with no
Piton window open. The Simulator runs in the session's sandbox, from pi's process; the browser is the daemon's (below).

- **A screen, not an app, in the tools' names** (`view_screen`, `close_screen`): "app" in a tool's name is the project's
  (`start_app`, `stop_app`, "Project apps"). `stop_app` ends what the user is trying; `close_screen` closes only what the
  agent opened.
- **One set of tools for every kind of app.** Seeing, pressing, typing, scrolling, dragging, and reading the output are the same for an
  iOS app and a web page; each kind only adds the tools that open it and what only it has. A kind of app is a `ControlledApp`. An
  action's targets are `target.rs`'s, in its result's details.
- **References, not descriptions:** each list of elements gives each a new reference, and only the newest list's work. An action reads the
  screen again and finds the element by its role, name, and identifier. One of several alike is refused once any of them moved.
- **The call is never trusted.** SimulatorKit takes a touch that goes nowhere without an error, and has after Xcode updates. So the screen
  before is compared with the one after, and the agent is told when nothing changed.
- **The Simulator** (`simulator/device.ts`) is one device in a device set of the session's own, in the temporary folder. A native helper
  (`simulator/native/host.m`) owns the folder: it holds a lock on it, and when its input ends, however pi ended, it shuts the device down
  and deletes the folder. At its start it deletes the folders nobody holds, so one that was killed is cleaned up after by the next. The
  daemon ends a session's processes with a second's notice, enough for the shutdown to be under way: CoreSimulator then finishes it.
  At the end of a run it only shuts down, so the next one starts in seconds with the app still there.
- **Private interfaces are in `simulator/native/` only:** the elements and touches (`host.m`), the keyboard, which runs inside the Simulator
  (`guest.m`), and the apps' sandbox (`contain.m`). They're built with the Mac's own Xcode at a session's first use: what they talk to
  comes with it, and a keyboard for the Simulator needs its SDK. Each part is checked as it's attached and fails on its own.
  Booting, installing, launching, pictures, and logs are `simctl`'s.
- **An app is contained** (`simulator/containment.ts`). CoreSimulator starts a Simulator's apps outside the session's sandbox, so a library is
  loaded into each (`DYLD_INSERT_LIBRARIES`, set for the whole Simulator with `launchctl setenv` right after its boot; set for the boot itself
  it hangs) that applies a profile before the app's code runs. The profile closes writes outside the device set, reads of home folders,
  volumes, and temporary folders, every Unix socket but the Simulator's own, launching apps, and Apple Events, and carries over what the session can't
  read, whether it may connect anywhere (one closed port or host closes the app's network whole), and whether it may listen on TCP. The daemon
  says so from the policy the session started with (`sandbox_limits`); resolving it again in the sandbox would start a login shell and look
  for keys there, each a block the user is told of. No answer, no app. It keeps app control from giving an agent more than its session
  has. It's no wall against an agent that runs `simctl` itself ("Agent access", the known limits).
- **For later:** the panel's live picture has to come from the daemon, since the framebuffer needs a kernel service no sandbox opens.
- **A web page** (`page/`) is in Chrome Headless Shell, driven by Playwright over Chrome's DevTools protocol. `PageApp` gets a browser
  context and knows nothing of who started the browser, so the Mac app's own view can bring a page to the same tools. CEF, the one
  candidate that can also be drawn in a Mac app, isn't the agents' browser: without a window, a page that opens another freezes once
  a DevTools client attaches to new pages before they run, as Playwright does (chromiumembedded/cef#4308), and its security fixes
  come later.
- **The daemon starts it** (`agent/browser.rs`, `browser/process.rs`), where the session's commands run (`session/task/browser.rs`): from
  pi's own process it could read pi's logins. Its sandbox has besides, and no other has: its program, a folder of its own, and one
  Mach service name its processes find each other by (`Policy::own_services`), without which Chromium ends as it starts. Chromium's
  own sandbox is off there, since sandboxes don't nest, and on in a host session. Its environment has none of the session's variables.
- **`browser_open`** on `agent.sock` says nothing but that one is wanted. Its connection tells the download's progress, then that the
  browser is ready, and from then on carries DevTools' messages both ways, one a line: no port is opened that another session could
  connect to. The browser lives as long as the connection, and its folder goes with it.
- **Its network** is the session's: direct where the session may connect anywhere, else through the gate with a user of its own, which
  Playwright signs in as. This Mac's addresses never go to the gate, as `NO_PROXY` has it for commands. It's never told of fnox's proxy.
- **Which version** (`cli/src/browser/`, `daemon/browser.rs`): Chrome's current stable one, from Google's Chrome for Testing listing,
  downloaded when the first page is opened, once for everyone who asks, into the state folder's `browser/<version>/`. A version gets
  that name only once it's whole and loaded an empty page on this Mac. With one there, the page opens at once, and a newer one is
  looked for in the background when the last look is a day old. Google publishes no checksum and doesn't sign the program, so trust
  rests on the connection to its host, the size it states, and the archive's own checksums. The daemon's start and each look delete
  the versions before the newest that no process runs.
- **What a session's pages store** is kept in pi's memory between its runs (`SessionBrowser`), never on disk outside the browser's folder.
- **Elements** come from a script in each frame, with the role and name Chromium computes. A target's bounds are in the page, as a
  comment's are, so what's shown has an `origin`, and each element the part of it that's seen.
- **A call in words** (`CallWords`, `__lib/tool-view.ts`, `session/tool_view.rs`): `{"target": {"ref": "e12"}}` says nothing to the user,
  so a tool's result may say what its call was about and what came of it. The core shows them as the call's input and summary.

**Previews** (`cli/src/previews/`, PitonKit's and PitonUI's `Previews/`). An agent shows the user a mockup with the pi package's
`show_mockup`, and the user looks at it in the Review Panel. In code it's a preview: a review is one of code.

- **A preview** has a title and numbered revisions, each with one to six named variants. The same title shown again in a
  session is a revision; another title, another preview. What a variant shows is a sum type (`previews::Content`), an HTML
  `page` its only kind.
- **Kept by the daemon:** its tables are `previews` and `preview_revisions`, its pages files in the state folder's
  `previews/<folder>/`, one random folder per revision, written before its row; a folder no row names goes at start. The
  agent's later edits to its file change nothing. It's deleted with its session, and moves with a chat that goes on in a new one, as a
  flag does. Its project is always its session's: one that moves to a session of another project gives up the item it was for.
  What a session shows while it's being deleted is refused. pi's process reads the agent's files, in the session's sandbox, and sends their text (`preview_show`): the
  daemon opens no path an agent names.
- **Noticed:** a session's entry has `previews {newest: {preview, revision}, unseen, changes}`. The
  conversation has a card for it under the tool calls' block (`ToolRun.previews`, calls a `codemode` script made too), and the
  session's heading a button, with a dot until every preview's newest revision was opened on some device.
- **It opens by itself** (`ActionHandler.newestMockupChanged`) when the user is looking at its session and the panel fits beside the
  conversation, with nothing over it; what came while they were away from the app opens as they're back, unless another device
  opened it. The focus stays where it was.
- **An open panel goes on to a new revision** of the mockup it shows (`PreviewPanel.loaded`), on the variant of the same name: it usually
  answers the comments just sent. The focus, the size, and the place stay, and where the focus is doesn't matter. It stays, and offers the
  newer one, where that would interrupt the user: they're choosing a part or writing a comment, the shown revision has unsent comments,
  or they went to an older revision themselves (`PreviewPanel.Following`). Once that ends nothing moves by itself: the next revision to
  arrive does. It waits for the user to look at the session (`ActionHandler.previewsLookedAt`), since a shown revision counts as seen on every
  device. The last page stays on screen until the new one is painted, unlike when the user switches: it would be under another's name.
- **The panel** (`PreviewPanel` what it shows, `PreviewPanelView`) is the session's, beside the conversation or over the whole window. The
  window's root draws it (`RootView`), over the sidebar too, which never changes for it. It's one view in one place either way, so its
  page isn't loaded again.
- **The room** (`PreviewPanelSplit`, which has the numbers): the conversation keeps the width it has without the panel, next to the sidebar and
  without the widgets, and the panel has all the rest. Without room for that the panel narrows first, then the conversation, then the
  panel again. What the user resized them to is kept per device, both widths: the same order holds for it.
- **Where it is** (`PreviewPanel.Place`): one that's beside the conversation goes out of sight while there's no room for it, and comes back
  once there is (`ActionHandler.roomMeasured`). One the user opened where there's no room (an iPhone, a narrow window) covers the window until
  there is. One the user gave the whole window keeps it.
- **It slides** (`PanelSlide`) in from the right, and the conversation moves over for it and back. The conversation is laid out in its new
  place at once and only drawn on the way: its rows are measured once, not at every step. The panel slides as one, whatever loads in it
  on the way (`geometryGroup`).
- **It loads** each time it opens: closed, it keeps no page and no web view. A web view is plain white until its page's first frame,
  which comes after WebKit says it's loaded, so the page shows once it's painted (`PageReader.painted`), fading in where nothing was. A
  spinner comes only after half a second.
- **Sizes:** the panel's own, or a device's screen (`PreviewSize`): the page lays out at exactly that width, so its breakpoints
  apply, and is scaled down to fit, never up.
- **Focus:** beside the conversation the prompt box keeps the focus, until it's moved ("Keyboard", the focused area). Covering it, the conversation isn't in front, as under the
  Inspector: none of its keys, its question's included, does anything. In the mockup (a click, or ⌃⌘↩) what's typed is the page's,
  which can't take the focus by itself. While the keys are the panel's, `focused_review_panel` is on the focus path.
- **Esc** goes back a step: out of a comment, out of the page, out of the whole window. It leaves the page only when the page has no
  use for it (`PageReader.escaped`): nothing was open there that it closes, and the page neither took the key nor changed anything
  with it. A mockup closes its own menu by Esc without saying so, so what changed is looked at.

**Comments** (`previews/comments.rs`, `daemon/preview_comments.rs`). The user points at a part of a mockup and writes about it;
the agent gets the comments together.

- **A comment** is on one revision's variant, at the size it was looked at in, about a **target** (`target.rs`): an element, by what
  names it and a selector, or a position. The target is its own concept: an agent's action ("App control") uses the same, and a
  walkthrough's step is to. Its number in the preview never changes: its pin, the message, and the agent's answer all use it.
- **Drafts are the daemon's** (`preview_comments`, each with a picture beside its revision's pages), saved a moment after the last key,
  so they outlive the panel and the app. A session's `previews.changes` counts every change, so each device reads them again.
- **Sent,** they're one message from the user (`SentBy::Comments`), with their pictures in order. It takes the prompt box's path but not
  its place: the box's draft, and a queued message open in it, stay. Its id comes from the preview's count of changes, so a send
  repeated after a lost reply arrives once. What's being typed is saved first, and nothing is sent when it can't be.
- **A message the agent never gets gives them back** as drafts ("The queue").
- **Answered:** `show_mockup`'s `addressed` says what the agent did about each, shown beside it from then on. A number that isn't a sent
  comment's refuses the whole call, before anything is kept.
- **A pick** (`pick_variant`, `agent/preview_picks.rs`): the agent needs one variant chosen. It's an input question (`Ask::Pick`) whose
  subject is the preview's newest revision, answered on its card or in the panel, with the drafts going along. It approves nothing.
- **Listed** in groups, seen from the shown revision (`PreviewComments`): its own, from newer revisions, to check from earlier ones
  (answered here or later, unanswered, unsent), and older, folded. So an unsent one is always in view. Its pin is filled until it's sent, then
  an outline. The next and previous comment go by revision, not by the list, which another shown revision groups anew.
- **Beside the page or below it** (`PreviewCommentsPlace`, which has the numbers): from the room and the size looked at, never from the
  comments, so nothing moves while one is typed. At a device's size, only where the page isn't drawn smaller for it; at the panel's
  own, from a width on; below wherever the panel can't be beside the conversation.
- **In the panel** (`PreviewCommenting`): comment mode puts a view over the page that takes the pointer (`PagePointerView`), so the page
  gets no clicks but still scrolls. Choosing and writing have the keys as the focused mockup does. The row being written stays one row
  while its comment gets its number, or it would lose the caret.

**Reading a contained page** (`PageReader`). What's at a point, the next element for the keys, where the pins go, a picture, and an Esc the page has no use for come from
a script world of Piton's own (`WKContentWorld`). The page sees neither it nor its globals, and changing the DOM's functions changes only
the page's own copies (`PageReading`, in its tests). The app calls in and gets JSON back; there's still no message handler, so the page can't call
the app. Pins follow by a call that returns once something moved. What comes back is the page's word: the app decodes it into a few types,
and the daemon cuts each to one short quoted line before an agent reads it.

**A mockup's page is contained** (`PageIsolation`). It's an agent's code running in the user's app, outside that agent's sandbox:
a page with a network would be a way out of it. Each limit covers what the others don't, as tried in a real web view
(`PageIsolationTests`):

- a scheme of its own, whose handler answers one address with the page; no file or web origin;
- a content security policy in that answer's headers: only what's inline loads;
- content rules that block every other load: the policy lets `<link rel="preconnect">` connect;
- navigation refused but within the page, and so are forms, new windows, and downloads;
- Lockdown Mode for the page: no WebRTC, which the policy and the rules don't cover, and no WebGL or WebAssembly;
- a proxy that isn't there: WebKit connects to a clicked link's host before it asks whether to go there, from outside the page.
  Only this device's own addresses are never proxied: such a connection opens and closes without a byte;
- a data store in memory for each page, no message handler, and no to what it asks the user for.

Without its content rules a page isn't loaded, and the panel says why.

Blocks sit apart, more around lists, quotes, tables, code, and headings than between paragraphs. Copy Response
appears only on the run footer ("⧉ Cooked in 1m 3s") and copies the final agent reply (`SessionModel.turnCopies`).
A steer does not end a run. Interim messages never get their own copy button, even in rebuilt history without
delivery tags. A user message's card, sent, pending, or queued, takes 85% of the column's width against its trailing
edge (`RowBuilder.userSide`); everything else takes the whole width. A sent one has a copy of its text as typed in its top-right corner. The app parses a message when its
text changes, one top-level segment at a time, so a streaming delta parses only the last segment. A user message
renders as Markdown too, each newline a line break (CommonMark's hard break), where the agent's single newline is a
space; so does a queued message, dimmed while it waits. The agent's header is pi.nvim's robot (Material Design Icons' `robot`, Apache 2.0, its notice shipped beside it),
"Agent", and the time; nothing in it animates. The run's line at the conversation's end carries the one live
indicator: its spinner, the verb, and "· thinking", muted, while the model thinks ("Cooking spaghetti… · thinking");
text being written and a tool running show right above it, so it doesn't repeat them. Notices and an agent message's error are rows by level (`PitonBanner`'s `.row`): the level's icon, the
message in readable text, the level's tint and a full-height marker, the icon on the message's first line. Consecutive tool calls form one block: agent text
(or an agent error) between calls starts a new block, and an agent message that only calls tools adds no break. It
takes two lines: its header (the number of calls as a badge, and the number that failed as a red badge when any did),
then where it stands (`ToolRunProgress`). A click or tap anywhere on the collapsed block expands it, and one on the
header collapses it again; a header that folds its card takes the card's padding around it too (`LineTap`). While a call runs, its tool and what it works on (a command, a path; for
`codemode`, its newest nested call) with its time ticking, and a light sweeping along the block's bottom edge
to the right, then back along its top to the left, and into its corners, in the theme's corner style (`EdgeLightView`,
Core Animation, as the spinner; with Reduce Motion it rests in the middle of the bottom), the marker in the accent. Once every call ended, what its calls
did (`ToolRunSummary`, from their `actions`): a clause per kind of action in the order each first shows, edits and
other tools named (three, then "+N more"), reads, commands, searches, fetches, and each MCP server's calls counted, a
review by its signoff ("Read 4 files · Ran 3 commands · Called GitHub 5 times · Edited view.rs, runs.rs · Used
publish_plan · Review: approved"), in the dim color, the marker dim, and at the right edge, where the running time was,
the calls' times added up (`ToolRunSummary.duration`, as precise as a row's): failures show in the red badge, and each
call's time in its row. A
run stopped mid-call reads "Stopped · …" in the warning color. Expanded, in a container that scrolls past 60% of
the conversation's visible height, each call is a row: a status dot, the tool, what it works on, and its `summary`
and time, finer under 10 seconds ("exit 101 · 9.2s", "42 lines · 52ms", "+1 −1"), with a hairline between two calls
when either is open; a row opens to the call's full view by kind, as pi.nvim does: `read`
its path; `bash` and other tools their input and output, collapsed to the first input line and the last output line
when longer; `codemode` its script (10 lines), its nested calls (status, name, arguments, duration, error, and under a
call the view it declared: a review's signoff, counts, and findings, as below, without a card), and its output (5
lines), likewise; `edit` and `write` their path and diff in `PitonCode` (the first 20 rows until expanded).
A call that declared a view draws it instead of its kind: a review shows its signoff as a badge with its findings'
counts and each finding with its severity badge, id, and title, opening to its problem, use case, impact, resolution,
and any decision it needs. One place (`RowBuilder.callView`, `Session/ConversationList/ToolRows.swift`) picks the renderer: the declared
view, else the call's kind. A
block keeps its expanded state while calls join it, including when an earlier history page continues it. PitonKit
groups the items (`ConversationEntry`) and works out a block's progress (`ToolRun.progress`) as they change; the views
only draw them. Durations read as the core words them (`Durations`, pinned to `runs::human` by the `durations.json`
fixture). The grouping rule is the core's
(`cli/src/session/entries.rs`, which counts windows by it; "Window" under "Session view"), and PitonKit's tests check
it against the core's `entries.json`. The composer is a multi-line field: on a hardware keyboard (Mac, iPad),
Return sends (steers while the session works), Option+Return sends (a follow-up while it works), and Shift+Return
breaks the line; ↑ in an empty box opens the queued message closest to it. The on-screen keyboard's Return breaks the
line and the send button sends. The queue ("The queue") shows after the conversation's items, drawn as pending: a
"Queued · N" divider ("Paused · N" in `queued.paused.color` after an abort), then each message with a dashed outline
(`queued.border.color`, `queued.border.dash`), no fill, its text in `queued.text.color`, and its Steer or Follow-up
badge with a short state (next turn, after this run, paused). Its menu has Edit, Send Now (only while the agent is
idle: the state's `sendable`), Switch, and Remove, behind its ⋯ button (no tooltip) and, on the Mac, a right-click on the
card (Piton's menu at the pointer, `pitonContextMenu`), as wide as its widest entry (`MenuWidth.actions`); the one open in the prompt box shows `bubble.and.pencil` in the menu's place,
a plain indicator. Images show as thumbnails under a count
(`photo.on.rectangle.angled`, "N images"); pi's notes for the model about resizing or converting an image (`[Image:
original WxH, displayed at …]`) are hidden. A clicked image opens at its natural size in points (pixels over the
screen's scale), fitted to 80% of the screen's visible area on the Mac and to the whole screen on the phone. Both show
it the same way: one viewer over a dimmed backdrop, holding the message's images, with a counter ("2 / 3") and a close
button on top. On the Mac the viewer covers the whole screen in a borderless window above everything, so stepping
swaps the image in place; the image is centered across and a little above center vertically, but never higher than a
full-size (80%) image, which sits exactly centered. ← and →, or the arrow buttons at the screen's edges (shown for more
than one image), step through the images; Esc, ⌘W, the close button, or a click
outside the image closes. On the phone the viewer covers the app: swipe across to page, pinch or double-tap to zoom,
tap to hide or show the controls (counter, close button, status bar), swipe down to close, as in Photos: the image follows
the finger and shrinks a little while the backdrop and controls fade in place; released far or fast enough, they vanish
where they are and the image carries on off the bottom. Images are shown as pi stored them: pi shrinks an image
larger than 2000 × 2000 px or 4.5 MB (base64) before the model sees it and keeps only that copy (`images.autoResize`,
a model's `inputLimits.images.resize`), so a Retina full-screen screenshot opens at about 40% of the Mac's screen.

Look: design tokens and themes (#497). Views take every color, font, size, spacing, and shape from the theme in their
environment (`PitonUI/Sources/Theme/Theme.swift`), never constants. A token is a named, typed value (color, length,
number, font family, font weight, keyword) with a default; most defaults derive from other tokens (`{font.body.size} * 0.25`,
`{color.ink} @ 0.58`, `lighten({color.surface.base}, 2.75%)`, `mix(...)`), so sizes follow the body size and colors
follow a few base colors. The token catalog is the daemon's (`cli/src/config/model/theme/tokens.rs`).

Names follow one scheme, shared with the author's other apps: `color.surface.base/raised/overlay` (three steps up
from the background), `color.text.primary/secondary/tertiary`, `color.border`, and a role per meaning,
`color.<role>.fg/fill/on-fill` for accent, success, info, warning, and danger (on regular surfaces; behind a filled
element; on that fill; `fill` follows `fg`). Type is `font.body.*` and `font.mono.*` plus a size per Dynamic Type
style, shared by every screen, and a size per role: a kind of text the user sees, named for where it is
(`session-list.card.title.size`, `session.widget.text.size`, `conversation.message.text.size`,
`conversation.code.text.size`, `menu.row.text.size`, `settings.text.size`; small uppercase labels everywhere are `font.label.size`), derived from `font.body.size`
so it can change alone; the built-in theme sets the Mac's session names and widget text a point smaller. A role's other texts (a widget's values, a message's headings, tool output) and the
icons beside them keep their proportion to it; spacing stays on `font.body.size`. The apps resolve every style and
role into `Typography` once per theme (`TextSize`). Spacing `space.*`, the corner style `shape.corner` (`chamfer` or `round`) with each style's sizes
`corner.chamfer.*` and `corner.round.*` and the sizes in effect `corner.*` (they follow the style and are never set),
and controls `control.<part or state>.<property>`
(`control.disabled.opacity`). Components add `<component>.<part>.<state>.<property>`.

Every button that draws itself is a `PitonButton`, and `ButtonColors` says how each look is colored, enabled and
disabled. A disabled button with a surface (filled, outlined, a prompt box's) is neutral whatever its role: tertiary text
on a muted (`prompt.control.background`) or raised fill, since fading it blended its text into its fill. One without a
surface (text or a symbol alone) fades by `control.disabled.opacity`.

- **A theme is the whole look:** a file in `~/.config/piton/themes/<id>.toml` that sets any tokens (fonts, sizes,
  shapes) and holds palettes, its light and dark colors. Only palettes set colors, so switching between light and dark
  changes only colors. A theme extends another (`extends`, else the built-in `piton`) and sets only what it changes; a
  token it skips comes from the chain, ending at the tokens' defaults. A value can be per device section.
- **The built-in `piton` theme** is Graphite (a dark gray canvas #272B30, panels #2D3238 and #34393F, neon cyan as
  the only accent, green for done, red for errors and stopping, yellow for needs-input and the host runtime) and Midnight
  (near-black #0B0C0E, panels #15181B and #1A1D21; its pickers and menus keep darker steps of their own), both dark, and Light: near-black ink #14171A on a cool gray
  canvas #E8EBEE with lighter panels, the accent and status colors deepened to about 5:1 against the canvas (cyan
  #006E86), white text on an accent fill, and no glow on status dots. With no choice the apps follow the system:
  Light, or Graphite. Its corners are rounded: 5 pt on controls, overlays, and panels (`chamfer` brings back
  the cut-corner look, cut 6, 8, and 9 pt).
- **Choosing** (`config.client.toml` `[appearance]`, each per device): `theme`, `mode` (`system`, `light`, `dark`),
  and `light_palette` / `dark_palette` (unset: the theme's default). A theme with palettes of one appearance only uses
  them for both, so a dark-only theme stays dark.
- **Overrides** in the same file: `[appearance.tokens]` for every theme (no colors), `[appearance.overrides.<theme>]`
  `tokens` and `palettes.<palette>` for one theme. The text and code fonts are the every-theme overrides of the two
  font family tokens, and Settings > Appearance's Shape section (corners chamfered or rounded, and each size: controls,
  overlays, panels) the every-theme overrides of `shape.corner` and the sizes of the style in effect
  (`corner.chamfer.*` or `corner.round.*`); switching style shows that style's sizes. Unset, the theme's apply.
  Every other token shows in Settings > Appearance as the theme in use draws it: a row per area (the token catalog's
  `group`), under Sizes and Layout or Colors, opens the area's page, each token by its `title`, the common ones shown and the rest under Advanced (the catalog's
  `advanced`). A row shows its value (the
  user's override, else the theme's) with the control its type takes: a hex field and a swatch that opens the
  system's color picker (the Mac's color panel, iOS's color sheet), the number control, or a select of names; an
  expression shows as its text. A change writes the override, per device through its scope column, and Reset removes
  it: for every theme (`[appearance.tokens]`), as Fonts and Shape do, or for a color, the palette it's in. When the
  theme draws light and dark with two palettes, a switch in a color page's head picks which one's colors it
  shows; it opens on the one in use, writes nothing, and keeps its choice from one color page to the next. Overrides for other themes and palettes do nothing on this device and aren't shown; a row
  whose token the theme in use also sets for itself says that value wins.
- **Resolution** is the daemon's: per token, the user's override for the theme (or palette), the every-theme override,
  the theme's chain, the default; references, functions, types, and cycles checked. Each client gets its device's
  resolved theme (both palettes) in `daemon.state` and caches it for offline start; the app picks the palette for the
  system's appearance. A selection that can't be resolved is reported and the app keeps the last good theme. The
  apps' look before any host is the built-in theme as the daemon resolves it, bundled with PitonKit
  (`Resources/built-in-theme.json`, written by the daemon's tests).
- **Contrast:** every built-in palette keeps WCAG's ratios (a test over `theme/contrast.rs`'s pairs: text 4.5:1 on
  every surface; the accent 3:1; status colors 3:1, accepted below 4.5 since one color serves text, icons, and borders;
  text on fills 4.5:1; a field's resting outline 1.75:1 and focus ring 3:1; each code color 4.5:1 on the base, raised,
  and overlay surfaces). A user's theme that falls short is used, with a warning in Settings > Appearance.
- **Code colors:** one `color.syntax.<meaning>` token per meaning code is tagged with (see "Code highlighting"), in
  every palette. The colors are Draftist's code theme: the dark palettes share its dark set, Light uses its light
  set; variables are a warm beige and modules a teal, deepened in Light. Plain code is the primary text color.
- **Selection** in lists, menus, and pickers is a neutral wash of the ink (`row.selected.background`), inset from the
  list's edges (`row.inset`), with corners concentric with its overlay's when the gap allows (`row.radius`). Only the
  keys select; a click or tap runs the row. The pointer shows a fainter wash (`row.hover.*`), and only once it moves
  over a row: a still pointer where rows appear or shift (results arriving, a folder opening) hovers nothing.

Three type voices: small uppercase letter-spaced labels and data in the code font, content in the text font. The text
font as default and the roomier reading line spacing apply to the session list and conversations, not to Settings.
Liquid Glass stays on system chrome (bars, menus). A bar's item can drop the glass behind it
(`sharedBackgroundVisibility(.hidden)`): the session list's New Session and Command Palette are Piton's glyphs with no
glass behind them. The apps draw no system alerts: every question is a `PitonDialog` (see "Modals close with Esc and
⌘W").

Fonts (Settings > Appearance): a text font and a code font, each the system font or any family available to the app,
scaled with Dynamic Type; they apply over any theme, with the text size they derive from. Each is set through the host
(`config.client.toml`, for every device or per device section, cached in the resolved theme for offline start). The
host keeps only the family's name; the font itself is each device's own, and Settings says when this device lacks the
one its section names. A theme names families in order of preference, and a family a device lacks falls through to the
next, then the system font. The Mac lists its installed fonts. On iPhone and iPad, fonts the user owns
(a paid one like Berkeley Mono can't be bundled) are imported from .otf/.ttf files: copied into the app's Application
Support and registered for the process at launch. Fonts installed system-wide through configuration-profile apps need
the "Use Installed Fonts" entitlement, which the app doesn't have.

Keyboard and actions (#218): every operation that has a shortcut is an action (`AppAction`, `PitonKit/Keyboard/`), and
menus, the command palette, buttons, and shortcuts all run it through the window's `ActionHandler`. An action declares
its title, the context it runs in, and its devices (a Mac-only one isn't offered, bound, or shown on iOS); every
decision about one is an exhaustive switch, so a new action needs all of them before it compiles. Keys aren't part of
an action: the keymap binds them. The model follows Zed's (and Kiddo's planned keymap).

- **Contexts follow focus.** `app` is the window; views inside it add theirs while keyboard focus is inside them:
  `session_list`, `conversation`, and `prompt` (a prompt box, under `conversation`: Models ⇧⌘M and Attach Images ⇧⌘U open its
  model control and file picker as a click does, and Change Model and Change Thinking Level, unbound, open the model
  control in Main's lists; Select Images ⇧⌘I focuses its images; Expand or Shrink Prompt ⇧⌘↩). Inside `prompt`, only a prompt creating a session adds `new_session_prompt` (Change Checkout ⇧⌘C and
  Change Runtime ⇧⌘R). `find`, also under `conversation`, is on the path, innermost, while the find bar is open or a search result's words are marked, whatever has the focus, and `find_bar` inside it is the bar's field. `question`, under `conversation`, is the question's while it has the keys, and `question_rows` inside
  it while none of its text fields is typed in, so its keys can be letters and digits. Other
  contexts are the Inspector's, one for each kind it shows (`diagram`, `explorer` for a file, and `changes` for a question's: its own name is
  internal, so no key or label says it), active while it shows whatever focus says. Each kind has its own form of the shared
  actions, with the same keys (`SessionInspector.Actions`: close on Esc, the other view on ⇥, where there's one; ⌘W closes it, and on the Mac
  ⌘C copies what it shows unless text is selected (then the Edit menu copies the selection), both before the window and
  Edit menus), and `picker` (any picker) with
  each picker's own inside it, from its page while it's the topmost modal: `session_picker` (⌘T), `project_picker`,
  `tracker_picker`, `worker_picker`, `command_palette`, `session_action_picker` (⌘K); `review_panel`, while the Review Panel shows: beside the
  conversation right under the window, so the conversation's and the prompt box's keys win, and alone with `focused_review_panel` inside it
  while it covers the window, its mockup or its comments have the focus, or a comment is chosen or written ("Previews"); and `floating_panel`, while the floating panel is the screen in
  front, which the window puts under what has focus inside it (`[app, floating_panel, conversation, prompt]`), so its
  keys win over the window's. The tree is fixed in code (the daemon's `CONTEXT_TREE`, mirrored
  by `KeymapContext`); a diff view or picker adds a case under the context it lives in. An action can be bound in its
  context or any context inside it (Stop Session on `x` in the list).
- **The focused area** (`ActionHandler.focusedArea`) is one value per screen, the window's and the floating panel's: the sidebar, the
  prompt box, the widgets, or the Review Panel's mockup or comments (`FocusArea`). The prompt box has it until it's moved, and
  again when the area that has it goes or another session is shown. Its area is all of the conversation's column, whose keys work from
  there, on a screen without a box too; a message's text being selected is in it. What's typed in
  over the prompt box (a question, the find bar, a flag's note) is in its area and has the keys while the focus is there; a comment
  being chosen or written has them on its own, and is saved as the focus leaves it.
  Focus Left, Right, Up, and Down (⌃⇧ with an arrow) go to the nearest area by where they are on screen (`FocusMap`): a view takes part by
  `.focusArea(_:)`, which measures it, so nothing lists which is beside which. The mockup's is all the panel's room for the page, whatever
  size that has. Only what's in front takes part. An area with the focus has its plain keys (`AreaKeys`): ↑ and ↓ go
  through what it has, → and ← expand and collapse the sidebar's pile of shipped sessions, Esc goes back to the prompt box; a key the user bound there is the keymap's. Nothing in the sidebar (but its filter's field) or the
  widgets is the first responder then: the window's key handling has every key, and typing goes to the prompt box.
- **The outlined card and widget** (`ActionHandler.outlinedRow`, `outlinedWidget`, drawn by `tileFocus`) are where the keys are in the sidebar
  and the widgets. The card is apart from the open session (`selected`): moving it opens nothing. Each starts anew as its area gets
  the focus. An iPad's widgets are out of sight, so the key slides them in, as a modal whose keys are still the area's.
- **Action names** say where an action runs and what it does: `<context>.<verb>_<object>` (`app.start_session`,
  `project_picker.toggle_folder`, `explorer.close`), `app` for the window. The daemon's table (`ACTION_TABLE`) has
  each name and its one-line description, and refuses a binding in a block whose context the action doesn't run in or
  inside, naming where it runs; the apps' `AppAction` mirrors it (a test checks the names and their order against the
  daemon's fixture). The full list is in `docs/daemon.md`.
- **Row kinds:** a picker whose rows differ declares kinds (`PickerRowKind`: `project_picker` has `project` and
  `folder`, `tracker_picker` has `new` and `started`), each row says its kind, and each row action says the kinds it acts on. A key
  there can run each kind's own action (↩ continues on a project and opens a folder), so every action is named for
  what it does. Resolution takes the selected row's kind (`Keymap.resolve(_:on:kind:)`); a binding for one kind and
  one for every row layer by the same precedence, per key and kind.
- **The keymap is blocks.** `Keymap.defaults` is one list of blocks in Swift; the user's `[[keyboard.shortcuts]]`
  blocks in `config.client.toml` (all devices', sent in `daemon.state`, cached for offline start) are the same type. A block
  has an optional `context` (an array of names, matching when each is on the focus path in order; absent: the
  window), an optional `device` (`mac`, `mobile`, `iphone`, `ipad`), and `bindings`
  from a key sequence to an action's name or `false` (off), or, where rows come in kinds, a table from kind to either.
  A plain name of a row action binds the kinds it has. Several keys may run one action. Conditions beyond
  context and device (Zed's expressions) will be block fields.
- **A user's bindings of an action are its list of keys** (`Keymap.lists`): in that exact context, for that kind of
  row, they replace the action's defaults, and the most specific device level that binds it replaces the broader ones.
  So the file has only the user's own keys, and a default beside one is listed. A binding that can't run on the device
  makes no list there. `false` belongs to a key, not to an action's list: it swallows the key, where a replaced default
  is unbound and goes on to the menus and the focused view.
- **Precedence:** of the blocks matching the focus path and this device, the deepest context wins, then the more
  specific device (`ipad` over `mobile` over none), then the later block (the file's after the defaults).
  One resolution (`Keymap.resolve`) decides every key.
- **Defaults:** New Session ⌘N (it replaces the Mac's File > New Window), New Session from Tracker ⌃N, and in the
  current project ⇧⌘N and ⌃⇧N, Rename Session ⌃⌘R, Flag Session ⌃F (F for flag; it takes macOS's Emacs-style "move right" from text fields, as → does the same), Stop Session ⇧⌘⌫ (the live session in front:
  the floating panel's, else the one selected, after a confirmation), Command Palette ⌘P, Switch Session ⌘T, Search Sessions ⇧⌘F, Filter Sidebar ⌥⌘F, Find in Session ⌘F, Find Next ⌘G, Find Previous ⇧⌘G (in a prompt box that's Gates unless matches are marked; in `find_bar`, ↩ goes up and ⇧↩ down; Esc closes it or clears the marks), Session Actions ⌘K (as ⌘K in a picker lists the selected
  row's), Open Floating Chat ⌘J,
  Assistant ⇧⌘A, Project's Chat ⇧⌘P, in the window (Restart Session, Compact Context, Clear Context, Edit Chat Memory, Clear Sidebar Filter, and Workstream Chat have no key:
  the session's or chat's menu and the palette run them, and the Assistant binds Workstream Chat when the user asks). Each
  kind of flag has an action too, `app.flag_session_as.<key>`, with no key: the only action name with a part of the user's
  (`AppAction.flagSessionAs`), so it's in no fixed list; a binding whose kind is gone opens the panel as
  Flag Session does. In
  `floating_panel`, Open in Window ⌃↩ (from its prompt box too, before the text view's own line break); Review Panel ⌘R, and in `review_panel` its own on ⌃⌘ (docs/daemon.md) and ⌃↩ for the whole window and back, which is the floating panel's while that's open over it, with Send Comments ⌘↩ in `focused_review_panel`, so it never sends from the prompt box; Change Project ⌘O in the
  new-session flow (Refresh Credentials has none: it
  clears secrets and restarts sessions), Next and Previous Session ⌥↓ and ⌥↑, in the window (not the session list: on
  the Mac the prompt box keeps focus unless it's moved, and a click in the list never takes it), through the rows the list shows: drafts and
  sessions, a project's stopped sessions only while they're unfolded. Scroll Sidebar Up and Down ⌃⌥⌘↑ and ⌃⌥⌘↓, by the
  conversation's 15 lines, in the window for the same reason. Focus Left, Right, Up, and Down ⌃⇧ with an arrow, and ⌃⇧⌘ with one too: macOS's own
  shortcuts have ⌃⇧ with an arrow (Mission Control and Spaces, slowly) while they're on, and nothing has ⌃⇧⌘. In `prompt`, Send or Steer ↩ (`send_or_steer`) and Send
  or Follow Up ⌥↩ (`send_or_follow_up`), and Edit Last Queued Message ↑ (`edit_last_queued`), which runs only in an empty box
  with a queued message to open: otherwise ↑ goes on to the box (the caret). Cancel Editing Queued Message Esc
  (`cancel_edit`) runs only while a queued message is open in the box, as its Cancel does: otherwise, or while an input
  method composes, Esc goes on to the box. These two are the actions whose keys do. Insert New Line is
  ⇧↩ (`insert_newline`), in a question's text too.
  In `conversation` (so from its prompt box too), scrolling the conversation on screen: 15 lines up and down ⌥⌘↑ and
  ⌥⌘↓, one line ⇧⌥⌘↑ and ⇧⌥⌘↓, the latest turn's first and last agent response ⌥⌘← and ⌥⌘→, the bottom ⌥⌘B, opening or folding a long message ⇧⌘D, quoting the selected text ⌘. (period), and Stop Agent ⌃C, as in a terminal, while the agent
  works (in `question` ⌃C is Deny or Skip, and holding a key down never stops the agent, so the press that answered a question
  doesn't go on to). ⌘↑ and
  ⌘↓ stay the box's own (the text's start and end), ⌥↑ and ⌥↓ switch sessions, and ⌃ with an arrow is the Mac's.
  Answer Question ⇥ there too, only while the session asks something; in `question`, the rows ↑ and ↓ or ⇧⇥ and ⇥,
  Send Answer ⌘↩, Deny or Skip ⌃C, Go Back Esc, Flip Switch R, Unfold or Fold Details D and ⇧⌘D, and scrolling ⇧↑ and ⇧↓ (or Page Up and Page
  Down); in `question_rows`, Send or Choose ↩, Toggle or Open Space, Open and Leave List → and ←, and the answers by
  number, 1 to 9.
  In `picker`, Show Actions ⌘K, Show Menu ⇧⌘K, and Change Project ⌘O. In `session_picker`, Show ↩ and Open
  Floating ⌘↩. In `project_picker`, a project's
  Choose Project ↩, Empty Prompt in New Worker ⌘↩, in Source ⌥↩, Pick Tracker Issue ⌃↩, Empty Prompt in
  Existing Worker ⌥⌘↩, and Select Parent Folder ←; a folder's Open or Close ↩, Open →, Close ←. In `tracker_picker`, a new
  item's Start Session ↩ and Edit Prompt ⌘↩, a started item's Switch to Its Session ↩ and Empty Prompt in Its Worker
  ⌘↩, and the tabs on ⇥ and ⇧⇥ or → and ← while visible. ↩ in `worker_picker`, `command_palette`, and `session_action_picker`. Toggle Favorite, the copy and link actions, and
  the tracker menu's Empty Prompt in New Worker have no key.
- **Keys:** a chord is modifiers and one key joined by `+` (any order and case when read, written control, option,
  shift, command); a sequence is chords separated by spaces (`command+j u`). Keys are US-layout positions (names in
  `cli/src/config/model/keyboard.rs`), `f1`–`f20` included. On the Mac a key is matched by key code and shown with the
  character the current layout types there (`UCKeyTranslate`), so ⌘P is the same key on any layout. iOS can't
  translate a layout: it uses the US character with the system's automatic remapping, and recording maps the typed
  character back to a US key.
- **Sequences:** a prefix waits without a timeout, with "⌘J …" at the bottom of the window; Esc, a key that matches
  nothing, or a focus change cancels, and that key is dropped (`SequenceMatcher`).
- **Dispatch:** on the Mac a key monitor per window asks the keymap first and lets only unbound keys through to the
  menus and the focused view, so a context's `false` or its own binding always wins over a menu's shortcut. On iOS the
  window registers hidden shortcuts for the active first chords (a plain key only while its context has focus), and
  while a sequence is pending an invisible view takes first responder so typing can't reach the composer.
- **Issues,** shown in Settings: a binding outside its action's context or kinds, one whose first chord is the system's,
  a first key a focused field uses (`FieldUse`: one without ⌘, ⌃, or ⌥ that types, edits (⌫, ⌦, ⇧↩), moves (the
  arrows, Home, End, Page keys), or closes (Esc), in a context that holds text; ↩, ⇥, and function keys are free, and
  a key that moves, edits, or closes may go to an action that gives it back when it can't run), or a sequence that's
  both bound and the prefix of another active binding isn't bound. Settings says which of them it is.
- **Conflicts and shadowing** (`KeymapShortcuts`): a conflict is two actions on one sequence in one context and device
  level, at least one the user's (the later block wins), or a sequence that starts another in the same context (the
  later one is kept). Settings resolves them with Swap or Replace, and the result is written out, so a block needs no marker. A
  binding in a context over another action's outside it, on the same sequence or one that starts the other (⇧⌘K in the
  pickers and `⇧⌘K A` in the window), is shadowing: the deeper one runs there, the outer one everywhere else, which is what contexts are for (a
  picker's ⌘K over the window's): no issue, a neutral info mark on both actions' shortcut fields in Settings, the note in its tooltip. A user binding over a
  default in that default's own context is a change: the default shows turned off. No two defaults conflict (a test
  checks every path and kind).
- **Who owns a chord** (`ClientDevice.owner(of:)`): on the Mac no chord is the system's. A shortcut macOS or another
  app holds (⌘Tab, Spotlight, screenshots, Mission Control, a launcher's hotkey) never reaches the app, so the
  recorder can't catch it; a key that reaches the recorder is free, whatever macOS's defaults are, and is saved. The
  standard app-menu and text-editing ones (⌘Q, ⌘H, ⌘W, ⌘M, ⌘,,
  and ⌘Z, ⇧⌘Z, ⌘X, ⌘C, ⌘V, ⌘A) are the user's to take: the Mac's key monitor
  sees every key first, so a binding takes the key over, bound with a warning naming the command it replaces, and
  removing it gives the key back. No default does: the Find commands' keys are Piton's own Find's. The window's
  own keys (the find bar's ⌘W, a modal's Esc and ⌘W, the Inspector's ⌘W and ⌘C) are answered before the keymap whatever it binds. On
  iOS, where the window's shortcuts are registered with the system, ⌘Space, ⌘Tab, ⌘H, the screenshot keys, and text
  editing's keys stay the system's, so a binding on one isn't bound. System Settings' shortcuts aren't read.
- **Command palette** (⌘P; a toolbar button on iOS): a picker over what can run on the focus path it was opened
  from, each action a row with every shortcut it has there as keycaps; ↩ (`command_palette.run_command`) runs it.
- **Pickers** (`PitonPicker`, its state `PickerModel` in PitonKit): a search field over sectioned two-line rows,
  and a footer with the picker's own menu on the left (when it has one) and the selected row's primary action and
  its actions menu on the right. Every row and page-menu entry is a keymap action (`PickerAction.action`); a key runs
  what it's bound to on the page's context and the selected row's kind, and does nothing on a row without that action.
  A row action's place sets its default key only: first ↩, then ⌘↩, ⌥↩, ⌃↩, written out in `Keymap.defaults`. ↩ is a
  real binding: the field's submit runs it, and a click runs it too (the row's first action when nothing is on ↩); on
  the Mac ⌘-click and ⌥-click run the ⌘↩ and ⌥↩ actions (⌃-click is the right click). In ⌘K and the footer the
  actions bound to ↩, ⌘↩, ⌥↩, ⌃↩ come first, in that order, and every other keeps its declared place, bound or not.
  `picker.show_actions` (⌘K) lists them all, `picker.show_menu` (⇧⌘K) opens the picker's menu; both menus are as wide
  as their widest entry, between the theme's `menu.width.min` and `menu.width.max`, so entries read in full. Esc closes an open menu, else
  goes back a step (a step keeps its own query and selection), else closes; ⌘W closes. The topmost picker registers
  with the window's `ActionHandler`, which gives it keys before the modal stack, while it's the topmost modal; on iOS
  its chords are hidden shortcuts, a key whose action gives it back only while that action can run.
  Every picker and searchable menu searches the same way (`FuzzyMatch`): the query is split into words at whitespace,
  and a row matches when each word matches its title or one of its keywords (a session's project, checkout, and
  reference; a menu entry's second line and description), in any order: `piton setti` finds "Settings layout" in the
  project Piton. A word matches a text that has its characters in order, and counts where it scores best. The score
  is nucleo's (the matcher Zed's pickers use): points for each character, more at word starts and in runs, fewer for
  gaps, so scattered letters rank low. Rows with the higher total come first, then those with more words in the title,
  then the list's order. A picker highlights each word at its best match among the title and the keywords the subtitle
  shows.
- **Modals close with Esc and ⌘W,** every one: the palette, pickers (new session), sheets, the window's dialog
  (`ActionHandler.dialog`: the trust question, a new worker's protected files, Clear Context, Stop Session, Rename,
  Delete Session, Delete Worker, Refresh Credentials, a failure), a sheet's own dialog (the project History's delete
  question, `.modalDialog`), the image viewer. Each joins the window's modal stack where it's presented (`.modalDismissal`), and
  the keys close the topmost, before the keymap sees them; ⌘W closes the window only when none is open. A new modal
  joins the same way.
- **Menus** show each action's first single-chord shortcut on the focused path, recomputed as focus moves; on iPadOS
  they're what the ⌘-hold overlay lists. The palette and Settings show sequences too.
- **Settings > Keyboard** (`KeyboardSettings`, `KeyboardRow`; the Mac's and the iPad's): one list of every action on this device, grouped by
  context, under a head of two rows: the search, then the filter chips (All, Conflicts
  with a count, Changed) at the start and the scope switch (All Devices, or This Mac, iPad, or iPhone) at the end. The search (`KeymapSearch`) takes name words and
  key terms: modifier words (`cmd`, `shift`, `opt`, `alt`, `ctrl`), `enter`, `esc`, symbols (`⇧⌘`, `⌘R`), and a key
  named right after one (`opt w`); every name word must be in the title and, with key terms, one shortcut must have
  them all. Each shortcut is a field at the row's trailing edge with + to add one on the last line, and one row action
  by its state (`ShortcutState`, against `Keymap.defaults`): an untouched default × (turns it off), a turned-off
  default an empty field and ↺, one the user added ×, a changed default (a key of the user's where the action no longer
  has a default of that context, paired in order) ↺, which ⌥ held turns into × on the Mac and a swipe gives on touch.
  Reset's tooltip names the default. An edit (`KeymapEditor`) works out the action's whole list and writes the fewest
  lines for it over what it inherits. With All Devices it edits the list the shown key comes from, so a one-device key
  changes only there, and it never removes a key that isn't shown; Swap and Replace take a key only on the devices that
  get the new one. A click on a field or + opens a bubble above it, centered, with an arrow pointing
  at it (below when there's no room above), as Raycast's recorder (`PitonShortcutRecorder`, its keys
  `ShortcutRecorder`): a stage with the keys typed as large keycaps (up to three chords in a sequence) and one line on
  what they'd do when that's worth saying; before any key, the stage cycles through examples that teach the rules, each
  a sentence around its keys ("Press ⌘ K / for a single key"; a combination, a sequence, ⌫ taking back a key).
  Keycaps are a step over the raised surface, without an outline, with tertiary text (`keycap.*` tokens); on an
  overlay (a picker's footer, a menu, the palette), which is lighter, a tint of the foreground with secondary text
  (`keycap.overlay.background`, `keycap.overlay.text.color`), so they stay visible there; and a
  sequence's steps have a dim arrow between them, here and wherever shortcuts show; as in the system's grouped lists, a
  settings panel, a field, a keycap, a menu, and the palette or a picker read by their fills: each one's outline token
  defaults to its own fill (`section.border.color`, `field.border.color`, `field.raised.border.color`,
  `keycap.border.color`, `menu.border.color`, `overlay.border.color`), so it shows none until a theme sets a color.
  Fills are relative to what they sit on: a field on the page is a step up from it (`field.background`), one on a
  raised panel a step down into it (`field.raised.background`; in Midnight, whose panels are near black, a step up), as the Environment widget's boxes in their card. A
  panel's rows, a widget's, a menu's groups, and a picker's footer are split by the fainter `color.separator`. A toggle
  in the bubble's top-right corner (`ellipsis.rectangle`) records ↩, Esc, ⌘W, and ⌫ as keys from then on, at any
  point in a sequence; the × beside it closes the bubble and keeps the shortcut as it was. What the keys would do (a refusal, a conflict, a shadowing note) is a centered chip in its
  role's tint and the theme's shape (as the connection's status chip), over the stage's lower edge, so neither the
  keys nor the bubble move. The bubble is 360 pt wide and widens only when its footer or that message needs more; a
  line short of both edges, as a widget's, separates its footer; its outline is
  `menu.border.color`, its own fill by default. The footer has the context over the action's name on the left, and on the right
  what closes it ("Done ↩ or Esc" when that sets the keys, else "Close Esc"), then a conflict's "Swap ⌘↩" and "Replace ⌥↩"; the bubble's controls, and the rows' × and ↺ (neutral; a changed default's ↺ says how to
  delete it instead), show a fill under the pointer. The field keeps its shortcut until the bubble closes, and the app's shortcuts are suspended
  meanwhile. Closing the bubble sets the keys it shows: ↩, Esc, ⌘W, a click outside, the window losing focus. Only its
  × drops them, as Apple's guidelines have it for popovers (a dismissal saves; an explicit cancel discards). Nothing is set on each press, since a sequence's first key may be another action's. With no keys, a
  refused key, or a conflict without an answer, closing changes nothing. A plain ⌫ takes back the last key (⌫ with a
  modifier is a key; deleting a shortcut is the row's ×). A key the system or a focused field takes is refused in the bubble, saying
  why. A key another action has in that context, or a sequence that starts with one there (or the other way round), turns the bubble into the question: Swap
  (⌘↩, offered with one other action, a shortcut being replaced, and no new conflict for the other action) or Replace
  (⌥↩). Another action's key only outside the context, or in one inside it, is shadowing: the bubble
  notes it as the field will, and closing sets it. While the
  toggle is on, the footer's button or a click outside closes. Reset asks in a dialog when its
  default is another action's now. A conflict in the file shows on its keys and under the winning row, with Swap
  (when the winner is a changed default) and Replace. Every operation is planned in PitonKit (`KeymapEditor`) as
  assignments (a sequence at a context, for some kinds, runs an action, nothing, or what the defaults give), each one
  removing the sequence from the user's blocks at exactly that context within the scope and, when that's not enough,
  writing it in the last block with that context and the scope's device. The plan is simulated and checked on every
  device the scope covers before it's sent, and the conflict it resolves must be gone. `keyboard.edit` takes the
  plan's block edits, each to `last` (that block, appended when there's none) or `{at: index}` (a block the user wrote,
  which must still have that context and device, else the edit fails and Settings asks to try again), applied in one
  write that leaves every other block and comment as written.

The independent collector uses Apple's paired-device file service, not Piton's WebSocket: it can retrieve logs of a
failed Piton connection when CoreDevice can still reach the phone. At Info it makes no device calls. It
preserves the last good snapshot with explicit freshness metadata, and agents get read-only access to the log-only
directory, never the control socket or device tooling. See [logging.md](logging.md) for limits and setup.

### Configuration and state

Status: implemented in #206. Earlier layouts were converted once with a migration command that has since been
removed; files they left behind are simply not read.

**Hosts and clients.** A host runs the daemon: it runs pi, holds the projects, and owns the state database. A client
is an app connected to a host (the Mac app, the iPhone and iPad apps). A Mac can be a host, a client of another host,
or both; the Mac app asks on first launch and installs the daemon and the sleep helper only on a host. Each host has
a generated `host_id`, sent in `daemon.state` (pushed to every subscribed client).

Four stores, each with one job, and an index of pi's files; every value has exactly one home.

| Store | Where | Owns | Written by |
| --- | --- | --- | --- |
| Config files | `.piton/` and `.agents/` in the repository and its parent folders; the global tier `$XDG_CONFIG_HOME/piton/` | what you decide, preferences included; travels through dotfiles and repositories | the user; the daemon for app edits to the global files and for approved protected writes |
| State database | `~/.local/state/piton/piton.db` | facts about this host and what happened on it: `host_id`, the user's trust decision per repository, sessions and their drafts, recent projects. No preferences | the daemon |
| Search index | `~/.local/state/piton/search.db` | nothing: the messages of pi's files, read into it to be searched ("Search") | the daemon |
| Client storage | each app's container | hosts it connects to, cached host values for offline start, imported fonts, log capture, unsent work | that app |
| Memory | the daemon | live pis, session views, temporary switches, pending protected writes | the daemon |

Piton never touches pi's own files (`<agent-dir>`: settings, auth, sessions, trust), except to write a change to one
that the user approved as a diff ("Protected files").

#### Config files

```
$XDG_CONFIG_HOME/piton/          # global tier (default ~/.config/piton/)
  config[.local].toml            # the chain's farthest level: defaults every project inherits
  config.host[.local].toml       # how the daemon runs on this host, this host's preferences
  config.client.toml             # the apps' preferences, per device section (no local file)
  mcp[.local].json               # MCP servers, in the format other harnesses read
  POLICIES[.local].md            # workflow policies every project gets
  [APPEND_]PROJECT_AGENT[.local].md # every project agent's own instructions
  [APPEND_]THREAD[.local].md     # every thread's own instructions
  agents/rules/, agents/skills/  # global agent instructions
<ancestor>/.piton/, .agents/     # shared by every repository below
<repo>/
  .piton/
    config.toml                  # committed: [sandbox] [workers] [tools] [workflows] [rules]; grants gated by trust
    config.local.toml            # not committed: the same tables, plus workflows.branches.username, tools.web_search.api_key, [trust]
    mcp[.local].json, POLICIES[.local].md, [APPEND_]PROJECT_AGENT[.local].md, [APPEND_]THREAD[.local].md
    .local/                      # workflow artifacts (gitignored); a worker links its source's
  .agents/rules/, skills/
  AGENTS.md
```

**Private files** are the work files in `.piton/.local/` and the local settings, `.piton/*.local.*`. They can hold private
values, so Git must never pick them up. Whatever Piton's Rust code writes there goes through one owner,
`project/private_files.rs`, except an approved update of a checkout, which writes files as Git has them (`project/update.rs`):

- **Git is asked before every write:** the repository's own rules ignore the file (the user's global excludes file doesn't
  count), and neither the index nor the last commit has it (for a work file: has anything of `.piton/.local/`). Nothing is
  remembered from the last write.
- **Several work files written at once** (`private_files/work_folder.rs`) are asked about together, before anything is written and once all
  contents are on disk. Git's answer is about `.piton/.local/` as a whole, and it can't bring back a file in an ignored folder.
- **A missing rule is added** to the repository's own exclude file (`Rule`): for local settings by any write of the project's own, for work
  files only when work on an item starts (`open_work_folder`), in the source and in the worker it starts in.
- **Every Git folder at or above the file is asked,** in one of two layouts (`Layout`): a checkout, whose Git names exactly that
  folder (a repository, a linked worktree, a submodule), or a bare repository, asked as if its folder held its files. Any other is
  refused, and the message names its folder. The rules of one around another checkout count only when it has files in there from before.
- **Rules are tried in a temporary folder** (`private_files/trial.rs`): what Git will say once a missing folder is there, and whether
  the line a refusal offers helps. A trial never allows a write by itself.
- **Two names are the same when the disk says so** (`DiskNames`), since it folds more letters than Git. When neither is there and not
  both are plain letters, nobody can tell, and the write is refused.
- **No link is followed,** no other repository is on the way, and a worker's `.piton/.local` leads to its source's. A settings
  file that's a link, into a dotfiles repository say, is written where it leads, when that repository ignores it too.
- **The content waits where Git never looks:** a folder named `.git` beside the file. Git is asked again, and only then does the
  file get its name.
- **In doubt, nothing is written,** and whoever asked is told why: the conversation, the agent, or the command. Whatever can refuse
  a write is looked at before the first change, a missing rule's line included.
- **A question to Git ends after 10 seconds** (`project/git.rs`, `answer`).
- **Rare cases are refused, not handled,** before anything is made or written, and the reason names the file:
  - *A new worker,* when local settings lead to a file in the checkout (`linked_inside`): the clone would have a copy.
    Nothing is ever removed from a clone to make up for it.
  - *A save of several files* that brings a private file and changes an ignore file, except for new lines at the end of the
    checkout's own `.gitignore` that only hide more.
  - *A rename* of an ignore file, or of one of Git's own files, to a private name; and any write of an ignore file
    among the work files, or that is one of the settings by a link.
- **What settings link to is as private as they are** (`settings_of`), and the path the user approved is never exchanged for another.
- **One list of every place that changes files** (`private_files/tests.rs`): a new one in the daemon fails a test until it's
  known whether it can reach a private file. It knows the calls by name.
- **A missing rule for local settings is added** to the repository's own exclude file (`.git/info/exclude`), once, and the user
  is told. A missing one for `.piton/.local/` is only reported: project setup adds it.

The global folder's `.local` files belong to no project; `piton setup` checks them. The workflow tools in `pi/` check the work
files that agents write.

**How a setting is named,** in every file:

1. No loose keys at the top level: every setting sits in a table.
2. A table is named for what it configures, in the words the apps use.
3. One subject, one table.
4. The files and the apps use the same terms: a key, its table, and its section, group, and title in Settings.
5. An ask/allow/deny setting is in a `permissions` table under whoever acts. An on/off switch that opens something is
   `allow_…`.

Three families of files, each read by its own consumer:

- **`config.toml` / `config.local.toml`, every level:** a project's settings, read along the chain by launches, pi,
  and workflows. The global pair is the chain's farthest level, appended from its fixed location. `.local` means "not
  committed": this machine's values, secrets, or anything you don't want in a diff (`/.piton/*.local.*` keeps it out
  of Git, see "Private files" above).
- **`config.host.toml` / `config.host.local.toml`, global only:** read by the daemon. Tables: `[projects]`, `[daemon]`, `[backups]`,
  `[logging]`, `[approvals]`, `[pi]`, `[tools]` (the bash tool's memory limit), `[sessions]` (the user's flags), `[workspace]` (what the daemon decides about a session's view), `[integrations]`
  (above, with Tailscale's tailnet settings), `[mcp_server]`, and `[development]` (switches for a development install in
  [development.md](development.md), which the pi package reads through `piton config resolve --global` on whichever
  machine pi runs). Durations are strings: a whole number and
  one unit (`"500ms"`, `"10s"`, `"10m"`, `"1h"`); `approvals.timeout`, and `tools.bash.timeout` in `config.toml`, also take `"never"`.
- **`config.client.toml`, global only:** the apps' preferences, grouped (`[appearance]`: the theme, light or dark,
  palettes, and token overrides, fonts included; `[[keyboard.shortcuts]]`, the keymap's blocks). Theme files are in
  `themes/` beside it. Each is one value for every device or a table of device sections (`default`, `mac`,
  `mobile` for iPhone and iPad, `iphone`, `ipad`); the most specific section that applies to a device wins, and the
  host serves each client the values for the device its hello names. Sections are named by device, never by OS. It
  has no local file: a device keeps a value of its own in its app.

Keys are snake_case. A project file's tables are each parsed on their own, so a bad value in `[tracker]` never stops
permission checks. A table inside another can be a part of its own: `[workflows]` is read without `[workflows.branches]`,
and `[tools]` without `[tools.web_search]`. `Table`
(`cli/src/config/model/tables/`) lists the parts with their paths, where each may be set, and what changing it can do. A
syntax error, or an unknown top-level key, fails every table of that file. Every error names the line, and a table's error
also names the dotted key at fault (`line 42, tracker.fields.status.values.in_progress: ...`). A host or client file has one schema and is read whole.

`[tracker]` and `[forge]` are typed like every other table (`model/tables/tracker/`, `forge.rs`): a sum type over
`provider` (`none`, `github`, `linear` for the tracker; `none`, `github` for the forge), with the rules the schema can't
express checked there too: distinct Status options, distinct Project fields, the reserved `kind` and `gate`
label groups, unique label names where an item sees them (the GitHub repository; each Linear
catalog), Linear's reserved names, GitHub's 100-character label descriptions, and keep and retired lists that name
each unmanaged label once. Their rules have no other implementation: setup checks a table before changing anything at
a provider with `piton config validate tracker|forge <json>`, which reads one table's value with the same code, no
file or placement rules involved.

- **Chains.** `.piton/` is read from the source checkout (a worker's source; the checkout around a subfolder), then
  each ancestor strictly below the home folder, then the global tier. `.agents/` starts from the workspace's own
  checkout, as pi does, so instructions apply where they're edited, and ends at the global tier's `agents/`. The home
  folder itself is not a level. A level that exists but can't be read is an error. `.piton/.local/` is never
  configuration.
- **Locating the global tier** can't depend on the workspace, whose `mise.toml` can set `HOME` or `XDG_CONFIG_HOME`.
  The daemon resolves it once from its login-shell environment (or `--config-home`), and `piton` inside a session asks
  the daemon for it (`facts`); a pi started outside Piton uses `XDG_CONFIG_HOME`, then `~/.config`.
- **Where a key may be set** is fixed by Piton, declared next to each table's type, and enforced by the reader (a
  file that breaks it fails that table, naming the key):
  - `[tracker]`, `[forge]`: a project or parent folder only, never the global tier, where they'd become every
    repository's.
  - `tools.web_search.api_key`: a `config.local.toml` only (a secret).
  - `workflows.branches.username`, `trust.reconfirm`, and `shipping.lands_by`: never a repository's committed `config.toml`
    (a personal value; a repository can't choose how its own grants are re-checked, or how work lands). `lands_by` in a
    parent's or the local file is only a proposal ("Agreements").
  - `[sync]`: the user's own files only. Where a repository brings it along it's ignored with a warning, not refused, so it can't
    make the user's own answers fail ("Connecting a tracker"). Writing it there is refused.
  - Everything else, every `[sandbox]` and `[tools.permissions]` key included: either file, any level. What a
    repository's committed file grants is decided by trust instead (below).
- **Agreements** (#1145, `cli/src/agreements/`). What a project's files propose and only the user can agree to: a tracker or forge on
  another server than github.com, a forge whose repository isn't where the clone's `origin` leads, and another way for work
  to land than the global file's or the default. Trust can't be this agreement: with `reconfirm = "never"` it covers what's
  committed later.
  - **No file proves who wrote it,** so none is exempt. A remote that agrees with the setting vouches for nothing either: a
    clone of a hostile server has both. Whose a file is (below) tells only whether it came with a Git repository, so it exempts
    none from the question either. A local file that did is read as the committed one, which can't hold `lands_by` at all.
  - **An answer is for a `Subject`,** a snapshot of all the question showed, compared whole and kept by project number
    (`state/agreements.rs`): role, host, repository, the token's variable, and every fetch and push address of
    `origin` as it's written (a worker's whole set when it differs, also by one it lacks), a login that may be a secret
    replaced by a mark.
    A remote is the forge's own only when the whole text is `https://github.com/<owner>/<repo>`,
    `git@github.com:<owner>/<repo>`, or `ssh://git@github.com/<owner>/<repo>`, with or without `.git`. No address is taken
    apart to tell where it leads, since Git, SSH, and curl each read one in their own way: any other spelling is asked about.
    One that may hold a password Piton can't leave out for sure, or that Git hands to another program (any scheme but its own), is refused. So is a clone
    without a configured `origin` when Git would still go somewhere for that name: a file in `.git/remotes` or `.git/branches`,
    a rewritten name, or a folder. The project is the one of the very repository that's there ("Whose checkout is at a path"), so
    another project's at the same path has none of its answers. A repository that stays the project (a fresh clone, or one whose
    history can't be compared) keeps them for exactly the same snapshot; only the addresses tell it apart, so a tracker's and a
    landing's answers have them too. Without a remote it's the commit the history starts at; a repository
    without either is refused.
    Its ID is a hash of it, so an answer on the command line is never for something that changed since.
  - **It can't be skipped:** `tracker::target` is the only place that connects, and a GitHub client needs an `Agreed`, which only
    `Service::agree` makes, and for a tracker on github.com a constructor that can name no other server. It carries the
    repository too, and a request can't name another address. Before that the credential isn't looked for. What Piton can't
    tell (an address it can't read, a Git error) is refused.
  - **The token for an agreed server** is found only in the user's own setup: a login shell started in their home folder with
    a bare environment, and fnox there, the program found on that shell's PATH. Nothing of a project's counts.
  - **No redirect is followed** by a request with a token.
  - **Asking:** a session asks once its pi has loaded (`agent/agreement_question.rs`), as a notice nothing waits on; each subject in one
    session at a time. "Not now", and Escape in pi.nvim, decide nothing. The first option is the no, where a client's
    highlight starts. The channel has no request that answers.
  - **Two servers stay apart:** item IDs and repositories carry a host other than github.com
    (`github:ghe.acme.com/<owner>/<repo>#<n>`), and the tracker and the forge use each other's connection only on the same one. A
    link, an item's start, and a recorded pull request ask only the server they're on, by the configuration, whether or not
    it can be read. Words that name one of the project's servers go only to the roles there, and to nobody when it can't be
    told which.
  - **One reader of addresses** (`address.rs`): a server is a scheme, a host, and a port, the scheme's own filled in. What isn't
    written exactly (stray spaces, a login in a pasted link, another spelling of a number) is refused, never tidied up. Read by
    it: the setting's `host`, items' and repositories' IDs, a pasted link, words, and a board's answer. None of these decides
    whether the user is asked. `project/remote.rs` reads a host on its own, only to name it in a message.
  - **A server's answers are read without the token** (`tracker/http.rs`).
- **Connecting a tracker** (#1147, `cli/src/tracker/connection.rs`, `daemon/tracker_connections.rs`, `state/trackers.rs`). It
  decides what may be published, so a repository proposes only the place (`[tracker]`), and the user's own files answer what's
  exchanged (`[sync]`): what comes in, and whether new items are shared. Unset answers are the narrowest. Nothing is read or sent
  through it yet.
  - **Whose `[sync]` counts:** `Owner::User` only ("Whose a file is", below). That's stricter than for other settings: a folder
    above the project in a Git repository doesn't count even when it's trusted. Any other file isn't read for it, only named in
    `SyncSettings::ignored`.
  - **Connecting is a yes to a `Yes`:** the `Proposal` (the place, GitHub's board, the token's variable, the source's remotes) and the
    `Exchange` in effect, compared whole. The question and the command name what they showed by a hash of it, the user's settings then
    included, so an answer never writes over what they said meanwhile. The proposal is an agreements `Subject`, whose no is kept
    there. A no to what the project is connected to ends the connection: the newest answer counts. The yes isn't: in that table each earlier yes stays valid, so setting a file
    back would widen sharing without a question. It's in the connection's row, where a new one replaces it.
  - **Recording:** the answers are written to the project's `config.local.toml` when the files say otherwise, then everything is read
    again, and recorded only when it's what the user chose. A stop in between leaves the project unconnected or paused.
  - **Use:** `look` gives a `Connected` only when the newest yes equals what the files say now. Nothing else can make one, and it
    holds for that moment, so whoever waits looks again. Otherwise the connection is paused with the reasons. No change of a
    file disconnects or switches, since a pull could have made it.
  - **Accepted places:** a GitHub server, owner, and repository, or a Linear team's ID. A team's name or key can come to mean
    another team, and is refused.
  - **The workflows needn't be on,** and a GitHub Enterprise tracker's server is asked about without them too. The tracker's live
    lists still need them, since their items start workflow commands.
- **Whose a file is** (`config/read/ownership.rs`, the only code that looks; `config::Owner`). The global tier is the
  user's own. Otherwise:
  - A folder above the project is the user's own unless a `.git` of any kind is in it or above it, below the home folder:
    looked for from its `.piton/`, `.agents/`, `.agents/skills/`, and settings files, as named and at their real paths.
    Then it needs a decision of its own, which lists the grants of both `config` files (the host default and `reconfirm =
    "never"` included), its MCP servers, and its skills. Trusted, it's the user's own; otherwise it only restricts.
  - A project's `config.local.toml` or `mcp.local.json` is the user's own unless Git lists it in the index or `HEAD`, or in
    any commit a ref or the reflog leads to, in the project's repository or one around it; `.piton` is tracked itself or a repository; it links into a repository; or
    Git can't say. Then it's read as the committed file, and the project's grants name it. Names match without case and by
    inode. The history is searched at a launch or an open, only the index and `HEAD` when a session reads its settings.
    When Git couldn't even be started (`GitNotRun`), there's no answer: a launch is refused with that reason instead of asking
    the user to trust the file, and a running session reads it as the repository's until the next look.
  - What was seen in Git is kept by the file's path (`local_file_sightings`), whatever repository is there, and stays. What the
    user says is theirs (`piton trust reset --local-files`) is an exception to that, for the repository that was there
    (`local_file_claims`): for another one the file counts as seen. Seeing it in Git again ends the exception.
  - `trust::WorkspaceTrust` joins these with the user's answers into `config::KeptGrants`, which every resolution takes. The
    daemon alone decides it: `facts` carries the launch's, narrowed by a new look at each request, so a file a pull brings
    grants nothing. Git's index and `HEAD` are among the files a session watches for its settings, and the network gate asks at each
    decision. When nobody could look, no file but the global ones grants anything.
  - An answer covers only a local file, or a folder's host default, that it showed, whatever `reconfirm` says. A folder in a
    repository with nothing to ask about adds nothing, and an app's answer counts only for an open question.
  - Writes (`WriteLevel::Repository`) are checked with the same decision, so nothing is saved that readers wouldn't follow.
- **Repository trust** (#381). A repository's files always restrict; what they grant applies only once the user trusts the
  repository:
  - Restrictions: `"deny"` in every sandbox map, `false` switches, `silence`; tool-permission `ask` and `deny`,
    `default_mode = "ask"`/`"deny"`, `skill_grants = false`.
  - Grants (`config::GrantEntry`, one canonical line each): `"read"`, `"write"`, `"allow"` entries, `true` switches,
    every preset, `profile`, `[[sandbox.commands]]`; tool-permission `allow`, `default_mode = "allow"`,
    `skill_grants = true`, in each of the three permission tables.
  - The decision is the user's, in the state database: `trusted` or `declined`, with the grants shown when it was given.
    `trust` has one per project, for one row of `project_folders`; `folder_trust` those about folders above,
    `fnox_trust` those about fnox files, for the project's repository and their contents ("Credential proxy"). It's for the
    very repository it was given for, never for a path ("Which repository it is", below).
  - **Which repository it is** (`project/repository.rs`): the file system's numbers and creation times of its folder and
    its Git folder, and a mark, the newest entry of its `HEAD` log when Piton last looked. The numbers stay through commits,
    branches, a rewritten history, `git gc`, and a move on the same disk. A clone, a copy, and another repository have
    others. The mark tells files that were copied into the same folders: the kept entry has to be in the log still. A copy has
    the same log, so the mark never counts alone.
    A log that's there and can't be read is no answer: the place is refused. Git drops old entries in time (by default after 90
    days, or 30 for commits that no branch has any more, when something like `git gc` cleans up): when the kept one is gone, Piton asks once more.
  - **Another repository at a path** has no answer, whatever was answered there, and the question says that it's another one
    (`Asked::AnotherRepository`). So has the same one at another path: trust never moves by itself. When the first one is
    back, so is its answer, unless the user answered meanwhile for another one of the same project, such as a fresh clone: a
    project has one answer. An unrelated repository is another project, and its answer replaces nothing. A project's folder without Git is told by
    the folder alone, and making it a repository asks again.
  - **A folder above** is told by its own folder and by every repository its settings come from, links followed
    (`config::settings_source`): the answer is for all of them together. When one is replaced, comes in, or
    drops out, it asks again, also when it's a set from before the newest answer: a folder has one. A link changed between them
    doesn't ask for that reason.
  - **Whether an answer still holds** while something goes on (`WorkspaceTrust::stands`) compares the answers alone, with the
    grants and pi's files as they were read: an update that brings the first of pi's files isn't another answer. A start
    also ends when such files came to where there was nothing to ask about (`Basis::may_start`), since nobody was asked. An
    update that ends because the user took their answer back puts its files back.
  - **A question has a number** (`TrustNeeded.repository`): the row of the repository, of the folder's settings, or of the fnox files, made
    when it's asked. An answer names it with the grants, and counts only when what's there now has the same row, subject, and
    path. A failed session keeps its question; when its answer is refused, the app retries it, which asks anew.
  - **A worker shares its source's decision** only as the clone Piton made (`project_folders.repository`), wherever the two
    are moved together. A checkout that only calls itself the source's worker, and a folder's settings nobody can tell the
    repository of, are `NotCovered`: as if declined, with no question, since no answer could be kept. Each session there
    says so. Such a checkout has no say about the source either: an answer, a reset, and a claim of local files are refused
    there.
  - `crate::trust` decides a repository's
    state from its grants, what pi would load (the checkout's `.pi/` resources pi's trust gates, `.agents/skills`, the
    repository's `.piton/mcp.json` servers), the record, and `[trust] reconfirm`, a sum type matched where it's used:
    `NothingToTrust` (no grants, no pi resources, no record: no question; grants committed later stay out),
    `Trusted`, `Declined`, `NotCovered`, or `Needed` (never asked; asked about another repository; or, with
    `reconfirm = "on-change"`, grants the user didn't trust).
  - `reconfirm = "never"` (default): trusted stays trusted, every grant applies, until `piton trust deny|reset`.
    `"on-change"`: only the trusted grants apply; a launch that finds new ones asks again, showing them. Removing a
    grant or adding a restriction never asks. Only the grant entries are compared; `.pi/` and skills are listed in
    the question but never fingerprinted.
  - Every resolution takes a `GrantFilter` (`All`, `Only(grants)`, `None`) and leaves out, and lists as `untrusted`,
    the repository's grants it doesn't keep. A committed `"write"` still never reopens a credential or the user's own
    `"deny"`.
  - A session a person creates (`session.create`, `piton start`) is refused with `TrustNeeded` while the state is
    `Needed`; the apps ask when a project is chosen (`project.open`),
    before any prompt. The client asks,
    records the answer (`trust.decide`, `piton trust allow|deny`), and creates again. A decision is recorded only for
    the repository and the grants the user was shown. Every launch is a session's launch step, which checks again (a `trust_needed` step
    error a retry answers; a resume `piton attach` starts answers its `switch_session` with that message).
  - pi follows the same decision: the daemon passes `--approve` or `--no-approve` on every launch, so pi's own
    `trust.json` is never used or written. The launch's filter is a fact of the session (`facts`), so `piton config
    resolve` inside the session keeps exactly what the launch kept.
  - Worker Git and the source-update rule use the source's decision too.
- **Merging,** farthest to nearest; within a level the shared file, then the `.local` one.
  - `[sandbox]`: one map per resource (`filesystem`, `network.connections`, `network.unix_socket_connections`,
    `network.unix_socket_bindings`, `macos.services`); the nearest value wins per key, each entry keeping the file that
    set it and whether that file is the user's own (`Origin`); the nearest `profile` and `allow_*` switch win;
    presets add, a preset named at several levels taking each option from the nearest level that sets it. The daemon's `launch/sandbox` module, the only code that knows the backend, resolves
    them with the base policy and the profile's entries into each launch's rules ("Agent access").
  - `[tools.permissions]`, then the runtime's `[tools.permissions.host]` or `[tools.permissions.sandbox]`, per file:
    rules union, deny and ask beat allow; `default_mode` and `skill_grants` from the nearest table that sets them.
  - `[tools.bash]`: the nearer `timeout`. It resolves with its default filled in, in seconds, so the pi package has no default
    of its own. It grants nothing, so trust doesn't gate it.
  - `mcp.json`: the nearer entry replaces the whole entry of the same server. A server's `auth`, which sends one of the
    user's pi provider logins to its `url`, is accepted only in the global tier's `mcp.json` and `mcp.local.json`, as
    pi accepts it only in its user-level file; elsewhere resolution fails with `GlobalOnly`.
  - `[workflows.branches]`, `[tools.web_search]`, the host file's keys: the nearer value per key.
  - `[rules]`: switches for the pi package's base rules, by name (`code-structure = false`); the nearer value per name.
    Only the pi package knows its rules, so the resolver doesn't check names; the rules extension reports one that
    matches none.
  - `[workflows]`: `enabled` and `merge_queue`, any file at any level, the nearest value of each wins. It resolves to `on`
    (no level sets `enabled`, or the nearest sets `true`) with `merge_queue` (`true` unless the nearest says `false`), or `off` with the file whose `false` decided it. A launch loads the workflows only
    when it's on ("Launching pi"); `piton config check` prints it. It's independent of `[tracker]` and `[forge]`: on
    without either, the workflows load so `/project-setup` can add them.
  - `[shipping]`: `lands_by` of the global file, else the default (`pull-request` with a forge, `local-merge` without), and as
    `proposed` what the nearest other file sets when it differs. `pull-request` without a forge is an error.
  - `[sync]`: the nearest of the user's own files for each key, with the file each answer is from and the files that are ignored.
  - `[tracker]` and `[forge]`: each the nearest table, whole. Both are optional; `provider = "none"` turns one off,
    including one a farther level sets. Each resolves to a role: `on` with its file and validated config, or `off`
    because no level has the table (`absent`) or the nearest says `provider = "none"` (`disabled`, with its file).
  - `POLICIES.md` and rules: combined, farthest first (a level's `POLICIES.local.md` after its `POLICIES.md`). The pi
    package's base rules come before every level, and a file at the top of a level's rules folder with a base rule's
    name replaces it.
  - A chat role's own instructions (`role_instructions`, keyed by role: `project_agent`, `thread`;
    `config::ChatRole`): the nearest replacing file (`PROJECT_AGENT[.local].md`, `THREAD[.local].md`, a level's local
    file first), never combined; every added file (`APPEND_PROJECT_AGENT[.local].md`, `APPEND_THREAD[.local].md`),
    farthest first ("Chats", "Threads").
  - File names are exact, as pi's own `SYSTEM.md` and `AGENTS.md`.
- **Writes.** The apps and `piton config set` change keys with `toml_edit`, keeping comments and layout
  (`--global` for the global `config.toml`, `--scope host|client` for the host and client files). The pi package
  writes through `piton config set --dry-run`, which returns the file's new text; a protected file then goes through
  the daemon's confirmation. Nothing else writes these files. An array Piton writes is inline with one item and one
  item per line (indented, with a trailing comma) with two or more; items it keeps keep their comments, and arrays
  it doesn't change keep their layout.
- Paths in every file accept `~` and `$HOME`.
- **When read.** The global files at daemon start and on every change (watched; keys that need a restart are
  reported as pending); the project chain at every launch and `worker create`; the pi package's files at pi start and
  `/reload`. `piton config check` validates the workspace's chain and the host and client files, lists the files
  read, and warns about what doesn't travel (below); `piton config get` serves one resolved part to other tools; `piton config validate` checks one table's value without
  a file.
- **One resolver.** The daemon crate's `config` module is the only implementation (layout below). The pi package and
  other tools call `piton config resolve` / `piton config get`, which read files and don't need the daemon
  running. The daemon passes the binary's path in `PITON_BIN` after the mise environment; the pi package caches the
  result and calls again only when a watched file changed. The result is per part: one per table of `config.toml`,
  named as the table, plus MCP, the global tier's MCP alone, policies, and rule and skill folders. Each is its value or
  its error, so a broken table fails only the tools that read it. `--global` returns the host file's `[development]`.
- **Code layout.** `cli/src/config/` is the only code that reads or writes these files. Its `mod.rs` is the API;
  the four layers are private:
  - `model/`: what configuration is, with no I/O: paths and scopes, levels and chains, one file per project table
    (its schema, where its keys may be set, checks, merge rule), the host and client files, and the daemon's options
    with defaults.
  - `read/`: one file into its parts, a chain into one value or error per part, the global tier's own files.
  - `write/`: key edits that keep comments and layout, and the one write path (which file, the change as a dotted key
    and a JSON value, checked before writing) for `piton config set` and the apps.
  - `check/`: read-only diagnostics such as the portability warnings.

  Outside it, and using its API: `commands/config.rs` (the `piton config` command), `apps/settings.rs` (the apps' settings
  list), `daemon/` (reloading the global files: the daemon's options from the host file alone, so a broken client
  file stops only the apps' list), `launch/sandbox/` (`[sandbox]` into a launch's rules), and `state/` (the state
  database).

#### Config and state together

- **Config or state.** Config is what you decide, preferences included: project folders, favorites, appearance, keep-awake,
  the logging default, sandbox grants, permissions. State is facts and history on this host: its identity, trust
  decisions, sessions and their drafts, recent projects. The database holds no preferences.
- **Shared unless Local, or by device.** Each host preference has one Local checkbox where its file has a local one. Unchecked, a host
  preference lives in `config.host.toml` (every host through dotfiles); checked, in `config.host.local.toml` (this
  host). A client preference has a scope instead: a device section of `config.client.toml` (every device, every Mac,
  iPhone and iPad, every iPhone, every iPad; each client gets its device's value and caches it for offline start). A
  client choice a client can't honor (a font it lacks) falls back there only.
- **The apps' settings list** (`daemon.state` `settings`) shows global config keys, each with `key` as written in its
  file, `scope` (`host`, `client`, or `project` for the global `config.toml`), its `location` (the file of the pair
  that sets it; for a client setting, every device section set and the one in effect on the asking device), its type,
  and whether it applies live or after a restart. `settings.set {scope, key, value,
  local?, section?}` writes it (`section` for a client setting). The daemon edits with `toml_edit`, keeping
  comments and order, writes through a dotfiles symlink, and rereads before writing so a hand edit isn't lost. The
  apps edit the host file's keys (not `development.socket`, a test override), the client file, and the global `[chats]`, `[sandbox]`,
  `[tools.bash]`, `[workers]`, `[sessions]`, `[models]`, and `[workflows]` keys Settings lists; `pi.package`, `[development]`, `[tools.permissions]`, `[tools.web_search]`, `[tracker]`, `[sync]`, and `[forge]` are edited
  in the file. The apps never write repository or parent-folder files. A change is checked against the schema before
  it's written. The daemon watches the global folder (and a symlink's target folder): edits apply at once; `logging.file`,
  `daemon.login_shell`, and `[integrations]` wait for a restart and show as pending; a file that can't be used keeps its last good
  values and `settings_error` says why.

#### State database

SQLite (`rusqlite`, bundled), WAL, owned by the daemon alone, in its `0700` state folder. Tables, each added by the
work that needs it: `host` (`host_id`); `trust` (per canonical source checkout: `trusted` or `declined`, the grants it
was given for, when; see "Repository trust"); `sessions` (Piton's sessions: project, folder, chat, current conversation,
runtime, title, tracker item, state, who started it, times) and `conversations` (the pi files they're on or left; see
"Sessions and conversations" below); `drafts` (every prompt box's unsent text, at
most 256 KiB, its images' listing as JSON (`images`; the files are in the state folder's `attachments/`),
its target as a JSON sum type, a new session's with its project's number, at most one per session); `machines` and `scopes` (one of each: the host, and the default
scope), `projects` (name, and when the user last started a session there, for the recent list), and `project_folders` (a
project's source, its workers' clones, and the Assistant's folder: path, state, and a clone's item and base, the only record
of them; see "Projects and folders" below); and the work relations (`relations/`): `tracker_items` (a tracker item's stable ID, its
reference, title, and URL as last seen, and its last-known Status, with its source and time),
`workflow_entities` (an Epic, Task, or parent Task per source checkout: planned, with no directory, or started, with
its directory and branch contract as a JSON sum type; its tracker item, or a local Task's title; its parent; its plan's
page; its workflow state as opaque JSON and that state's revision; its stage as a JSON
sum type; and what its Status still owes the tracker, and the Status its parent wasn't told yet), `workflow_entity_pull_requests` (a workflow
entity's pull requests, a part's order and title, last-known state and checks), `state_changes` (every kept change,
with its source and time), `session_tracker_items` (the tracker items each session took up, in order; the last is its current one, which the Work
widget and the session list follow), `session_workflow_entities` (the entity each session works on, the newest it started or
resumed: a local Task has no item to find it by); and `devices` (the user's devices that take notifications, each by its app's own id, with its push address) and `unread_sessions` (the sessions
where something happened the user hasn't seen, with when), `session_flags` (the sessions the user flagged, each
with who set it, its kind's key, and its note), `failed_starts` (the sessions whose start failed and that don't run yet, each with
who has it, as JSON; "Failed starts" under "Sessions"), `previews` and `preview_revisions` (what sessions' agents showed the user, each preview with
its session's project and a place for the item it's for, which nothing fills in yet; the
pages files in the state folder's `previews/`, which an export leaves out), `preview_comments` (the user's comments
on them, their pictures beside the pages), and `project_apps` and `project_app_host_answers` (the live project apps, each with its
project folder's number, and the ones the user always allows on the host; "Project apps"), `clone_deletions` (the worker
deletions that aren't over, each by its clone's folder; "Workers"), and `items`, `comments`,
`labels`, `item_labels`, and `stage_changes` (the user's work; "Items" below), and `attempts`, `deliveries`, `merges`, and
`pull_requests` (the work done on it; "Attempts" below), and `runs` (what each run used; "Usage" below), and `review_rounds`, `review_reports`, and `subagents` (its reviews, and
the agents that work for a session; "Reviews" below), and `blockers` (what it waits for; "What blocks an
item" below), `app_changes` (the apps' own IDs of the changes that were applied; "Lost replies"), and `trackers` and `remote_items` (a project's connections, and the issues known through them; "Issues on a
tracker" below). Rows
decode into Rust sum types at the boundary; a value this binary doesn't know is an encoding error.

**Projects and folders** (`state/projects.rs`, `project/identity.rs`):

- A project is recognized by its source's folder: the one whose source is at that path, made the first time it's seen. Only
  this module turns a path into a number. **Each repository that was at a path has a source row of its own**, told by which
  one it is ("Repository trust"), and at most one of them is present. One that's new there is the same project's when it
  shares a first commit or its Git folder with one that was, or when it and the last one can't be compared (no commit yet, a
  shallow clone, no Git) and no other one of that project there says otherwise; else it's a new project's. So a fresh clone keeps the project's sessions, and an unrelated repository starts its own.
  That decides whose sessions, never what's trusted. The Assistant's folder has a row for each repository too, and no project.
- **What belongs to a project** by its number, such as a session, is refused while another project's repository is at its
  path (`Daemon::belongs`), and lists it under its own project. So is a chat ("Chats").
- **Workflow entities are still kept by a path.** Once two projects' repositories were there (`State::path_shared`), a
  recorded parent makes no chat by itself: it gets one when it's opened or started.
- A path can change without a new number: when the user has it moved (`piton project move`, below). After a move
  by hand alone, the new place is a new project. At the daemon's start, a session whose worker is gone is archived, or removed when it
  never had a conversation, but only while its project is at its own path. Otherwise both may have been moved, and it stays. One that was live fails to start then, to be retried.
- A project can be known without being used: a favorite's chat needs one. The recent list has only used ones.
- A clone's row is `deleting` from when its deletion is accepted, and changes with that deletion (`state/worker_deletions.rs`).
- A deleted clone's row stays, and a clone made later at its path is another row. So a session, which keeps its folder, still
  names the clone it ran in after that was deleted. A clone listed while it's being made keeps that number.
- A row answers only for its own kind and project: a repository put where a worker's clone was is a project of its own. Only
  a checkout just found at a path takes the place of what the rows have there, never a path that's only kept.

**Sessions and conversations** (`state/sessions.rs`, `state/conversations.rs`):

- A session's placement is its folder's row, its `state` with that state's own facts (`state_detail`, JSON: the run, the step,
  the error), and its current conversation. The project's path and the worker's name come from the folder. A combination no
  placement has, such as a live session with no conversation, is an encoding error.
- It always has a folder. While it waits for its new worker that's a `planned` one, which no list shows. Once the worker
  exists the session takes the clone's own row, and the planned one goes, as it does with a session that's discarded.
- Archived is `stopped` with `archived` in its facts, not read from the folder: a deletion marks the folder before it
  archives the session.
- The folder stays the one it ran in. When a worker was removed without Piton and made again, a session names the new clone from
  its next launch there on.
- A conversation is one pi file and one session's: the last one to take it up. A session keeps the ones it left, with when
  (`ended_at`). To History, search, and deletion a left file is still one no session has: only `sessions.conversation` counts.
- pi's folder can be a link, so one file can have two names. A left file taken up or deleted by its other name is still that
  conversation. A file another session is on keeps the name that session has, and the other name gets a row of its own.
- Two sessions can be on one file, when an extension switched one of them there inside pi. It's still one conversation, and both
  sessions name it.
- **A file in a chat's chain** is a conversation with the chat's number (`state/chats.rs`). Its `position` is its place in the
  chain, and its times are the chain's: saving a session never changes them, and saving a chat never changes whose session the
  file is. It's in one chat's chain at most, by whatever name it's reached. It stays when its session is deleted, and goes
  with its chat unless a session has it. `reason`, `message_at`, and `indexed` are only for these.
- Each save or deletion of a session's rows is one transaction. pi's file is removed before them.

**Whose checkout is at a path** has one owner: `project/place.rs` (`CheckoutPlace`, a checkout that was looked at) and
`daemon/places.rs`, which decides how a path is read. What launches, reads trust or settings, or records a folder takes a
`CheckoutPlace`, never a path, and a unit test fails when anything else in the daemon resolves one.

- **A path from outside** (what the user opens, the CLI's folder) is looked up now and made canonical once, so `/var` and
  `/private/var` are one place.
- **A path Piton kept** (a session's, a chat's, a number's, and so a draft's) has to be exactly what it was: the project's own
  source, or its worker by that name while the source is still there too. A link anywhere in it, another checkout, or a
  folder or Git configuration that can't be read is refused, and nothing is changed or deleted for it.
- **A project the user moved, leaving a link** in its place or above it, keeps its sessions and chats: they're followed when
  it's the same repository. Each look keeps the newest entry of the source's `HEAD` log, hashed (`project_folders.mark`),
  and only a repository whose log has that entry is the same one, so not another clone of it. The new place is asked about. Without a mark (never launched there, no commit yet, or a repository that keeps no `logs/HEAD` file:
  reftable storage, or `core.logAllRefUpdates` off), or with the log expired, it's refused. What's new there is the new place's: a session started from an old draft or chat, and the project itself once it's
  opened there, which makes it a new one. A session whose worker couldn't be made yet is retried only when the folder of workers moved along.
- **A project that's moved with `piton project move`** (`project/relocation.rs`, `pi/relocated.rs`, `daemon/project_moves.rs`,
  `state/project_moves.rs`) keeps its number. Only the control socket takes the request: no agent in the sandbox reaches it.
  - **Which project:** the one at the old path, or, when the user moved the folders, the one whose source row at the old path knows
    the repository at the new one: by its identity with the mark, or, on another disk, by the mark alone. A worker has to be the
    clone Piton made, by its identity.
  - **The folders** are renamed, the source's and the workers', each to where nothing is; a workers folder in both places refuses. Across disks that's refused.
  - **One transaction** changes the paths of the source's and the clones' rows, the conversations, the workflow entities, and the
    merge queues. It ends the project's answers, and those for a project that was only opened at the new place, which goes. A
    new place with anything of the user's in it refuses. Sightings of local files in Git are copied: they only restrict.
  - **Before it** come the folders, the conversations' new files, and each worker's `agent.source` and link to the shared folder. A
    failure undoes them, and a second run goes on with them. So nothing is kept about a move under way. **After it** the old
    conversation files go, then the favorite follows, since a favorite's folder becomes a project by itself.
  - **The conversations,** archived sessions' and a chat's earlier ones included, are written anew with the new folder in the header, in
    pi's folder for it, under their own names: a memory cites them by name. An old file is removed only when all that's in
    it is in the new one, which has to be another file: on a disk that takes big and small letters for the same, two names can be one. One that no session has goes along unless another project has been at the old path too.
  - **Nothing of the project runs meanwhile:** its sessions' locks and its source's are held, and the commit looks once
    more, with the locks in the order of `daemon/clone_members.rs`.
- **The apps** send back paths Piton gave them: one a project has is a kept path, any other comes from outside.
- **Every launch** goes by the session's own record: resuming, retrying, starting again with the daemon, a chat's
  session, an agent's start, and one-off runs (titles, models, commands). Trust, settings, and sandbox come from the one
  look at the repositories there. A session's pi file has to name the same folder, since pi works in the one its file names.
- **A start goes on only where it was decided** (`launch/folder_check.rs`): fnox can read secrets for a while in between. The
  check has the checkout, by every path pi may take to it, a worker's source, the repositories fnox's files were read in, and
  what the settings of each folder above come from. The daemon compares it right before it starts pi, a one-off run, or fnox for a secret, and again once a session's pi has loaded. The helpers
  (`sandbox-exec`, `launch-exec`) compare it as their last step before they become pi, and end with the reason when it differs.
  Without a helper, the process starts only in the folder that was checked. The user's answers it was decided by have to stand
  too: the daemon asks the state again before a start, and when the helper reports that fnox is done. These are started only by a
  `launch::basis::Fresh`, which only a new look makes, and which can't be held over an `await`. The one exception is fnox for the
  token of a server the user agreed to ("Agreements"): it's for no checkout, and each try decides again that only the user's own
  files count.
- **What waits keeps what it looked at,** and compares it afterwards, instead of taking what's at the path by then:
  - a worker's creation, for the source's lock, its remote, and the hooks of its checkout. Its clone is recorded, and removed
    when it fails, only while it's the one that was made;
  - an update of the source, for the lock, the remote, and the user's answer. Both look before and after each Git command, and
    right before the daemon changes something itself (`update::Site`);
  - a launch for its secrets, and a tracker read for its credential: each try of fnox looks again, also
    at whose its files are, and at an approved file's contents;
  - a new session, an agent's start, or a parent's chat, while its item is looked up. The session belongs to the project it was
    asked for;
  - a project app's start, for the user's answer: its definition and a saved "always" are read again, and each of its commands
    runs only in the checkout it was started for;
  - a trust question, for the user's answer;
  - a running session's question, and a command it runs: a yes counts, and a command starts, only while the session's checkout
    is the folder it was launched in.

  Looks are compared by the repository's identity with its mark, so work in it meanwhile is no difference
  (`Repository::continues`).
- A draft the app couldn't save in time is still kept for its own project, since the app keeps no text the host refused.
  It can be read, not sent.
- Search offers to resume a pi file by the same checks as the resume, the project folders included.
- A clone Piton has no record of making gets a row without a base when a session or a list has to name it. It stays
  unrecorded: no item, and no parent's work claims it.
- No number decides what a sandbox opens, what's trusted, or which files are deleted: that goes by the folder's path and Git
  configuration, read when it's needed. A deletion is kept under its folder's number, and still removes only the folder on disk
  it was agreed to for. Host answers for project apps and relations still
  refer to a project by its path.

**Items** (`work/`, `state/items.rs`): the user's work as Piton keeps it, with or without a tracker. An
agent's tools read and change its own project's ("Which items an agent reaches"), and so does the apps' connection ("Boards and items").
The apps' screens and the workflows still use the tracker and the relations.

- An item is a Task (with what it is, such as a feature, once that's said), an Epic, or a review of someone else's pull
  request. Its number is permanent in its project, written `P-12`, and found as `p12` too. A refused creation uses none.
- **One way in:** `State::add_item` and `change_item` check the rules and write in one transaction. They take
  `ItemRules`, which are only made from a resolved configuration and keep which source it was read from. Rules from
  another project's are refused. So the items of a project whose folder moved can't change until its row has the new path.
- **States** are Backlog, Todo, In Progress, Done, and Canceled, and any can follow any other, as far as its attempts allow
  (below). `stage_changes` has each one an item had, with who moved it: the user, an agent, the tracker, or Piton.
- **Nesting:** an Epic has Tasks, a Task has subtasks, and a subtask has none, all in one project.
- **Priorities** are places among the configured names, 1 the most urgent. Without a tracker they're Urgent, High, Medium, and
  Low. One the configuration no longer has stays, without a name.
- **Labels** are names, whatever their case, and each item shows one as its own group spells it. The group is the configured one for the item's type. A second label of a group that
  allows one replaces the first, and a `kind` label is refused, since the item says its kind. An item without a label its groups
  ask for is kept, and `ItemRules::missing_labels` names those groups for the caller to ask about.
- **The order** is one for the project, across states. A place is a text that sorts (`work/rank.rs`), so a move writes one row.
- **An edit** of a title, a text, or a comment names the words it was written from, and is refused, with both versions, when
  another replaced them.
- **Whose words a text is** is kept beside it: the harness and model of an agent's, nothing for the user's own. The user's edit
  of an agent's text leaves the mark, and writing it anew removes it, also when an agent passes the user's words on. An agent
  can't edit the user's comment, whosever words it brings, and nobody edits a tracker person's here.

**Attempts** (`work/attempt.rs`, `work/delivery.rs`, `state/attempts.rs`): the lines of work on an item, and what of them landed.
Nothing starts one yet, and an agent moves the stage of one that's there. They replace the relations' entities, stages, and pull requests once the workflows have moved.

- **One way in:** `State::start_attempt`, `change_attempt`, and `read_pull_request`, each one transaction with the item's own state.
  Who makes a change is given with it, and that's the user also when an agent passes on their word.
- **An item and its attempts change together.** One with a live attempt (Planning, Implementing, or Ready) is In Progress, and
  can't go to Backlog or Todo. Finishing an attempt (Kept) makes the item Done and drops its other live ones. Done on the item
  finishes the attempt it shows, the furthest and then the newest, and Canceled drops them all. Dropping an attempt leaves the
  item In Progress.
- **How many:** several, but at most one is kept, and an item with subtasks has one live one at a time. Two live ones never have
  the same branch.
- **Ready** goes back to Implementing by the same rule as an entity's ("Stage"), which `project/shipped.rs` has for both.
- **A delivery** is one branch on its way into another: open, submitted, merged, or dropped, one under way at a time. A pull
  request belongs to one, and recording it submits the delivery.
- **A merge** keeps the target, the commit, how it landed (a pull request, by the daemon, by commits on the target, or
  elsewhere), and when. It finishes a whole attempt, whoever merged. A part's changes no stage. A dropped delivery's is only
  recorded: work that was given up doesn't become done. One that was given up or replaced by itself keeps that beside its merge.
- **Finishing without a merge:** nothing may be under way, and a Task without subtasks needs something merged and the user's word. An
  Epic, a Task with subtasks, and a review can be complete with nothing of their own merged, by an agent too. When Piton found no
  merge, only the user or the tracker can say that work is done, and what was under way is dropped as landed unseen. That goes
  for a Task whose attempts were all dropped too. One that was never started here can be moved to Done by anyone.
- **Reopening** is a change of its own: the kept attempt, or without one the last. The delivery that its end dropped is back. A
  Task that shipped whole goes on in parts, with what shipped as its first part.
- **In parts:** set on a Task without subtasks before anything of it was submitted (`deliveries.submitted_at` keeps that,
  whatever became of the delivery). A delivery given up before that is no part, also when it merges anyway. While such an attempt is live or kept, the item
  gets no subtasks, and a dropped one can't be reopened once it has some.
- **History:** `stage_changes` has each stage of each attempt too, read apart from the item's states.

**Reviews** (`work/review.rs`, `state/reviews.rs`): the reviews of an attempt. Nothing calls them yet either: reviews are
still folders beside the work ("review" in the pi package's workflows) until #1135.

- **A round** lists its reviewers from its start, each with its model. A reviewer is running, has a report, failed, or was stopped,
  which means that its session's pi ended first. One whose model can't be used failed without ever running. A round starts with one
  reviewer until #39. With several it would be done once all reported, and blocked when one blocks.
- **The pass follows from the rounds before:** a review, then one verification when it blocked. A finished plan or final cycle needs a
  reason for another review. The others start over freely. What has no report is no pass. Two failed rounds in a row are a reason to ask the
  user (`ReviewRounds::pause`), and nothing refuses the next one. `pi/tests/fixtures/review-cycles.json` has the cases that both the workflow tools
  and the daemon are checked against.
- **Which rounds count together:** a plan's are the attempt's. In an attempt that ships in parts, every other one is the part's that's
  under way, and those from before it shipped in parts become its first part's, when it gets one. Between parts only an interim review runs, and it's no part's.
  A next part starts without reviews.
- **Responses** are the findings the agent rejected or left to the user. They belong to one reviewer's report.
- **Ended work** isn't reviewed until it's reopened. A review that was running can still report.
- **Logs stay files,** with what a round was given: `scratch/reviews/` in the attempt's work folder (`ReviewRound::log_folder`), which isn't
  saved as documents.
- **A subagent** (`session/subagent.rs`, `state/subagents.rs`) works for one session and ends with its answer. A reviewer is the only kind. When a
  session's pi ends, and once when the daemon starts, those still running are recorded as stopped. Its row outlives a deleted session, as the
  review does. The review tool says when one starts and ends, and what it used (`subagent` on `agent.sock`, `agent/subagents.rs`), for every
  review. Workflow reviews aren't rounds of an attempt yet, so those subagents belong to no round.

**Usage** (`session/usage.rs`, `daemon/usage.rs`, `state/runs.rs`): what each run used, for the session's own agent and each subagent. Nothing
shows it yet.

- **A row** is one model at one thinking level in one run: its tokens, its cost in US dollars as pi gives it, the run's start, and when that model
  last answered. A run's rows share their start. What pi names no model for, such as what a tool used by itself, has a row without one.
  Usage between runs, such as a compaction the user asked for, is a row of its own.
- **Written as each response ends,** so a run that's cut off has what it used until then. A pi that's stopped during an answer saves it with its
  usage and doesn't say so: the daemon reads that one from the file's end once pi ended. What a killed pi or daemon didn't get to say isn't counted.
- **A session's own rows add up to pi's `get_session_stats`** for what was used in it (`docs/pi-findings.md`, "Usage"). The Context widget still shows pi's total,
  without the reviewers.
- **No text,** and rows outlive a deleted session. Its item, attempt, stage, and account are empty until sessions know them.

**What blocks an item** (`work/blocker.rs`, `state/item_blockers.rs`): what it waits for, also while it's queued, so what can start is
known without a tracker. Agents' tools and the apps' connection read and change it. It replaces the entities' blockers ("Blockers" under the agent's channel).

- **A blocker** is another item, of any project, or an issue on a tracker that Piton only knows about. The relation stays when
  the blocker finishes, and whether it holds the item up is worked out each time: it waits, the user waived it, or it's finished.
  So a reopened blocker blocks again. Nothing refuses items that block each other in a circle.
- **Finished** means Done or Canceled. For a known issue that's its Status as last read, else that the tracker has it closed
  (`remote_items`), and an older read than the last changes nothing.
- **An issue nobody hears of any more** (`Followed`): deleted there, or of a tracker that's disconnected. It stays as far as it was
  when last read, since guessing that it's finished could start work too early, and says so. The user waives or removes it. It's
  followed again once the tracker it was last followed through is connected again, or it's added again through the connected one, when that reaches it.
  That another connected tracker knows the issue too doesn't move it by itself.
- **"Continue anyway"** waives the ones open then. Only the user can say it, also through an agent. One added later blocks, and a
  waiver ends when its blocker finishes.
- **The end of a wait** is owed to each attempt at Planning or Implementing whose item waited and now doesn't, because the last
  blocker finished or was removed. `attempts.wait_over` keeps what ended it, in the transaction that did, so a restart loses
  nothing. A waiver owes nothing, and neither does a removal to the attempt whose own agent made it.
- **Telling:** `State::waits_over` lists what's owed, and `State::tell_wait_over` stores the message and clears it in one transaction,
  so an agent is told once. It stores nothing for old news: what's owed goes when the item waits again and when the attempt is Ready or
  ends. No session names its attempt yet, so nothing sends it.
- **Another project's blocker** counts like any other, and the end of the wait is owed like any other. What an agent sees of it is
  decided in one place (`Blocking::seen_in`): that it's in another project, and how it stands. `attempts.wait_over` keeps only that
  too (`SeenBlocker::Elsewhere`), so a notice can't name it.

**Which items an agent reaches** (`daemon/own_work.rs`): those of the one project it works for, as `Daemon::agents_project` has it
for messages too. `Daemon::own_work` reads that from the session's record each time and answers an `OwnWork`, the only way from a
session to items, comments, attempts, and documents.

- **An agent names work as people do:** `P-12`, an attempt's number, a comment's place on its item. Each is
  looked up in that project. Their numbers on the host are never taken from an agent: a test fails when a file under `agent/`
  names one of those types.
- **What the project doesn't have** is refused in the same words, whether another one has it or nobody does.
- **An agent without a project,** the Assistant's, reaches none. Access between projects is #1089's.
- **The request** is `item`, from pi's process only, with one `action` for each tool of the `items` extension: `find`, `read`, `create`,
  `change`, `comment`, `edit_comment`, `stage`, and `waive` (`agent/items.rs`). It's answered by `item_answer` or `item_refused`, whose
  message says what to do next. It asks the user nothing: permission rules decide about the tools. Documents are read as files: `read`
  gives an attempt's folder and the paths in it.

**What an agent changes** (`daemon/own_work_changes.rs`): one call is one change, applied whole or not at all.

- **Names first.** The item, its parent, its neighbor in the order, a blocker, and a comment are looked up through `OwnWork` before
  the state's lock is taken. Then the operations the user's changes go through apply them, with the project's rules. A blocker to remove
  is one that reading the item names, and nothing else.
- **Words replace only what was read.** `read` gives a version, a short hash of the title and text, or of a comment. An edit names it,
  and another one is refused, with what's there now. An agent puts the two together itself. Nothing is stored for it. The answer to a
  change has a new version only when the change wrote the words: after any other, they may be someone's the agent hasn't read.
- **Whose words and whose decision** are said apart: `users_own_words` for a text the agent passes on, and `on_users_word` for what the
  user decided. Without that, finishing a Task without subtasks that was worked on, waiving a blocker, and a label of the `gate` group are refused.
  An agent's own text has the model its session's pi last reported.
- **Files first.** Before a stage moves or an item is closed, the attempt's folder is saved, and nothing moves when that fails.
- **Ready** keeps what the session's checkout would ship when it's on the attempt's branch, and is read later otherwise.
- **Not here:** starting, dropping, and reopening an attempt, a blocker on a tracker, sharing, deleting, and shipping.

**Issues on a tracker** (`state/trackers.rs`): each is under the connection of a project, so two projects that know one have a row
each, read with each one's own login. Nothing reads them yet.

- **An item waits only for an issue its project's tracker reaches:** on the same server, or in Linear.
- **An item's other copy** is the row with its `item`. An item has one live copy, and an issue is one item across all projects, also
  while a tracker is disconnected. What waited for the issue waits for the item from then on.
- **Switching or disconnecting** sets the connection's rows aside (`retired = 'disconnected'`), and connecting the same place again
  brings exactly those back. One that was `replaced` by another copy stays so. Items don't change.
- **A read belongs to a connection's period** (`Period`: which connection, and which time it was connected). One that was under way
  when its tracker was disconnected is dropped, also when the same place is connected again by then. Each way in takes a `LiveRead`,
  which only that check makes.

- `PRAGMA user_version` is the schema version; ordered migrations run at start in one transaction, after a
  `VACUUM INTO` backup of the previous version. A database newer than the binary refuses to start.
- `PRAGMA application_id` (`0x5049544F`, "PITO") marks a database of this design. Version 1 is `state/schema.sql`. An
  earlier Piton's database, which has no ID and versions 1 to 36, is opened by no command, `import --force`
  included, and only the one-time conversion reads it. What a file is gets read from its header (`state/file.rs`)
  before SQLite opens it, since opening one for writing changes it, and a read-only opening leaves a `-wal` and `-shm`
  beside it. So a new database is written before WAL is turned on, which puts the ID in the main file from its first
  commit. A `-wal` with content whose main file is gone is another database's last changes: nothing is created or
  imported beside it.
- Deleting it resets this Mac's state; configuration is unaffected.
- `piton state export <file>` and `piton state import <file>` move it to a replacement Mac (Migration Assistant
  copying `~/.local/state/piton/` does the same), keeping `host_id` so clients see the same host. Import refuses over a
  database that already has sessions unless forced. Sessions reopen where pi's own session files were copied too.

**Backups** (`cli/src/backups/`, `daemon/backups.rs`). One copy a day, in `<folder>/piton-backups/<host_id>/<date>/`; the folder is
the state folder unless `[backups] folder` names another.

- **The database** is copied as an export is: `VACUUM INTO` over a read-only connection of its own. It's one read transaction, so
  the copy is one moment and the daemon goes on writing. SQLite's online backup starts over at each write of another connection.
  `quick_check` reads the copy before it counts.
- **The files beside it** (`work-files/`, `chats/`, `previews/`, `attachments/`) come after the database. An item's file or a draft's image that the copied database
  names and that isn't there was replaced in between, so both are copied once more. One missing again is lost in the state folder: the
  copy is kept, and the apps say what it lacks.
- **Whole or not there:** it's made in `unfinished`, flushed, and renamed to its date. Contents never change, so the next copy
  hard-links them where the disk can.
- **Which stay:** the newest seven, and the newest of each of the newest five weeks, counted in copies, and only after a new
  one is whole. Nothing that isn't named by a date is touched.
- **When:** a minute after the start, each hour while today's is missing, and at once in a newly chosen folder. On a thread of its own,
  which the daemon never waits for when it ends: macOS can hold an access until the user answers.
- **Closed by name,** in every sandbox and for a Simulator's apps, so neither an earlier folder nor a session's age matters. A
  `piton-backups` that's a link is refused, since what it leads to has another name.

#### Client storage

The hosts it connects to (below) and this device's own client preferences in `UserDefaults`; the cached host values for
this device;
imported fonts in Application Support; the phone's log capture in its `settings.json`; unsent work ("Lost replies") in
`Piton/Unsent/<hash of the endpoint>/` in Application Support (`Sessions/UnsentStorage.swift`), so the local socket
and each remote address keep their own: `queue.json` (versioned) and each waiting image's data in `images/`. Messages
and images are written when they're made, before they're sent; text only while the link isn't connected, and when the
app leaves the foreground (iOS, in a background task) or quits (the Mac app waits for the write). Writes happen off the
main thread, and the newest always wins. Answered entries leave the file, and an empty queue removes the folder. A
file that doesn't decode or has another version is moved aside with its images, and the app starts with none. Before
that, one from before reviewers were a list, or from before projects had numbers, is converted as it's read, so no unsent text is lost; that goes once the user
keeps the Piton with the new database (#1191). A message has no host check: session keys are never reused, so one for a session
the host doesn't have is refused and stays in its conversation, refused, for Retry or Delete. A new session's text and images wait until the
host has said who it is, and go only to their project's (`UnsentWork.takes`), from the queue and from an open box alike. What another
host's project is for stays on the device. So does what a converted queue has only a folder for, when the host refuses it: each
entry by itself, tried again on the next connection. Any other refusal settles an entry (`UnsentWork.refused`, one rule for the queue
and an open box), and so does an image whose data is gone. A text that's in the file stays there until it's answered, replaced, or cleared, also
while it waits behind an upload.

What becomes of a prompt box's text on the device, by what became of its save:

| Save | On the device | The box says | Tried again |
| --- | --- | --- | --- |
| no connection, or its reply was lost | kept | nothing: the link does | next connection |
| the host hasn't said who it is | kept | nothing | once it has |
| another host is at the address | kept | why | once its own is back |
| refused by its own host | dropped | why, at the box's own save | no |
| taken | dropped | nothing | no |

Clearing wins in every row: the earlier text goes from the device at once, and the emptiness takes its place until the host heard it or refused it.
A box changed and saved again while a save is on its way saves that too, whatever became of the first (`PromptDraft`).



The hosts are one list in the same shape on every device (`hostConnections`, PitonKit's `HostConnections`):

```json
[
  {"id": "<UUID>", "route": {"thisMac": {}}, "host": {"id": "<host_id>", "takesNotifications": true}},
  {"id": "<UUID>", "route": {"remote": {"address": {"host": "my-mac.example.ts.net", "port": 7357}}}}
]
```

A connection's `route` is this Mac's own daemon or another host's address. Its `host` is the one it last reached, absent
until it reached one: a changed address keeps the connection and its host, until it reaches another. Whether this device
takes a host's notifications is kept with that host. A Mac's role isn't kept: it's the route of its connection. The apps
keep at most one connection for now, though the list can already say that a Mac is a host and also a client of others.
A list that can't be read is none, and the app is set up again. `lastHostAddress` is the last remote address used, which
fills the field when a Mac becomes a client again.

#### A new or second Mac

A host: clone the dotfiles (the global tier) and repositories, then run `piton setup` (the Mac app runs it on first
launch). It's idempotent: it checks `pi` and reports `mise` and `tailscale` (optional) with their state; validates the global configuration and
that its `.local` files stay out of Git; installs the `piton` command and creates the database; and reports the
tailnet address for clients. Registering the daemon to run at login is the Mac app's step. A client needs only a host's address. What doesn't travel is by design: this host's
state (a replacement Mac imports it, above), `.local` files (secrets, per-host values, local preferences; recreated
by hand), and workflow artifacts, which resume from the tracker. `piton config check` warns about absolute paths
under another user's home and secrets in tracked files.

Several hosts in the clients are a later follow-up: the apps already keep their connections as a list, each with the
`host_id` it reached ("Client storage"); what's left is using more than one, with either a switch or one session list
grouped by host. Hosts stay independent; nothing syncs between them.

#### Agent access

The sandbox follows what Claude Code, Codex, and Gemini CLI converged on: read broadly, write narrowly, deny
credentials. Unlike them, Piton sandboxes the whole pi process, not each shell command: pi's file tools, every
extension and pi package, local MCP servers, and whatever they start are inside one OS boundary, where per-command
sandboxing would leave them all with the user's access behind application-level checks (OpenCode's experimental
whole-agent sandbox still trusts its plugins and MCP servers). The cost: pi's own credentials are readable in pi's process (the commands
the daemon runs, each in its own sandbox, can't read its `auth.json` and `mcp-auth.json`), and the network can be closed only to everything but pi's own destinations (the gate, below).

**The model.** The base is the floor: everything that can be closed is closed. `[sandbox]` is one map per resource,
Codex-style (#379): `filesystem` (a path to `"read"`, `"write"`, or `"deny"`), `network.connections` (a host,
`host:port`, `localhost:PORT`, `localhost:*`, `*:PORT`, or `*`), `network.unix_socket_connections` and
`network.unix_socket_bindings` (a path), and `macos.services` (a name, `name.*`, or `*`), each to `"allow"` or
`"deny"`; three switches cover what has nothing to list (`allow_tcp_listening`, `allow_git_control_files`,
`allow_launching_apps`). Keys are typed at parse time (`PathKey`, `NetworkTarget`, `ServiceKey`); paths have no
wildcards, so an entry is a path and everything below it, which a Linux sandbox (Landlock, bubblewrap) can enforce one
to one. A profile (`strict`, `standard` by default, `yolo`) and the presets are the base layer of the same maps
(`launch/sandbox/policy.rs`: `profile_entries`, `preset_grants`), all opening entries; the files come after, the
nearest value winning per key. Then the most specific matching entry decides, so any entry closes what a profile or a
broader entry opens. Every entry keeps where it came from (a profile, a preset, or the file that set it, as
`sandbox.<table>."<key>"`), carried in each rule's source (`Source::Config`, `Source::Preset` with a `Provenance`),
so `piton sandbox why` names it. Three states follow: an opening entry opens; nothing listed is closed and asked
about; the user's own `"deny"`, a `"read"` written to, or a `false` switch is closed and only logged
(`DeniedBy::UserDeny`).

**Permissions and the sandbox are separate layers.** `[tools.permissions]` decides whether the agent may make a call,
before it runs; the sandbox decides what a running process may touch. Neither feeds the other. Claude Code merges
`Read`/`Edit` denies into its sandbox, but its sandbox wraps only shell commands; Piton's wraps pi itself, its MCP
servers, and the daemon's `mise env`, so a permission deny made a sandbox deny would hide pi's own `auth.json` from
pi or a `mise.local.toml` from mise. A path no process may touch is a filesystem `"deny"`; secrets belong in a secret
manager behind fnox, never in plain files.

Each sandboxed launch gets an ordered list of rules (`launch/sandbox/`), the last matching one deciding, as Seatbelt
does; `piton sandbox show` prints them and `piton sandbox why` names the one that decides an access. The entry layer
(2 and 3) is one list sorted by path depth, least specific first, so the last match is the most specific entry; at
the same depth a base root comes first, then built-in denies, base-layer entries, the user's allows, and the user's
denies:

1. **Base:** everything is readable, nothing is writable, and no Unix socket can be connected to or created
   (`(deny network-outbound (subpath "/"))` and `(deny network-bind (subpath "/"))`, first in the network rules). A
   path filter on a network operation matches only Unix sockets. A running Neovim runs commands sent to its socket,
   Docker's controls the host, and the SSH and gpg agents sign with the user's keys, so every socket opens only
   through an entry. TCP and UDP are decided after the socket rules, by `Network`. `Direct` (`*` allowed, and no
   named-host entry Seatbelt can't enforce) emits only the port entries, least specific first, each its own effect,
   and no gate runs. `Filtered` (`*` denied or absent, or a named host denied, or allowed under a port deny) emits a
   tagged `(deny network-outbound (remote ip "*:*"))`, then the port entries (`localhost:PORT`, `localhost:*`,
   `*:PORT`, least specific first; with `*` allowed, `localhost:*` too unless an entry says otherwise), then the
   gate's port (`(remote tcp "localhost:<port>")`). nono's own `(allow network-outbound)` comes before Piton's
   platform rules, so the deny wins. Seatbelt refuses a named host ("host must be * or localhost"), so named hosts
   are the gate's. TCP listening (`Listen`) is decided last: closed (by the base, or `Denied` by the user's `false`)
   emits a tagged `(deny network-inbound (local tcp "*:*"))`, which refuses every `listen()`; open
   (`allow_tcp_listening`: `standard`, `yolo`, the `pi-claude-code` preset, the user's own `true`) emits nothing, so
   nono's `(allow network-inbound)` stays. Seatbelt can't limit listening to loopback or a port
   (docs/pi-findings.md), so it's every address or none; `tcp`, not `ip`, because an `ip` deny also refuses UDP
   replies (DNS). Inbound connections can't be filtered by peer, and a listener's replies pass a filtered network.
2. **Base roots:** the workspace, `<source>/.piton/.local/`, the temp folders and `/dev` (read and write), and DNS
   (`/var/run/mDNSResponder`). They sort by depth with the entries, so a user entry inside the workspace (a `"read"`
   folder, a `"deny"`) applies, and a broader `"deny"` above it doesn't close it. Not user caches (`~/.cache`, `~/Library/Caches`): host tools reuse what's in them without checking
   (the Go build cache is linked straight into host builds), so a writable cache would run sandbox-written code on
   the host. Each preset (`mise`, `rust`, `node`, `swift`) grants one toolchain's caches and state as an informed
   opt-in, documented as such. A preset is its name, or a table with its name and its options (`Preset` parses
   both; options merge per option across levels, nearest wins, and the preset's provenance is the file that set an
   option, else the first that lists it). No preset writes what the host executes or trusts (a unit test lists those
   paths): `mise` writes its cache, install bookkeeping, and task history, never its installed tools or trusted configs; an install
   that needs them is asked about ("Asking when the sandbox blocks"). A preset's entries (`policy::preset_grants`:
   `"write"` and `"read"` paths, `"allow"` connections, `allow_tcp_listening`) join the base layer, named after the
   preset. A preset also decides the bookkeeping its tools write on every run, which would otherwise turn any failed
   call into a question: it opens it, or, where that isn't safe, silences it (`resolve.rs`, `toolchain_silence`).
   Silenced: SwiftPM's `security` folder (the macros trusted to run in builds) and the link to it, pnpm's record of
   verified lockfiles and its state folder, and tsx's connection to its parent (a connect grant on a folder agents
   write reaches any socket hard-linked into it). `node` lists pnpm's caches one by one, since its home and store also
   hold commands the user runs; `PresetGrants::write_prefixes` opens the folder pnpm makes to test its home. Without the preset
   they ask like any block. A repository's committed presets apply only once the user trusts the repository ("Repository trust").
   The `pi-claude-code` preset grants the pi-claude-code extension's `claude`: the folder `PI_CLAUDE_CODE_CONFIG_DIR`
   names and its `<folder>.lock`, decided like pi's agent directory (accepted from the daemon's environment or a
   file the agent can't write, else only inside the checkout; never overlapping a configuration level, the daemon's
   state, a denied path, pi's agent directory, or the interactive Claude Code's folder), its log cache
   `~/Library/Caches/claude-cli-nodejs` (which doesn't follow `CLAUDE_CONFIG_DIR`), `localhost:*` and listening for
   the extension's relay, and with `login = "keychain"` a `"read"` of `~/Library/Keychains`. A folder it won't open, or a
   token login with no `CLAUDE_CODE_OAUTH_TOKEN` in pi's environment or fnox's rules, starts the session with a
   warning (`LaunchWarning`) instead of refusing it; resolution builds the policy without the folder first and judges
   the setting file against that. It also opens `claude`'s socket folder for writing and binding, never connecting
   (`ClaudeCodeSockets`): the user's `XDG_RUNTIME_DIR` or `CLAUDE_CODE_TMPDIR`, judged the same way and never temp,
   a write root, home, or a folder directly in home (else a warning), or a session's own folder that
   `launch/claude_sockets.rs` picks, the daemon creates at launch and sets as `CLAUDE_CODE_TMPDIR`, and removes when
   the session ends. Its silence entries cover `claude`'s probes there and, with the token login, the keychain
   lookups of `claude` and `security`.
3. **The entry layer:** nono's deny groups (`deny_credentials`, keychains, browser data, macOS private data, shell
   history and rc files), vendored verbatim in `nono-deny-groups.json` at the `nono` version (`mise run
   cli:nono-policy-check` reports upstream changes, and a test fails when the crate is bumped without re-vendoring),
   then every filesystem, socket, and binding entry of the base layer and the files. A deny closes read, write, exec,
   and Unix connect and bind; metadata stays visible. A `"read"` inside a credential reopens it for reading (and
   closes writing there); a `"write"` for both; a socket `"allow"` at or inside one opens just that socket, for
   connecting: Docker Desktop's socket, gpg-agent, and 1Password's SSH agent open when named, while a broader entry
   (yolo's `/`) stays beneath the credential denies. A `"read"` covering `~/Library/Keychains` also reopens the
   keychain Mach services the library always closes. `standard`'s `"read"` entries include every `*.pub` under
   `~/.ssh`, listed when the launch is resolved (ssh with `IdentitiesOnly yes` matches the agent's key through it).
   A committed file's `"read"`/`"write"` at or below a credential deny, or below the user's own `"deny"`, is left out
   (`Resolution::ignored`): only the user's own files reopen what's closed.
4. **pi's agent directory:** read-only, except its runtime state (`sessions/`, `auth.json`, `models-store.json`,
   `mcp-auth.json`, `crashes.json`, `mcp.log` and its rotation, their locks, and MCP's per-server token-refresh
   locks: credentials, catalogs, and logs). Its settings, project trust (`trust.json`), MCP servers, extensions,
   skills, prompts, themes, managed binaries, and packages decide what a later pi loads, host sessions included, so
   they change only through a write the user approves ("Protected files").
   pi locks `settings.json` and `trust.json` even to read them, so their locks (`<file>.lock/`) are writable; the
   files aren't. `docs/pi-findings.md` lists every write pi makes there, from its source. A workspace's `mise.toml` can
   set `PI_CODING_AGENT_DIR`, so the launch is refused when it's the home folder or above it, inside the host's own
   agent directory (the daemon's environment names it) or a checkout's `.pi/`, or overlaps a configuration level,
   the state folder, or a denied path. The host's agent directory stays closed whichever one the launch uses.
   It also depends on the file that set it: from the daemon's environment, or a file the sandbox can't write (the
   global mise config, a client folder's `mise.toml` above the checkout), it may name any folder the checks above
   allow; from a file a sandboxed session could write (the launch's policy lets it, as written or at its real path,
   or it's in the checkout or source checkout), or when mise names no file, it must lead into the checkout, or the
   launch is refused naming the file. A relative value is the workspace's, as pi resolves it. Limit: whether a file
   is writable is judged by this launch's policy, so a session opened in a parent folder can edit that folder's
   `mise.toml` for later launches in projects below it, as with links planted from another workspace.
   pi's credentials there, `auth.json` and `mcp-auth.json` (`policy::PI_CREDENTIALS`), are runtime state only pi's
   own process reads. Every sandbox a command runs in is a command policy (`grant::PiCredentials::close`): this
   policy with a read and write deny of each, in both agent directories, as named and at the real path, appended
   last so nothing before it reopens them. That covers bash calls, `!` commands, runs from pi's process, the
   environment tools at launch (their bootstrap policy closes the host's agent directory, the only one known then),
   and Git on a source checkout (`launch/git.rs`, whose hooks the agent can write). The deny is floor
   (`FloorItem::PiCredentials`), so `all` and every narrowed grant keep it. Their locks stay writable: holding one
   reveals nothing. pi's own sandbox keeps the files open, so the read tool and MCP servers (pi's process) still
   reach them; a `[tools.permissions]` deny such as `read(*auth.json)` covers the read tool.
5. **The files fnox loads** (below) and, behind the proxy, fnox's daemon socket (its folders closed entirely, the
   folders on their way fixed in place, and its name anywhere; see "Credential proxy"), then each socket an entry
   allows and every folder entry on its way, fixed in place (a literal write deny, as for fnox's files). The macOS SSH agent's socket is under
   `/private/tmp`, a write root, so without it a session could move the real socket aside and link Neovim's in its
   place. What's inside a listed folder (`$TMPDIR`) stays writable, so such an entry reaches any socket moved there.
6. **Configuration:** every level of both chains, and what their entries and pi's agent directories' entries link to
   (a dotfiles repository), is write-denied; protected files (below) too. Every folder on the way to a level, an agent
   directory, or a link target is fixed in place (a literal write deny on the folder, not what's in it, as for the
   files fnox loads): Seatbelt checks a rename only against the paths it names, so otherwise an agent in a dotfiles
   workspace could move a linked folder aside and put its own in its place. The project's own folders are fixed the same
   way, with the folders above them: the session's folder, its checkout, the checkout's source, and a `.config/` of theirs that
   holds a fnox file. What's in them is
   written as the other rules decide; `touch .` in the project's folder is refused. These files change only through a write
   the user approves ("Protected files"). The workspace's own `.agents/` stays writable. So are Git's hooks and
   configuration (`agent/git.rs`), which Git on the host runs: in any `.git` folder of the checkout and its source,
   `hooks/`, `config`, `config.worktree`, and `commondir` (which points Git at another git directory); the
   checkout's own `.git`, which can't be removed or replaced; and, for a checkout whose `.git` is a file (a linked
   worktree, a submodule) or a link, that entry and the same entries of the shared git directory and of the
   worktree's own folder in it, with both and the folders above them fixed in place. When Git can't say which directory that is, the launch is refused
   (`SandboxError::UnknownGitDir`). The rest of `.git` stays writable:
   commits, branches, fetches, pushes, rebases, `git worktree add`, and `git submodule update` of initialized
   submodules work. What writes a `config` or `hooks/` in a `.git` folder fails, and the user runs it on the host or
   outside the checkout: `git config --local`, `git remote add`, `husky install`, `git submodule init` (so
   `git submodule update --init` too), and `git clone` or `git init` into the checkout; `push -u` pushes but can't
   record tracking. Not covered, as in Claude Code: a `.git` entry created below the checkout's top level (a `gitdir:`
   file or a symlink to a git directory the agent built elsewhere), which makes Git run in that folder use it; denying
   it would also break `git worktree add` and checking out initialized submodules, which create such `.git` files. Nor
   the git directories Git keeps inside `.git` for other linked worktrees (`worktrees/`) and submodules (`modules/`).
   Hook logic in tracked files (husky, lefthook) runs wherever Git runs; the daemon's Git that runs hooks runs in the
   sandbox ("Workers"). `allow_git_control_files = true` (in `yolo`, or the user's own) drops these Git rules, for users
   who'd rather let agents set up hooks; it's accepted only in the user's own files ("Where a key may be set"), so a repository can't turn the protection off for
   whoever clones it.
7. **The daemon:** its state folder (the socket's folder: `~/.local/state/piton/`) is closed (read, write, connect)
   except `logs/` for reading and `agent.sock` for connecting (and, for the browser's own sandbox, its program and folder in
   `browser/`, "App control"); the control socket (`piton.sock`) is denied to connect
   wherever it is. Only a debug build moves the socket, and the state folder with it (`development.socket`, `--socket`,
   `PITON_SOCKET`, for tests): a moved socket closes its whole folder, so a release build ignores the key (the daemon
   log and `piton config check` say so) and refuses the flag.
   Without it, a socket entry covering the folder (yolo's `/`) would let a sandboxed agent connect to it and act as
   a client: approve its own protected writes, start host sessions. The other instance's state folder, the installed
   daemon's or the dev one's ("The dev instance"), is closed whole for the same reason, whichever daemon starts the
   sandbox. Every folder called `piton-backups` is closed too, by its name (`Target::Backups`): the user chooses where
   backups are and may change it while sessions run.
8. **Mach services and apps** (`Policy::services`, `Policy::apps`, emitted after the path rules). nono allows every
   lookup but the keychain's, and any app's Mach service is a way to drive that app outside the sandbox (Hammerspoon's
   `hs`, Keyboard Maestro, Shortcuts). `Services::Listed` emits a tagged `(deny mach-lookup)` and then each entry,
   least specific first (`*`, a shorter prefix, a longer one, an exact name; a deny after an allow), so the most
   specific decides: the built-in list (`policy::BASE_SERVICES`, Claude Code's list plus TLS, proxy settings, DNS
   configuration, and preferences, which pi, MCP servers, and their tools need), launching apps' services, the
   profile's `*` (`standard`), and the user's entries (names are checked only for what a Seatbelt string needs, since
   real ones include `com.apple.distributed_notifications@Uv3` and plain words). `Services::Every` is only an approved
   command's (it emits nothing). The keychain's five services decide after both, allowed only with a keychain
   `"read"`, so no prefix reopens them. `Policy::decide_service` answers a lookup the same way, for
   `sandbox why --service` and the block question. nono's `(deny default)` never allows `lsopen` (Launch Services'
   launch requests: `open`, an app's own launches) or `appleevent-send` (`osascript` scripting another app), so they're
   closed until `Apps::Open`, from `allow_launching_apps = true` (in `yolo`, or the user's own files), emits both
   (`Apps::Denied`, the user's `false`, closes yolo's); its services (Apple Events, quarantine, and what `open` looks up, from the kernel's record) join the
   list. The host probe runs git, TLS (curl, python, node), `id`, and `defaults` in `strict` with only the built-in
   list, and `open` of a link in `strict` with launching apps open. Verified in #249: with both closed, `open` of
   a script, an app, or a link and AppleScript to Terminal fail with -54, and nothing runs on the host.

**Symlinks.** Seatbelt compares real paths, so each rule also gets its real-path form (`/var` is `/private/var`). A
deny follows every symlink: it closes what a link points to as well. A grant follows only links no sandboxed session
of the project could have made, since one it made would move the next launch's grant wherever it pointed (pi's
`crashes.json` replaced with a link to `~/.zshrc`). A grant never follows its own last component, and never a link
inside the launch's checkout or source checkout (a session in the whole checkout writes there, even when this
launch's workspace is a subfolder) or covered by another write grant, as written or resolved, computed to a fixed
point. Below a link it doesn't follow, it keeps the rest as written, which matches nothing while the link is there.
The daemon logs each such grant and `piton sandbox show` warns about it; a user who links a granted folder elsewhere
grants the real path. A link outside the checkout made by a session elsewhere whose `write` was wider is still
followed when this launch's grants don't cover it. A sandboxed launch is refused when the workspace path given goes
through a symlink inside a git checkout that leads out of it; the user's own links outside any checkout work.

`PITON_AGENT_SOCKET`, `PITON_AGENT_TOKEN`, and `PITON_BIN` are set by the daemon after the mise environment; the rest
of what a session needs to know it asks the daemon for (`facts`, "The channel to the daemon").

**The network gate** (`launch/sandbox/network/`, `session/network.rs`, `pi/catalog.rs`). A session whose network is filtered gets a gate:
an HTTP proxy on 127.0.0.1 in the daemon (`CONNECT` any port, plus absolute-form plain HTTP). `piton sandbox-exec`
sets the proxy variables to it after applying the sandbox, over whatever the environment had, with
`NODE_USE_ENV_PROXY=1` and the `ssh` wrapper (`launch/sandbox/network/ssh.rs`: a link to `piton` in `<state>/net/bin`, readable and not
writable from the sandbox, which runs the real `ssh` with `ProxyCommand=piton gate-connect %h %p`) first on `PATH`.

- **Who asks.** Each sandbox the session starts gets a proxy user and a random credential: pi's (`pi`) at launch, and
  each bash call's (its tag) when the daemon runs it (`Network::issue`), forgotten when the call ends. A connection
  without a known user and its credential gets `407`. Seatbelt's port allow alone isn't enough: a `standard`
  session's `*`, a `localhost:*` entry, or a `*:PORT` reaches any gate's port, and a gate chained to fnox would hand
  another session that session's secrets; per-sandbox credentials also keep pi's process from borrowing a call's
  narrowed grant.
- **When.** The gate runs when the network is `Filtered`: `*` denied or absent, or `*` allowed with a named-host entry
  Seatbelt can't enforce (a host denied, or a host allowed under a port deny). An open network with only port entries
  is `Direct` and has no gate, as Claude Code's and Codex's networks have none until a domain rule needs their proxy.
- **Deciding.** The gate sends the session `NetworkAsk`; `network::Network::decide` checks, in order, that sandbox's
  most specific matching entry when it names a host (`Policy::network_entry`), pi's trusted hosts
  (`pi::catalog::Catalog`), the hosts allowed for the session, and a generic entry (`*`, `*:PORT`, `localhost…`), so
  `"*" = "deny"` refuses without asking but never cuts pi off from its providers; otherwise the connection waits on a
  question in the session's questions ("Questions" under "The channel to the daemon"), connections to the same
  destination joining it. Answers: allow for
  the session; allow and save (`"host:port" = "allow"`, `grant::Lift::Network`), which also joins every live
  sandbox's policy so it applies at once (Seatbelt doesn't change, so no restart); not now. No answer saves a denial,
  as in Codex. No answer in `approvals.timeout`, or no client, refuses it with `403`.
- **pi's trusted hosts** (`pi/catalog.rs`): the hosts of every provider built into the installed pi and the sign-in hosts
  in its OAuth code, read by running `builtin.mjs` with Node against pi's package folder (found from its launcher,
  npm's link or aube's shim), once per package folder; `baseUrl`s in the agent directory's `models.json`; and
  remote MCP `url`s in the user's own MCP files (the global tier's `mcp.json` and `mcp.local.json`, and the
  `mcp.local.json` of the project's and folders' `.piton/` that are the user's own: `LaunchConfig::mcp_hosts`; the
  project's is checked again each time it's read). Never `models-store.json`: pi rewrites that cache at startup, so the sandbox can write it, and pi
  uses its `baseUrl`s with the user's keys (#362). Files are re-read when their modification time changes. The same
  module lists discovered models (untrusted) for the provider selector.
- **Resolved addresses** (`launch/sandbox/network/addresses.rs`). An allowed name is resolved once and an address that's loopback,
  unspecified, link-local, multicast, broadcast, cloud metadata, or one of this Mac's interface addresses (IPv4 inside
  IPv6 forms judged as the IPv4) isn't dialed; an IP the user listed is exempt.
- **Refusals** answer `403` with the reason as the status phrase and are recorded on the call (`gate`'s
  `network-outbound host:port`), so a failed call lists them without asking again. A direct connection the sandbox
  refused (a program that ignores the proxy variables) is the kernel's `network-outbound <ip>:<port>` record: an
  approved rerun lifts it (`grant::all` opens the network).
- **fnox.** Behind fnox's proxy, `piton sandbox-exec` reports fnox's `HTTPS_PROXY` in its `launched` request ("The
  channel to the daemon") before applying the sandbox, and the gate then forwards each allowed tunnel as a `CONNECT` to
  fnox (`Route::Upstream`); connections wait up to 10 s for it. fnox 1.50 with
  permissive egress tunnels any port (checked: `CONNECT github.com:22` returns the SSH banner).
- **Git for workers** (`launch/git.rs`) gets a gate of its own while it runs, decided by the source's policy alone
  (nobody to ask), dialing directly. The depot's Git, which runs nothing of the project, isn't filtered.
- `piton sandbox gate` (hidden) starts a gate for a workspace's policy for the host probe.

Known limits: in `standard` and `yolo` the network is open, so anything readable can leave, and localhost TCP services are reachable; a trusted provider host is reachable by anything in pi's process; an app
an agent starts in an iOS Simulator with `simctl` runs outside its sandbox, with the user's access to files (`standard` opens
CoreSimulator's service; only `open_ios_app` contains what it opens, "App control"); pi's own credentials are readable in pi's process
(its read tool, its MCP servers; commands can't read `auth.json` or `mcp-auth.json`, step 4), and provider keys in its
environment reach commands too, except keys behind the credential proxy ("Launching pi"); a web page that breaks out of
Chromium in a sandboxed session gets what a command there has ("App control"); macOS only.

**Protected files** are everything a later pi loads from the workspace that could widen what an agent may do without
asking, or run code outside the sandbox: the source checkout's `.piton/` (except `.local/`); pi's project `.pi/`
folders (settings, MCP servers, extensions, skills, system prompts), which pi reads from the working folder; fnox's
config files (`fnox.toml`, `.fnox.toml`, `.config/fnox.toml`, and their `.local` and `fnox.<profile>.toml` forms),
which decide where secrets go and which commands fnox runs to fetch them. Both are protected at any depth in the
workspace's checkout, since a session (and fnox) can start in a subfolder. `AGENTS.md`, rules, and
`.agents/skills/` aren't protected: they change what the agent is told, not what it may do. A skill's `allowed-tools`
grants nothing unless the user opts in with `skill_grants = true` in `[tools.permissions]`; with it on, an agent that edits a
skill can grant itself the tools it lists. Without protection, a sandboxed agent in the source checkout could add `allow = ["bash(*)"]` to
`[tools.permissions.host]` in `.piton/config.toml`, and a host session in the same checkout would run any command without asking from its
next tool call.

Outside the checkout, every configuration file the user edits by hand is protected the same way, so an agent can help
set up a project or a dotfiles repository by proposing changes: the launch's configuration levels (the global tier
and its `agents/`, `.piton/` and `.agents/` in parent folders), pi's agent directories (the host's and a per-folder
one, except the runtime state the sandbox lets pi write: sessions, logins, catalogs, logs, locks), the files fnox
loads for the launch (`fnox config-files`), and the real targets of the symlinks in those levels and agent
directories (a global `config.toml` or pi's `settings.json` linked into dotfiles), shown and written at the real
path. Nothing else on the floor is ever proposable: the daemon's state folder and control socket, credentials, and
the folders on the way to these files. An agent directory or link target that holds the home folder or a checkout,
or overlaps the state folder, a credential deny, or a filesystem `"deny"`, is left out whole: a session in a
parent folder can edit that folder's `.agents/` (its own there), and a link it planted there to `~/.ssh` must not
make keys proposable from a session below. `agent/protected.rs` (`Protected`) is the one definition: the daemon builds
it at every launch, sandboxed or on the host, from the levels, the agent directories the launch resolved, and the
fnox files, and keeps it as a fact of the session, which `piton config protected` inside the session asks for and
answers from. Outside a session it answers from the workspace (levels and `PI_CODING_AGENT_DIR` or
`~/.pi/agent`, no fnox files). The answer only decides where pi sends a write: the sandbox still denies the direct
write, and the daemon checks the path itself. The sandbox closes these files as rules 4 and 6 of
"Agent access" say; no sandboxed command approval ("Allow once" in the sandbox, `grant = "all"`) opens them. A command
the user chose to run on the host has no sandbox, so they're open to it like any program the user runs.

Changes are gated where they're written:

1. **OS sandbox.** Each sandboxed launch carries raw Seatbelt rules: `(deny file-write* ...)` with regexes
   for `<source>/.piton` (excluding `<source>/.piton/.local`), `.pi` at any depth in the checkout (excluding
   the `.pi/settings.json.lock` folder itself, which pi creates to read the project's settings), and fnox's config
   file names at any depth. In a worker's session the source's `.pi/` and fnox config files are closed too, the lock included
   (`ProtectedRoots::closes`); the worker's agent can't propose changes to them. Every
   protected name matches in any case (`.PI`, `.PITON`), since APFS is case-insensitive by
   default; the daemon's own path check compares the same way. So every write by any process in the sandbox fails:
   shell commands, scripts, `git checkout`, MCP servers, pi itself. The library's typed grants can't express a
   read-only folder inside a writable one; its platform rules can, and it emits them after its allows so the deny
   wins. `agent/protected.rs` is the one definition; `piton sandbox show` prints the rules, and
   `cli/tests/probe/protected.sh` checks them on the host (writes, creates, deletes, renames, hard links, symlinks,
   other cases, and the rest of the policy).
2. **Writes through the daemon.** `write`, `edit`, and project setup write protected files through one operation in
   the pi package. In every session the daemon launched, sandboxed or on the host, it sends the path and contents
   as a `write` request ("The channel to the daemon"); the daemon checks the path, shows the confirmation with the diff in the apps
   and in pi.nvim (in pi's file review format), and writes only on approval. The agent can request but never
   approve: answers come only from clients. A request waits its turn in the session's questions ("Questions" under
   "The channel to the daemon"); it ends when the agent stops waiting, its run ends, or `approvals.timeout` passes.
   Every protected write asks, and its diff is against the file as it is when the question shows. pi.nvim's dialog carries the file's current content, so it
   shows a diff without reading the file. The question says what the file controls, since the diff is the user's
   only check: "can loosen the sandbox" (the global `config.toml`, any `config.local.toml`), "runs code in every
   session" (an agent directory's `extensions/`, `npm/`, `git/`, `bin/`, `settings.json`, `trust.json`, `mcp.json`; a
   project `.pi/`'s extensions, settings, and MCP servers; `config.host.toml` and its local file; a level's
   `mcp.json` and `mcp.local.json`), "decides where secrets go" (fnox files), a linked file by the path it's reached
   through. On approval the daemon walks the path from the file's root (the checkout, the level, the agent directory,
   or a linked file's real folder) without following any symlink, so a folder the agent swapped for a link while the
   user decided can't redirect the write; the folders above a root outside the checkout are fixed in place by the
   sandbox. A local settings file is written only while Git can't pick it up ("Private files" under "Configuration and
   state"). pi.nvim gets its diff as text, so that only the daemon writes it.
   Only a pi running outside Piton (no channel) has the permissions extension ask itself and write directly,
   whatever `defaultMode` or auto-accept says.
   Code in pi's process can write several files with one approval, protected ones included ("Saves" under "The channel to
   the daemon").
3. **Deletes and renames through the daemon.** The permissions extension's `delete_protected_file {path}` and
   `rename_protected_file {from, to}` send `delete` and `rename` requests; they're registered only in a session the
   daemon launched, and no permission rule or session runtime applies to them, so the daemon's question is the only one.
   They act only on protected files: the daemon refuses any other path (bash changes those). A delete removes one
   file or symlink (the link, not its target), never a folder, then the folders it leaves empty. A rename needs both
   ends protected and a destination that doesn't exist: it never replaces, creates the destination's missing folders,
   and removes the source's emptied ones. With only one end protected it's refused with the way out that works: into
   protection, write the destination and remove the source with bash; out of it, copy with bash and delete the source
   with `delete_protected_file`. Each walks its paths without following symlinks, as a write does. The question names
   the path (both, for a rename), what the file controls (for a rename the destination's first, since it's what the file
   will control), and for a delete the file's size or the link's target. When a sandboxed `rm` or `mv` is denied on a protected file, the hint names the tool for it.

A rejected change never reaches disk. Limits: shell writes in host sessions aren't gated (as in Claude Code without
its sandbox); the rule is macOS-only. Codex and Claude Code don't need step 2 because they sandbox each shell command and run their
edit tools unsandboxed; Piton sandboxes the whole pi process.

**Reading work folders** (`cli/src/work_files/`). An item's work folder is `.piton/.local/work/P-12` in the source. Agents
write it from their sandboxes, and the daemon, which has none, reads it to save what's there. `WorkFolder` is the only way
it does. A read assumes that everything on the way to a file can change between any two steps:

- **Folders** are opened one at a time from `/`, each with `O_NOFOLLOW`: a link anywhere is refused. The source is the
  `CheckoutPlace`'s, confirmed as for a launch.
- **The open file decides,** not what was seen before: a regular file, on the source's volume, with one name (no hard
  link), and at exactly the path that was asked for, as the kernel says (`F_GETPATH`). After the content is read, the path is
  walked again and has to lead to the same file, unchanged.
- **A hard link removed during the check** would make a file look as if it had one name. For the second walk to find it, the
  name has to be made again, which changes the file's change time. So that this is always a later time, a file is read
  only once its last change is 10 ms ago, and only from APFS, which keeps nanoseconds. Another file system is refused.
- **What the user closed** is never read around (`shared_folder_is_open`). Before anything is read, the project's
  configuration has to say that all of its shared folder is open to every session. A `"deny"` in `[sandbox.filesystem]` for that
  folder or something in it stops all reading in the project. So does one whose path has a link or `..` in it or can't be
  looked at, wherever it leads, or that names a folder around it in another spelling: Piton doesn't work out what it closes.
  One for a folder above leaves it open, as it does for a session. Which folder a path names is asked of the disk, by its
  number there, since a disk takes more spellings for one name than text shows. The message names the line, its file, and
  what to do. A configuration that can't be read stops the reading too. Links in the credential paths every sandbox closes
  (`~/.ssh` in a dotfiles repository) stop nothing, unless one leads into the shared folder or to a folder around it.
- **The settings belong to the folder that was opened.** They're read by their path, so every folder from `/` to the project's
  `.piton` has to be the same and unchanged from before they're read until after. Otherwise they're read again, and after ten
  tries the folder is refused as changing.
- **Limits** for one pass: 20 MB a file, 200 MB and 1,000 files together, 10,000 entries looked at, 16 folders deep. They
  don't limit how many versions are kept over time.
- **Every refusal has its reason,** and a listing is true for one moment: once all is scanned, each folder is looked at again,
  and one that moved or changed since is refused with all that's in it. So a file that's in no list and no refused folder is
  gone, unless the listing says that it stopped at the limit.

Previews stay as they are: pi reads their files inside the session's sandbox and sends the text.
`cli/tests/e2e/work-files.mjs` attacks the reader from a sandboxed session.

**Saving work folders** (`daemon/work_files/`, over `work_files/`, `state/documents.rs`, `state/item_files.rs`). Each attempt has a folder:
`work/P-12` the first, `work/P-12/attempt-2` the second. Agents keep their own file tools, so the daemon saves what it finds after a
change: the last version, and every one it sees in between.

- **What's kept:** Markdown as documents, with a revision for every text that was read or given; other files as their newest version,
  whose content is in the state folder under its SHA-256. `scratch/`, hidden names, and another attempt's folder aren't (`KeptAs`).
- **When:** one recursive watch for each project that's worked on. A pass runs 100 ms after the first change, and 300 ms after the last pass
  while changes go on. Changes in `scratch/` start none. At the daemon's start every live attempt is looked at, so a restart between a write
  and its save loses nothing. A pass reads only files whose size or change time is new, and passes run one at a time.
- **A text is a revision before anything is decided about it,** and `working_copies` has the revision the file has. So a change is compared
  with what it was made from, and a merge that wasn't written back before a crash isn't made twice.
- **Two changes of one document** merge by line (`sync::merge`). When they clash, `document_conflicts` names the other revision, `shown` stays, and a
  file that has the other one isn't written until the user chose or both fit again. A choice names the two revisions the user saw
  (`SeenConflict`), and is refused once either went on.
- **A save somebody waits for** (`save_work_files`) answers only once all is saved, and fails for a folder that changes all the time.
- **A project that moves** (`project_moves.rs`) keeps its documents, whose paths are below the attempt's folder. After the move's commit the
  watch goes to the new place; a pass meanwhile finds no project and changes nothing.
- **Writing back** goes over exactly the text that was read (`Over::Exactly`); somebody's change meanwhile stays and is taken in next.
- **A file that's gone** is marked removed, only when the listing is whole and the folder has something left. A folder that's gone or empty
  says nothing about each file: `open_work_folder` writes them again.
- **Opening** comes before a session starts, for the checkout it runs in: the missing line in `info/exclude`, a worker's missing link, the
  check with Git, the folder, and its files.
- **What can't be saved** is a problem with its reason, kept in memory for each attempt and logged once.
- **Lock order:** a pass's lock, then the state's. Nothing is read and no Git runs while the state is held.

**Removing scratch files** (`work_files/scratch.rs`, `daemon/work_files/scratch.rs`). The user asks for it in an app, for an attempt whose item is
finished.

- **What the user saw** is the folder (its inode and when it was made), its number of files, and their size. All three have to be the same.
- **Aside first:** `scratch` becomes `.removed-scratch` in one rename, once Git is known to ignore that name. It's counted there, and the item
  and its sessions are looked at again. If anything differs it goes back. So no lock is held while files are removed, and reopened work never
  shares a folder with the removal.
- **By open folders, never by a path:** each folder is opened from the one it's in, no link is followed, and another volume is refused.
- **A rest** of a removal that stopped stays in `.removed-scratch`, which saving skips, and is the next offer.
- **Which session runs for the item** is `check_finished`'s to say. Until sessions start from items (#1133), it goes by the item's copy on the
  tracker.

Nothing starts an attempt yet, so nothing is watched: sessions of items (#1133) open the folders. The apps get what's kept with an item's page ("Boards and items" under "The `view` protocol").

**Sandbox backend.** The `nono` Rust crate (Apache-2.0), linked into `piton`: the daemon starts a sandboxed pi as
`<piton> sandbox-exec -- pi ...`, which applies the policy with `Sandbox::apply_auto` and execs pi. There's no nono
CLI, PATH lookup, or profile file. Everything is readable through one typed grant of `/`; every other rule is a
platform rule. The library has no policy of its own (groups and profiles are nono's CLI's); Piton vendors only the
credential deny groups, since broad reads make the ~120 system-path allow entries unnecessary. A typed write-deny
with nested re-allow is requested upstream ([nono#2310](https://github.com/nolabs-ai/nono/issues/2310)). A custom
Seatbelt launcher is rejected: keeping the credential lists correct across macOS releases is security work nono
shares.

### The channel to the daemon

Everything a process in a session asks of the daemon is a typed request on one socket, `agent.sock` in the daemon's
state folder, with a typed answer (#395). The sandbox can connect to this one socket and never to the control socket.

**Principles.**

- **Every block has a way out.** The user can always choose a wider sandbox or the host for the operation, unless a
  floor item forbids it; each floor item states why (below).
- **One channel, one contract.** Requests, callers, answers, and liftability are sum types, matched exhaustively in
  the operation that needs the answer.
- **The daemon decides, and only the user approves.** A request can't approve itself; answers come only from clients.
- **Facts are asked, not inherited**: a session asks the daemon (`facts`) instead of reading launch snapshots.

**Callers** (`agent/channel.rs`, `Caller`). Every request names its caller with a token, and the daemon also checks
the process on the other end of the connection: on macOS its audit token (`LOCAL_PEERTOKEN`, whose pid is the
process's), elsewhere its credentials. A token presented by the wrong process is refused, and so is every token once the
process that connected ended or its pid is another's (the audit token names the pid's version): a connection can outlive
its process in a child's hands.

| Caller | Token | Accepted from |
| --- | --- | --- |
| pi's process | the session token, issued at launch, forgotten when the session ends | pi's process |
| a process pi started | pi's session token | a descendant of pi's process, by its chain of parent processes |
| a bash call | a call token, issued when the daemon starts a sandboxed call, forgotten when it ends | the call's process group |
| the launch helper | the one-time launch token, behind fnox only | the process the daemon started for the launch, or a descendant (spent once) |

- `PITON_AGENT_TOKEN` carries the process's own token: pi gets the session token, a sandboxed call its call token.
  The daemon puts the call token in place of pi's in every call's environment, and the extension leaves pi's token out
  of the environment it sends, so a call never holds pi's. A host run gets no socket and no token: it has no sandbox.
- pi's process is the one the daemon started (the sandbox helper and pi's launcher `exec`, keeping the pid). Behind
  fnox, pi is fnox's child: the helper (`sandbox-exec` or `launch-exec`) sends `launched` with the launch token
  (`PITON_LAUNCH_TOKEN`, its own variable) just before it becomes pi, and the daemon records that connection's
  process as pi's. Until then, the session token is refused. Another process's try is refused and leaves the token to
  its launch, and a helper whose report isn't recorded ends instead of starting pi. What descends from fnox by then is the
  helper, and the user's own secret providers and fnox daemon, which hold the real secrets anyway.
- A process pi starts (a `piton config` call, an MCP server, the reviewer pi, and in a host session the agent's bash)
  inherits pi's token and is a caller of its own: the daemon follows the peer's parent processes (`proc_pidinfo` on
  macOS, `/proc` elsewhere) and finds pi's. It may read facts and ask for `config_set` (configuration keys, never a
  file's text, approved by the user as a diff: what `piton mcp` sends), and nothing else. A process that leaves pi's tree (a new
  parent) is refused. A sandboxed bash call isn't pi's child: the daemon starts it, with a call token.

**Requests.** One request per connection, `{"token": "…", "request": {"type": "…", …}}` on one line, every field
strict. Each has its own answer, line by line; a request refused before it's handled gets one line,
`{"type": "refused", "why": "invalid" | "unidentified" | "token" | "not_allowed" | "ended", "message"}` (`token`
adds `reason`: `unknown_token`, `wrong_process`, or `not_yet`; `not_allowed` adds the `caller` and the request).

| Request | Callers | Asks the user | Narrowest answer |
| --- | --- | --- | --- |
| `facts` | pi, a process pi started, a bash call | no | — |
| `sandbox_limits` | pi | no | — |
| `browser_open` | pi | no; its pages' hosts are asked about as a command's | — |
| `write` | pi | yes (diff) | once |
| `approve` | pi | yes (what the caller is about to do), unless the user approved the same for this session | once |
| `save` | pi | yes (every file's diff), unless every file has its content already | once |
| `config_set` | pi, a process pi started | yes (the diff the daemon plans), unless nothing changes | once |
| `delete`, `rename` | pi | yes (what it does) | once |
| `run` | pi | for a rerun, or a widened or host run from pi's process | once |
| `launched` | launch helper | no | — |
| `lift` | pi | unless a session approval covers it | once |
| `lifts` | pi | no (a stream) | — |
| `worker_delete` | pi | as `[sessions.permissions]` says | once |
| `source_update` | pi | when it changes protected files | once |
| `session_start`, `session_start_permission` | pi (a project's or parent's chat) | as `[sessions.permissions]` says, unless the chat is allowed | once |
| `session_retry` | pi (the agent whose failed start it is to retry) | no | — |
| `message_send` | pi | no | — |
| `item` | pi | no (only its own project's, "Which items an agent reaches") | — |
| `merge_turn` | pi | no (a turn approves no merge) | — |
| `subagent` | pi | no (it's only kept, for the session's own subagents) | — |
| `workflow_entity_blockers` | pi | no | — |
| `process_stop` | pi | no | — |
| `preview_show` | pi | no (the user opens it, or doesn't) | — |
| `preview_pick` | pi | yes, and it approves nothing | — |
| `project_app` | pi | a start on the host, unless always allowed, or in another session's place | once |
| `worker_list` | pi | no | — |
| `changed` | pi | no | — |
| `mcp_servers` | pi | no | — |
| `form` | pi | yes, and it approves nothing | — |
| `workflow_entity_started`, `workflow_entity_changed`, `workflow_entity_workflow`, `plan_published`, `children_planned`, `pull_request_recorded`, `pull_request_forgotten`, `workflow_entity_stage`, `pull_request_state`, `relations`, `workflow_entities` | pi | no | — |

The socket server (`agent/socket.rs`) only reads the peer, parses, accepts the token, authorizes the request for its
caller (`channel::authorize`, exhaustive), and dispatches to the request's handler (`facts.rs`, `write.rs`, `run.rs`,
`lift.rs`, `workers.rs`, `source_updates.rs`, `relations.rs`, the launch). `lift` and `lifts` are described under "Lifts for pi's live sandbox" below, and
`run` from pi's process under "Runs from pi's process".

**Relations** (`agent/relations.rs`, the model in `relations/`, kept in the state database). The workflow tools
record the work relations as they make them, and read them back, so the daemon knows each one the moment it's made.
The database is the only store of a workflow entity's record: the tools keep no `metadata.json` or `resource-ids.json`, and
outside a Piton session they refuse.

- `workflow_entity_started {start, directory, owner, shape, parent?, workflow, revision?}` records an Epic, Task, or parent
  Task started in the session's project (a planned child of `parent` becomes started), and the session takes its
  tracker item up. `start` is `new`, `restored` (rebuilt from the tracker, also by a child's session that needs its
  parent), or `resumed` (recorded already): it decides whether the session becomes a parent's chat's ("Parents start in
  their chat"). `workflow_entity_changed` (the same fields without `start`, plus `from`) updates a recorded one (its branch, kind, parent, directory, or
  workflow state). `from` names the entity's current directory for a change that moves it and replaces its item at
  once (a Linear Task converted to an Epic on a new Project); the sessions that took the old item up follow it.
  `workflow_entity_workflow {directory, revision, workflow}` replaces only the workflow state. An entity is one row for its
  life: updates keep it, so its pull requests and children stay linked. `owner` is `{kind: "tracked", item}` or
  `{kind: "local", title}` (a Task only); `shape` is `{kind: "task", branch: {name, start, target}}`, or `{kind:
  "epic" | "parent_task", branches: {base, umbrella?, relation}}`.
- `workflow` is the rest of the entity's record as the workflow tools define it (Kind, design, PR intent or parts,
  publication state, provider IDs), opaque to the daemon and validated by the pi package's schema. Every write of an
  entity already started names the `revision` it read, and the daemon bumps it; a write over another revision is
  refused as `stale_state {revision}`, so two steps never overwrite each other. A new entity, or a planned one being
  started, names none.
- `pull_request_forgotten {directory, repository, number}` drops a PR the forge proved isn't the entity's;
  `workflow_entities {}` lists the source's started workflow entities (directory, shape, item, reference).
- `plan_published {directory, url}`; `children_planned {parent, children}` (a parent's planned Tasks, in plan order;
  every child planned before must stay listed, a canceled one included); `pull_request_recorded {directory,
  repository, number, url, head, target, part?}` (a part's PR takes the next part order).
- `workflow_entity_stage {directory, to}` moves an entity's stage ("Stage" below): `to` is `{stage: "planning"}`,
  `implementing`, `ready` (its result is reviewed and reported), `shipped`, or `canceled`. `ready` on a finished entity is
  refused (`finished`): reopening it sets `implementing` first.
- `workflow_entity_blockers {of, change?}` answers an entity's open blockers (`{type: "blockers", blockers}`), after a change:
  `{kind: "read", blockers}` (the tracker's relations as just read, each an item with its Status or whether it's closed),
  `add` or `remove` of one, or `waive` ("Blockers" below). `of` names the entity as `relations` does; one that hasn't started
  has none.
- `pull_request_state {repository, number, state}`: the state a tool just set, kept at once as the tool's intent with the
  session and time; a live read later confirms or corrects it, and every change is logged (`state_changes`). The forge stays
  the truth. A tool reports as it prepares its write, so a read in the next minute that differs (one that ran before the write
  landed) leaves the intent; past that minute a read that differs wins. A watched session whose read was held reads again
  just after the minute ends, without reusing the held answer, so a report whose write never landed is corrected then.
- `relations {by: {kind: "directory", directory} | {kind: "tracker_item", item}}` reads a workflow entity with its
  tracker item's kept state, its parent, its children in plan order, its pull requests, and the sessions that took it up.

**Stage** (`relations/stage.rs`, `daemon/stages.rs`). Where an entity's work stands: Planning, Implementing, Ready, or Shipped. It's Piton's
own, for every workflow entity, with or without a tracker, and the tracker's Status is worked out from it.

- **One record.** An entity's stage is `planning`, `implementing`, `ready` with what its branch would ship then, `shipped`, or
  `canceled`. Ready, Shipped, and Canceled show only while the agent is stopped: whether a run changes the work is known once it
  settles, so meanwhile the card says Working. A session that takes up several entities
  shows the newest one's.
- **Starting** is no stage and never kept: a session for a tracker item shows it during its first run, until it has an entity
  (`Daemon::starting`). A daemon restart in between forgets it, and the session says Working.
- **Blocked** is no stage either: Planning or Implementing work that waits for other work shows it while its agent is stopped,
  in place of Stopped too (`SessionWork::shown`).
- **Steps move it:** the start, the delivery gate asked after a finished final review, submission, shipping, and a parent's
  cancellation of a child. An agent calls `set_stage` itself when it begins to build: a published plan stays in Planning, even one
  that needs no approval, since it may wait for other work.
- **A merge ships it.** When the pull request for the whole work (a whole Task's, a parent's umbrella branch's) becomes merged,
  as a tool reports or a live read finds, the entity is shipped. A merged part leaves the Task ready.
- **Status from the stage** (`Stage::lifecycle`): Planning and Implementing are In Progress; Ready is In Review while the
  entity's latest pull request is open or a draft, else In Progress; Shipped is Done; Canceled is Canceled. What asks how far
  work is (the chat list, a parent's children, History, worker deletion, a parent's notices) takes it from
  `State::item_status`: worked out for work started here, else the tracker's Status as last read. Work that hasn't started
  has no stage, so Backlog and Todo are the tracker's alone.
- **The daemon writes it to the tracker** (`relations/publication.rs`, `daemon/status_publishing.rs`, `tracker/publish.rs`), the only
  thing it writes there, with the credential it reads with. A move is owed in the transaction that made it, so a restart loses
  nothing; what's written is always the Status worked out at that moment. A new entity owes its first one; a restored one
  owes none. A write that fails is tried three times in about two minutes, then again when the Status moves, when a write
  through the tracker's or forge's MCP server succeeds, and at the daemon's start; meanwhile the Work widget says why
  (a problem `during` `write`). An item that isn't on the board fails so: adding it is the workflow tools'.
- **Moves made elsewhere.** A minute after a write one read checks it. If the tracker shows something else, an automation most
  likely (a push, a pull request, a close), Piton writes its value once more, then leaves the item alone. After that, Done or Canceled
  on the tracker makes the entity shipped or canceled; any other Status changes nothing, and the next move writes over
  it. An item someone finished is noticed when something reads it, as below.
- **A session's status** is the word it shows: its stage when it shows, else what its agent is doing. The user may change the
  words (`[sessions.status_labels]`, `session/status_labels.rs`); the daemon's state carries them (`status_labels`), and only
  the apps use them.
- **Ready can't go stale.** When a session's run ends (its status goes to idle or stopping), a `ready` entity's work is compared
  with what was recorded; when it changed, the stage goes back to `implementing` until the result is reported again.
- **What a branch would ship** (`project/shipped.rs`): per file it changes against the merge base, untracked files
  included, a hash of the file as it is, and one of the branch's change to it without line positions. On the same merge base the
  first decides, so any edit counts. Once the merge base moved, the second does, so taking the target in cleanly doesn't
  count. Committing changes neither. Another branch checked out, or a detached `HEAD` (the user reviewing the diff), says
  nothing. When it can't be read, the stage stays and the log says why.
- **Unread content:** a `ready` reported while the work couldn't be read or its branch wasn't
  checked out (the checkout is on the base), is read when the session next launches, before its first run, or when its next
  run ends.
- **Where it shows:** a session's list entry (`stage`), whose card shows it in place of Working and Idle while the dot and
  color still say whether the agent runs; an Epic's or a parent Task's chat's card; the session picker; the sidebar's filter; and the Work
  widget, a local Task's by its title. Another chat's session and a thread have none in the list.

**Blockers** (`relations/blocker.rs`, `state/blockers.rs`, `daemon/blockers.rs`). What has to finish before a started entity's
work goes on.

- **What's kept.** `workflow_entity_blockers` has each started entity's open blockers: a tracker item, or a local
  Task's entity, each with whether the entity waits for it or the user waived it. One that finished is dropped, so an entity is
  blocked exactly when it has one it waits for.
- **Whose relations they are.** Between two tracker items, the tracker's: the workflow tools write them there and report every
  read, which replaces the kept ones and keeps their waivers. With a local Task on either side, Piton's alone; a read leaves those.
  What blocks a queued item stays on the tracker until it starts and `read_blockers` runs.
- **Finished** means Done or Canceled, by the blocker's stage once it started here, else by the tracker's Status; off the board,
  that the tracker itself has it closed.
- **Telling the agent.** Whenever something in the relations changed, the finished blockers are dropped. Work in Planning or
  Implementing that waited and now doesn't gets a notice (kind `unblocked`, from "Piton") to its newest session that takes
  messages, an Epic's to its chat, and it wakes as for any message. So does work whose last relation another agent removed. The
  notice approves nothing: work that waits for the user has its agent tell them.
- **The check.** At start and every five minutes, only for projects where work waits, one live read asks for the blockers'
  Statuses and the open pull requests recorded for the ones started here, since a merge or a close made elsewhere reaches the
  daemon no other way. It's kept as any live read is. An item that's gone is skipped.
- **"Continue anyway"** (`waive_blockers`) waives the blockers open then. A new one blocks again.
- **Not covered:** a relation removed on the tracker by hand, and a blocker in another repository, are noticed at the agent's next
  `read_blockers`.

Directories are absolute and must be under the session's source's `.piton/.local/epics/` or `tasks/` (a worker's
link included); tracker items are stable IDs. Workflow entity requests answer `{type: "relations", workflow_entity}`
(its pull requests under `pull_requests`), a state request `{type: "pull_request", pull_request}`, and a request that breaks the relations' rules `{type: "refused_relation", refusal:
{why, …}, message}` with nothing changed (`outside_shared`, `workflow_entity_conflict`, `unknown_workflow_entity`,
`unknown_tracker_item`, `unknown_pull_request`, `unknown_parent`, `parent_is_not_a_parent`, `local_not_task`,
`tracker_item_elsewhere`, `child_missing`, `not_a_part_task`, `pull_request_elsewhere`, `stale_state`).
`workflow_entities` answers `{type: "workflow_entities", workflow_entities}`. A request that writes has the project's watched sessions' widgets and the session list read again. The session
widgets, worker bases, and the session list's groups read the relations; the live read keeps what it finds in them
(`Source::Read`), and records a Task's part PRs it finds on the forge (see the session widgets' live read).

**Sandbox limits** (`agent/sandbox_limits.rs`, the model in `launch/sandbox/limits.rs`). For what pi's process has run outside the
session's sandbox ("App control"), `sandbox_limits` answers what the policy the session started with closes:
`{"type": "sandboxed", "network", "listening", "closed_to_reading"}` (each `kind` `subpath`, `literal`, or `prefix` with
`path`, or `regex` with `pattern`), `not_sandboxed`, or `ended`. It errs on the closed side: what a
later rule, a lift, or an entry saved during the session opens stays closed in it. It never holds the network gate's credential.

**Facts** (`agent/facts.rs`). `facts` answers the session's view in one line, `{"type": "facts", …}`, decided once at
launch and kept on the session's handle:

- `runtime`: `host` or `sandbox`, which permission tables apply;
- `grants`: which of the repository's committed grants the session keeps (`{"kind": "all" | "only" | "none"}`), the
  launch's by design, so a commit or a trust decision during the session doesn't widen it;
- `protected`: the session's protected files, the definition the daemon checks a protected write against;
- `global`: the global tier;
- `workspace`: the folder pi runs in, its checkout, and the checkout's relation (`{"kind": "source"}` or
  `{"kind": "worker", "source", "name"}`). The worker root and project slug join it with the data folder for workers
  (#340).
- `owner`: whose session it is, `{"kind": "standalone"}` a thread's `{"kind": "thread", "chat", "source"}`, or a chat's
  `{"kind": "chat", "chat", "subject"}` ("Chats").
- `gates`: which workflow gates wait for the user, `{plan, submit, ship}` ("Gates"): the session's, or its chat's. Unlike
  the rest, read live from the record (as `reviewers` is), so the user's change applies to the agent's next gate
  decision. The channel has no request that changes them.

Every `piton` command that reads configuration asks for it when it runs in a session (`PITON_AGENT_SOCKET` and
`PITON_AGENT_TOKEN` set), so the workspace's environment can't move what it reads: all of them take the session's
global tier (unless `--config-home` names one); `piton config` also its runtime (unless `--runtime` does), its kept
grants, and its protected files; `piton sandbox show` and `why` its kept grants. The daemon and the launch helpers
(`sandbox-exec`, `launch-exec`, `gate-connect`) never ask. A refused or unreachable channel is an error, never a
fallback to this process's own reads. Outside a session they read
the configuration and the state database directly. The pi package asks for the runtime through its client
(`pi/extensions/__lib/runtime.ts`), once per process; the rest comes from `piton config resolve`, which asks itself.
`piton sandbox inside` answers a different question with no daemon: whether this process runs inside a sandbox, as
the kernel says (`sandbox_check`), for mise tasks and host-only commands. The only variables a session's pi gets
from Piton are the socket path, its token, and `PITON_BIN`. The pi package's one client is
`pi/extensions/__lib/agent.ts` (outside a session, `{kind: "noSession"}`); the Rust one is `agent/client.rs`.

**Answers** (`agent/answer.rs`). Every approval-gated request shares one shape; a kind fills in what each carries, and
one it doesn't offer can't be built.

- **Narrowest:** "once" when the daemon can bound the operation (one rerun of a bash call, one write, one lift for one
  action), or "until the run settles" when it can't (a block in pi's own process), ending at pi's `agent_settled`,
  not `agent_end` (retries, compaction, steering, and follow-ups continue after it). A kind offers one, never both.
- **For this session:** until the session ends; nothing saved.
- **Always:** saved where the kind says, only for kinds that have a saved form.
- **Deny,** with the user's reason, which reaches the agent in the result of the call it's about. A connection's goes in
  the result of the command that made it (`note`, kept on the call until it ends), or, when no running command did, as a
  queued message of the user's that joins the run.
- **Denied without a reason, the run stops** (`session/task/asking.rs`): the daemon sends pi an abort, for every approval
  and from either protocol, so no caller has to. With no run going on it only refuses. An empty reason, a dismissed dialog,
  and a review rejected without notes are all denials without one; a timeout isn't a denial.

**Approvals from pi's process** (`agent/approval.rs`, `pi/extensions/__lib/approval.ts`). Code there asks the user to approve
what it's about to do, and does it itself: the permissions extension for a call its rules ask about and for a file review, a
chat's `remember` and `forget`.

- **`approve {title, asker, subject, notes?, details?, allow?, session?, always?}`**: `subject` is a `command`, a `tool_call`,
  a `host`, a `text`, or a `change` (pi's `write` or `edit`: `toolName`, `toolInput`), which `rpc` clients get as pi's file
  review. `asker` is the agent or an extension, never Piton. `allow` names the first answer.
- **`session {key, label}`** offers "for this session". The session keeps the key, which only the caller reads, until its pi
  ends, and approves later requests with it without asking, one waiting already included.
- **`always`** (`{commands}` or `{rules}`) offers to add allow rules to `[tools.permissions]`, one text to edit for each and at
  most five: the caller names it only where such a rule would end the question. The daemon refuses a rule the extension
  couldn't read (`PermissionRule`), since one of those blocks every tool.
- **It answers** `approval` with an `outcome`: `approved`; `applied {content?, notes}`, a change pi.nvim wrote itself as the user
  accepted it, so the caller doesn't; `denied {reason?, notes}`; or `not_answered {reason}`. Or `ended`.

**Saves** (`agent/save.rs`, `pi/extensions/__lib/save.ts`). Code in pi's process asks to write several files with one
approval, such as what project setup saves. The daemon writes them all or none.

- **`save {title, asker, files: [{path, content}]}`**: `title` is one line of at most 200 characters, and each path is absolute,
  resolved as a protected write's is. A file is a protected one, or another in the session's checkout that the session may
  write itself: in a sandbox its policy decides (`Policy::decide`), so the user's own `"deny"` and `"read"` entries, credentials,
  and Git's hooks and configuration stay closed. One file that isn't refuses the request, unasked.
- **The diffs** are made once, as the request arrives, not each time the question shows: a yes is always to what the user
  saw. A file that already has its content is left out; when that's all of them, nothing is asked. Each file's note says what
  it controls.
- **A yes** checks that every file still is what its diff was made from, then writes them, each checked again just before its
  own write. When one can't be written, the ones before it are put back: the earlier content with its permissions, or
  removed when it was new. One somebody changed since its write is theirs, and stays.
- **`rpc` clients** get one `select` with every diff as text, for a single file too, never pi's file review: pi.nvim writes a
  reviewed file as the user accepts it, before the others are decided.
- **It answers** `save` with an `outcome`: `saved {files}`, `denied {reason?}`, `changed {files}` (nothing was written),
  `failed {file, reason, left}` (`left` couldn't be put back), `refused {reason}`, or `not_answered {reason}`. Or `ended`.

**Questions** (`session/questions.rs`, #416). Everything a session asks the user is one value of one sum type (`Ask`):
a protected write, delete, or rename, a save of several files, a command (the agent's rerun, Piton's own, or a run from pi's process), a blocked
process, a connection, a worker operation, a session start, the source's update after shipping, a lift, anything else code in pi's process asks to approve, a form, a pick of a mockup's variant, or a dialog of pi's own. The session holds the one
showing and the rest in one queue, with one path to show, answer, settle, and expire; nothing is refused because another
question is open.

- **Classes** (`question::Class`) decide the order and the timeout:
  - **Approvals** (everything of the daemon's but a blocked process) pause an action. They end after
    `approvals.timeout`, counted from when they first show; the action doesn't happen and the asker is told.
  - **Input questions** (forms, picks, and pi's dialogs) wait for what the user says. A form and a pick have no timeout, a dialog of pi's only
    the one pi gave it.
  - **Notices** (a blocked process): nothing waits on them, so they never time out.
- **The order:** approvals, then input questions, then notices, each in the order they were asked. A question takes the
  place of a showing one of a later class, so an approval never waits, unseen and with no deadline running, behind
  something that doesn't time out. The one pushed aside comes back in its turn with its id, its deadline, and as far as
  its steps got, and can still be answered meanwhile: an answer names its question. When what it asks changed meanwhile, it
  keeps only its deadline.
- **Per kind**, `agent/` says what's asked (a typed `Question`) and what an answer means; the queue asks only what
  happens when it ends unanswered and whether its asker stopped waiting (its connection closed).
- **Whose it is.** Each records whether the run asked it. When the run settles or is aborted, everything it asked ends wherever
  it is, showing, waiting, or pushed aside, and its asker is told, since pi waits for the code that asked; what the run
  still asks after an abort ends at once. A process or network question stays, under a new dialog for `rpc` clients once
  the run settled ("Multiple clients on one session").
- **Ending unanswered.** A waiting question whose asker stops waiting is dropped without showing; the showing one ends
  and closes in every client (`SessionCmd::Settle`, sent when the asker's wait ends).
- **Network questions** gather every held connection to the same destination, showing or waiting; one answer settles
  them all. A connection the gate let go is dropped from its question.

**A question on the wire** (`session/question/`). Every kind becomes one typed value the daemon owns, rendered for each
connection by the protocol its hello chose, so the view protocol isn't shaped by pi's dialogs. It holds everything a
client shows, so a client decides nothing.

- **What it holds:** `id` (the same for as long as it asks the same: one that comes back asking something else has a new one, so an
  answer is always to what the user saw), `class`, `title` (one line), `asker {kind: agent|piton|extension,
  reason?}`, `subject?` (`command`, `changes`, `host`, `tool_call`, `preview`, or `text`), `notes [{text, tone:
  plain|warning|loss}]`, `details [{title, lines, role: context|approved}]` (folded, except what a yes approves, which every client shows whole), `link?`, `fields`, `answers`, `deadline?` (Unix ms), and
  `waiting`, how many are behind it. Empty lists are left out.
- **Fields** `{id, label, kind}`: a `choice` (options, `chosen`, `own` when the user can type an answer), `choices` (any
  number), `text`, or `settings` (several choices with their values chosen). An option **reveals** what shows while
  it's chosen: another title, notes, details, further fields, and what an "always" saves, as the file and the entry in
  parts, so a client shows the exact entry as the pattern is edited.
- **Answers** `{label, answer}`: `once` (`loses_work`), `until_settled`, `session`, `always` (with `fields` of its own),
  `deny` (`reason` when it takes one); `yes`, `no`, `send`, `dismiss` for input questions. The first is what a plain yes
  gives.
- **`view` clients** (the apps) get it as the state's `question` and send `session.answer`. The daemon checks the answer
  against the question (`question/answer.rs`): one it doesn't offer, a field missing, unknown, or with a value it
  doesn't take, is refused with why, and the question stays.
- **`rpc` clients** (`piton attach`, so pi.nvim) get pi's dialogs in steps (`question/rpc.rs`), and what they come to is
  the same answer. An approval or a notice is a `select`: its first option, "Choose an answer below", decides nothing and
  shows it again (clients highlight the first option, and pi's `select` has no unselected state), so Enter alone never
  answers; a choice in the question is a "Switch to: …" option; "always" is an option per place, and asks its text
  after. A form asks its fields one after another, with what its options mean above them. Context lists ten lines each;
  what a yes approves is whole. Deny asks for its reason with an `input`. Dismissing says no, without one. A protected write
  and an approval of a change are pi's file review format instead, which pi.nvim opens as its diff, and answers with the
  user's own version and notes. A dialog of a question with a deadline carries what's left of it as pi's `timeout`, each
  time it's sent: pi.nvim writes a reviewed file as the user accepts it, so a diff mustn't stay open once the agent was
  told nobody answered.
- **pi's own dialogs** (`question/extension.rs`) become input questions: a `select` is a choice, a `confirm` yes and no,
  `input` and `editor` a text, and a file review a change with yes and no. The title's first line is the question's, a
  last line that's an `https://` address its link, the rest a note. `rpc` clients get pi's record as it is, and their
  answers go to pi as they are.

**Forms** (`agent/form.rs`). Code in pi's process asks the user with a form: the agent through the `ask` tool
(`pi/extensions/ask`), extensions through `askForm` (`pi/extensions/__lib/form.ts`).

- **`form {owner, form}`:** `form` is `{title, asker: agent|extension, reason?, subject?, notes?, details?, link?, fields?,
  send?, dismiss?}`, a question's own parts; `send` and `dismiss` name its two answers ("Send" and "Skip"). The daemon sets
  the class (`input`) and the answers, so a form can't pose as an approval, and it approves nothing.
- **It answers** `answered {fields}`, `skipped`, `closed` (its run was cancelled or ended, or the session did), or
  `form_refused {message}`, before anything shows: a title that isn't one line, a link that isn't `http(s)://`, an id used
  twice, two options with one label, a choice with nothing to choose from, or a chosen value that isn't an option. Closing
  the connection withdraws the form.
- **`owner`** says whose it is. A `run`'s ends with the run, also when the code that asked doesn't hear the cancel; one that
  comes after the cancel, before the run settled, is `closed` at once. A `command`'s, which the user started, outlives runs.
- **`ask`** names options by their labels, marks the recommended one without choosing it, and offers an answer of the user's
  own unless told not to. Its description says when to use it: `ask` when a few concrete answers settle it now,
  `request_user` when the agent stops and the user has to look at something, plain text when it's a conversation.

**Project setup** (`pi/workflows/extensions/project-setup/guided/`) is a series of these forms, two approvals, and a save,
run by code in one tool call (`run_project_setup`); the agent gets only the outcome. Each form is built from what was
inspected, with every value set, so sending it as it opens accepts it. The approval of what's created at the tracker lists
every action of the Project or status plan and the label plan, and covers exactly their hashes: applying plans again and
refuses another plan. A new MCP server is saved first; pi then reloads its extensions (`ctx.reload()`, from a command the
extension sends itself once the run has settled), and setup goes on in a new run. The answers are kept in
`.git/piton/project-setup.json`, which approves nothing. They aren't in `.piton/`, which a sandboxed session can't create, and which
says that the project is set up. Permission rules never ask about the tool, as for `ask`.

**The floor** (`launch/sandbox/grant.rs`, `Liftability`): what no approval lifts from a sandbox, each with its reason.
Liftability is one typed classification of each deny, read both by the widened sandbox (`all` keeps exactly the floor)
and by block reports; the daemon checks it again before granting anything.

| Item | Why | Way out |
| --- | --- | --- |
| The control socket | A sandbox that reached it could approve its own requests and start host sessions | None; the daemon's operations go through the channel |
| The state folder, for writing | It holds trust decisions and the agent socket | None; reads go through fact requests |
| Backups: every folder called `piton-backups`, anywhere | They hold what the state folder does | A host run the user approves |
| Configuration levels, pi's agent directory, protected files, fnox's files, the project's folders, and the folders on their way | They decide what later sessions may do | An approved write (diff), delete, or rename through the channel |
| A socket an entry allows, and the folders on its way | Moved aside, another socket could take its place | None |
| The user's own `"deny"`, `"read"`, and `false` switches | The user's explicit choice | None; the user edits the entry |
| Credentials while fnox is on | The sandbox could run `fnox get` | A host run the user approves |
| fnox's daemon socket, while fnox's proxy runs: its folders and its name anywhere | The daemon hands cached secrets to anyone running as the user | A host run the user approves |
| pi's credentials (`auth.json`, `mcp-auth.json`), for a command | Only pi's own process needs them | A host run the user approves |

Everything else is liftable once the user approves it: Git's control files, credentials while fnox is off, sockets,
services, TCP listens, and paths outside every grant.

**Lifts for pi's live sandbox** (#408, `agent/lift.rs`, `session/lifts.rs`, macOS only). pi's running sandbox is
widened with Seatbelt extension tokens, so a block in pi's own process needs no restart.

- **Profile.** pi's policy carries `lifts: Pi` (`rules::Lifts`); a bash call's never does, so a call never consumes a
  token. Every liftable deny is followed by its companion, `(allow <op> (require-all <its filter> (require-not <each
  floor deny's filter for that operation>)… (extension "com.piton.lift.<kind>")))`, in Piton's own classes: `read`
  (credential reads while fnox is off), `write` (writes, and Unix-socket connects and binds), `mach`, and `listen`. Floor
  denies get no companion; a floor deny after a companion wins by order, and one before it is excluded by
  `require-not`, so a token reopens only what a liftable deny closed. The liftable denies are those
  `grant::liftability` calls liftable, plus the base's: writes outside every grant, the socket base, the closed Mach
  list, the keychain's services while fnox is off, and closed listening. The user's own service deny and `false` for
  listening are floor.
- **Tokens.** The daemon issues each with `sandbox_extension_issue_{file,mach,generic}_to_process` for the audit token
  of pi's connection, so only pi's process can consume it; a resolved path (Seatbelt matches resolved paths; a missing
  file's folder must exist). Before issuing it checks the target again (`grant::check_live`): refused when any deny that
  covers the path is floor or the user's own, not only the deciding one, and for a folder when such a deny covers
  anything below it (fnox's daemon socket is denied by name, so while its proxy runs no folder is lifted, only files; backups are too, and
  don't count here, or no folder could ever be lifted: the companions leave them out); for a write token, connect and bind denies count too (its class reopens them).
- **The addon.** `cli/native/lift.c`, a Node-API module (`consume(token)`, `release(handle)`), is compiled by
  `cli/build.rs` with clang (the Node-API functions it calls are resolved by Node at load, so no Node headers) and
  embedded in `piton`. The daemon writes it to `<state>/native/lift.node` at start, a folder every sandbox may read
  (`PitonArea::Native`); the pi package loads it from next to `PITON_AGENT_SOCKET`. Every install carries the build
  matching its daemon.
- **`lift {targets, reason}`**: code in pi's process asks to widen its sandbox for one action (`__lib/lift.ts`,
  `lift(targets, reason, action)`). The user answers once, for this session, or deny; the client consumes the tokens,
  runs the action, and releases them in `finally`. A floor target is `not_granted` without asking; otherwise the
  question waits its turn ("Questions" above), and no answer in `approvals.timeout`, or the run ending, is
  `not_granted` too. Off macOS, `unsupported`; outside a session, the action runs directly.
- **`lifts`**: the permissions extension holds this stream open from `session_start`. The daemon sends
  `{type: "grant", id, token, lift, for_child}` and `{type: "revoke", id}`; pi answers each grant with `consumed` or
  `failed`. `for_child` says the block was in a process pi started (a refusal whose pid isn't pi's), not pi's own.
  When it closes, every grant ends. Without a stream (the addon didn't load), blocks offer no live answers.
- **Lifecycle** (`session/lifts.rs`, one state machine): a grant is offered, then active once consumed; an "until the
  run settles" grant is revoked at `agent_settled`, a session grant when the session ends, every grant when the
  stream closes. A grant that ends forgets that its block was asked about, so the same block in a later run is asked
  again.
- **MCP servers.** A stdio server is pi's child and keeps the sandbox it started with. When a grant for a child's
  block is consumed, the MCP extension registers each stdio server it owns again (pi connects it again at once), so
  it inherits the grant; servers other extensions registered are named in a notice pointing to `/mcp reconnect`. A
  grant for pi's own process restarts nothing.
- **Limits.** While a path is open, every part of pi's process can use it, the agent's write and edit tools included
  (the question says so); bash calls can't, since each runs in a sandbox of its own. A file opened during a lift stays
  writable after release: the sandbox checks at `open`.

**Runs from pi's process** (#407, `agent/run.rs`, `session/commands.rs`). Code in pi's process (an extension, a
workflow tool) asks the daemon to run a program where it needs to, and the daemon decides as it does for bash calls.

- **The request.** `run {origin, cwd, timeout?, reason?}`, one request for every run. `origin` is a sum type:
  `{kind: "bash_call", call_id, command, env, rerun?}` (the agent's bash tool call), `{kind: "typed", command, env}`
  (a `!` command), or `{kind: "pi", program, runtime}`. A pi run's `program` is `{kind: "shell", command}` (pi's shell
  and `shellCommandPrefix`) or `{kind: "exec", argv}` (no shell); its `runtime` is `{kind: "sandbox"}`, `{kind:
  "widened", grants}` (`[sandbox]` keys, exactly what a narrowed `[[sandbox.commands]]` grant takes), or `{kind:
  "host"}`. Only pi's process sends `run`.
- **The decision**, in order: `cwd` must be inside the checkout or its source; a saved `[[sandbox.commands]]` entry
  matching the program's text (an `argv` as shell words) decides; a session approval for that text and widening
  decides; the session's own sandbox runs without asking; a widened or host run asks the user, the block question with
  an asker of `pi` ("An extension asks to run this…"), whose sandbox side lists the entries it adds.
- **The user's own entries hold.** Before asking, a widening is checked against the launch's `[sandbox]` chain
  (`grant::check_widening`): a switch any level sets to `false`, a path at or inside one set to `"deny"` (or `"read"`,
  for a write), sockets included, and a connection or service set to `"deny"` refuse it without asking (`not_run`,
  naming the entry and its file). The widening is then resolved as a narrowed grant in the project's own file
  (`Resolver::with`), so the floor holds too.
- **Answers:** once, for this session, always (a `[[sandbox.commands]]` entry: `runtime = "host"`, or `runtime =
  "sandbox"` with the entries asked for as its `grant`; the session also approves the exact text until it ends, since
  saved entries are read at launch), or deny.
- **Where it runs.** Its sandbox carries the pi-run tag (`<session tag>-p`), so its refusals are never taken for pi's
  own (no notice, no lift question). It gets the session's launch environment, or `host_env` on the host; a pi run
  sends none. It isn't asked about after it fails: its caller reads the exit and the output.
- **The client** is `pi/extensions/__lib/run.ts`, `runProgram(program, {cwd, where, reason})`, returning `exited`
  (code and output), `timedOut`, or `notRun`. Outside a session, or in a host session, it runs the program itself.
  The workflow deletes branches (after shipping and after a failed initialization) without it: `git update-ref -d
  refs/heads/<branch> <commit>` in pi's own sandbox deletes only the ref, never asks, and refuses a branch that moved
  off the commit the caller verified. Only when `.git/config` still has settings for the branch does it remove them
  through a run widened by `allow_git_control_files`, which asks; a declined removal leaves them, and the branch is
  still deleted.

### Asking when the sandbox blocks

When the sandbox blocks something a sandboxed agent needs, the user is asked (#241), and nothing runs fully
unsandboxed unless the user chooses the host for a command (#335). Permissions decide whether the agent may make a
call; the sandbox decides what a running process may touch; when the sandbox blocks something, the user decides.

**The floor** is what no approval lifts: protected files, every configuration level and pi's agent directory (and
the folders on the way to them), pi's credentials for a command, the daemon's state and control socket, the user's
own `"deny"` and `"read"` entries and `false` switches, the files
fnox loads, and, while fnox is on, the credential denies (the sandbox could run `fnox get`) and fnox's daemon socket
(the daemon hands cached secrets to anyone running as the user). The configuration in it
changes only through a write the user approves ("Protected files"); the rest never. Only a command the user chose to
run on the host passes it, since a host run has no sandbox at all. `all` is the launch's policy with everything else open: writes
below every entry of `/` (nono refuses a write grant on `/` itself), every socket connect and bind allowed first, and
TCP listening open, then the launch's
rules with every liftable deny left out, so the floor still decides last
(`grant::liftability`, from each deny's source and target, matched exhaustively). Git's
control files and the credential denies (fnox off) aren't floor: `husky install` and Git's keychain sign-in work once
approved.

**Every bash call runs through the daemon.** A sandboxed process can't apply a new sandbox (pi-findings: "Sandboxes
don't nest"), and a refusal can't be traced to the command that caused it afterwards: macOS reports the refused
process's pid, which is usually gone. So in a
sandboxed session the daemon, outside any sandbox, starts every bash call and `!` command itself, through
`piton sandbox-exec` (`agent/run.rs`), each in its own sandbox: the session's policy, unless a grant or an approval
widens it, tagged with the call. pi, its extensions, and MCP servers stay in pi's sandbox, which carries the session's
tag; a process can't leave or widen its sandbox, so only the daemon can start one with more. Where a call runs is one
sum type the daemon decides and the runner matches (`Runtime`: the session's sandbox, a widened one with what widened
it, or the host with what put it there), so nothing runs on the host by default: a host run starts the shell itself,
with no helper and no policy, and only a saved `runtime = "host"` entry or the user's answer makes one.

- The permissions extension registers pi's own bash tool definition (rendering, truncation, session environment) with
  operations that send `run {origin: {kind: "bash_call", call_id, command, env, rerun?}, cwd, timeout, reason?}` on the
  channel and stream the answer (output chunks, then the exit, a timeout, or why it didn't run), and handles
  `user_bash` the same way (`origin: {kind: "typed", command, env}`). Outside a daemon-launched sandboxed session pi's
  own bash stays.
- The daemon accepts a request only for a bash call pi reported running (`tool_execution_start`) with exactly that
  command, once per call; a rerun only when that call's arguments asked for it (`rerun: {runtime}`). The report and the
  request come on two ways (pi's output and `agent.sock`), so a request can be read first: one for a call pi hasn't
  reported looks for the report for about 5 s, and is refused when it's still missing at the last look; one with another
  command than the reported call's is refused at once. A typed command always runs at the session's policy. The daemon
  picks the shell and `shellCommandPrefix` from pi's settings files (the agent directory's and the workspace's `.pi/`,
  neither writable from the sandbox).
- At the session's own policy the command gets the environment the extension sends (pi's shell environment); widened,
  the session's launch environment, so a request can't point a granted command at its own `PATH`. Either reaches only
  the command: `piton sandbox-exec` runs outside any sandbox until it applies one, and the dynamic loader reads `DYLD_*`
  before `main`, so every sandboxed start (pi, environment tools, Git for workers, these commands) gives the helper only
  its own variables and carries the command's environment in `PITON_LAUNCH_ENV`, which it unpacks after applying the
  sandbox. On the host, the command gets the session's launch environment, the workspace's environment tools'
  values included (as Claude Code passes its own environment to an unsandboxed command), without `PITON_AGENT_TOKEN`
  and `PITON_AGENT_SOCKET`, so it isn't taken for the session's pi. A sandboxed call gets its own
  call token instead of pi's ("The channel to the daemon"). At launch the daemon
  records which of those values came from a file the launch's sandbox can write (`launch/env.rs`,
  `SandboxEnv::agent_writable`; a tool that names no file counts as writable), and the block question shows them on its
  host side.
- When a call runs anywhere but the session's own sandbox, the daemon sends `{type: "ran", runtime: "sandbox" |
  "host", by: "grant" | "approval" | "session"}` before its output, and the extension adds a line saying where to the result. A
  sandbox run by a saved entry only says the entry widened it (its grant may be narrowed); an approved rerun says
  everything but the floor was open.
- As in pi's bash, the call ends when the shell exits and its background jobs keep running.
- **The daemon answers for every process a command starts** (`processes/`, #813). A process group isn't enough: any child
  can leave it, and `swiftpm-testing-helper` and every `mise run` task do. So a command starts in a session of its own
  (`setsid`), and its `Tree` holds everything in that session, everything that descends from it, and everything in the
  sessions those start. The daemon reads the process table every second while a command runs or left something behind,
  and every 5 s while there are only sandboxed pis; a process is its pid and when it started, so a reused pid is never
  touched.
  - **The agent's stop (the connection closes) and the timeout** end the whole tree with SIGKILL, looking again until
    nothing is left or 2 s pass.
  - **The time limit** is the bash tool's `timeout`: the agent's, else the resolved `[tools.bash] timeout` (10 minutes), which
    the permissions extension passes with the call (`permissions/time-limit.ts`), in a host session to pi's own bash. The
    daemon's timer starts with the command, so no question before it counts, and stops while the gate holds one of the
    command's connections for the user (`session::Holds`, one count per proxy user). A `!` command has none.
    Limit: the gate doesn't notice a client that gave up while its connection was held, so the timer stays stopped until
    the question ends.
  - **The memory limit** (`[tools.bash] memory_percent`, 50% of the Mac's memory; `!` commands have it too): over it, a running command ends with
    exit code 137 and a line saying what used how much (`over_memory`); what a finished command left behind is stopped with
    a warning in the conversation.
  - **What a finished command leaves running** is named in its result (`note`) and ends with the session's pi: SIGTERM,
    then SIGKILL after a second. A host run's is released instead: the user approved it on the host, often to start
    something that stays (`mise run dev`, a relay).
  - **The agent stops one sooner** with `stop_process {pid}` (`process_stop` on `agent.sock`), only its own session's
    commands'. `kill` can't: each call has its own sandbox, and a sandboxed process signals only its own.
  - **A process that wouldn't end** (another user's, as under `sudo`, or stuck in the kernel) is kept in the state
    database (`surviving_processes`) by its machine, pid, and start time, with its session and command, also once the
    session is deleted. The daemon ends and forgets only its own machine's. The session warns about it with the `kill` line, through rebuilds, a resume,
    and a daemon restart; the session is marked unread and the devices are told; the agent's result says so. The daemon
    tries again every second, and the warning goes when the process does.
  - **pi has a tree too**, so what it started itself ends with it: MCP servers, and in a host session the agent's
    commands, which pi runs. There each session its commands start has the memory limit; pi itself never does. pi
    stops a host session's timed-out command by its process group, so what leaves the group stays until the session ends.
  - Limit: when the daemon itself is killed, what its commands had running stays (a project app's ends at the next start:
    "Project apps").
- Limit: commands the daemon runs don't go through fnox's proxy. And pi reports a call running before its permission
  gate decides, so another command could ask the daemon to run a call that's still waiting for an `ask` answer; only a
  command the user granted runs widened that way, and any other rerun asks the user.

**Per-command entries** (`[[sandbox.commands]]`, `match = "bash(...)"`, a required `runtime`: `"sandbox"` with
`grant = "all"` or a table of the `[sandbox]` grant lists, or `"host"` with no grant; in a repository's committed
file, only once the user trusts it;
`CommandRuntime` in the model, so a host entry with a grant can't be represented): a matching call runs where its
entry says from the start, never failing first. The
daemon matches with a Rust port of the permissions extension's Bash analysis and glob (`agent/command.rs`), held
identical by one fixture file run by both test suites (`pi/tests/fixtures/bash-matching.json`): every command node must
match the same entry, and a command that writes a file through a redirect gets no grant. One exception, only the
daemon's (`agent/filter.rs`): a safe filter at the end of a pipe, right after a command that matches, needn't match
itself (`mise run test 2>&1 | rg fail`). Agents filter noisy output, and a grant lost to the filter asks the user
again on every run. The grant widens the whole shell, so a filter qualifies only when it can't use the widening:
`head`, `tail`, `wc`, `sort`, `uniq`, `cut`, `tr`, `grep`, or `rg`, with literal arguments, options from that
filter's allowlist (so nothing that runs a program or opens a file, named or not), no file operand, and only output
redirects, so it reads nothing but the pipe. A filter before the command, joined with `;`, `&&`, or `||`, or in a
subshell gets no exception. Widening only the granted stage was rejected: a macOS sandbox only narrows inside a
process, so the daemon would have to start the shell widened and rewrite the command to narrow every other stage. A narrowed grant's policy is
the launch's resolved again with the grant's lists added, so it never reaches the floor either.

**Who asks.** Piton asks when it sees the block: when a call run in the session's own sandbox exits non-zero, the
socket asks the session (`SessionCmd::RunFailed`, decided by `Commands::after_failure`) whether the call has a
recorded block an approved rerun lifts (`grant::command_block` against `all`). The kernel's record usually arrives
within ~5 ms, so the socket looks every 10 ms for at most 50 ms, and stops at the first look that finds a block. A
success never waits. Credential reads (ssh's key probe on every SSH Git command), blocks the floor decides, and
silenced blocks are reported, not asked; the question for any other waits its turn ("Questions" above). Every operation's
refusal reaches its call, since the default deny is tagged (below): a preferences write (`user-preference-write`, which
`all` lifts), a blocked `open` (`lsopen`, which `all` lifts), `osascript` scripting another app
(`file-issue-extension`, refused even with apps open), a signal to another process or a `sysctl` write (floor: only a
host run passes them). Refusals programs hit and recover from
(`grant::INCIDENTAL`: `open`'s and `osascript`'s `sysctl-write kern.grade_cputype` and connect to syslog's socket, and, from
`simctl` only, its graphics and preference attempts and the SIGTERM it passes on) never
ask, and are listed only when nothing else was recorded. While only incidental or silenced refusals are recorded, the
socket keeps looking until its last look, so they can't hide a real block recorded just after. When presets that are off
open every write the question is about, its note names them (`grant::preset_opening`). For `open` and `osascript`, the target check below then
decides. Two refusals never reach a call: `job-creation` (`launchctl submit`, `at`) and `forbidden-exec-sugid` (a
setuid program: `ps`, `top`, `sudo`) aren't decided by the profile's default, so their records carry no message; the
agent's `rerun` covers them. When asked, the socket sends `blocks` and `blocked`; an approved rerun's output and exit become
the call's result, and a denial or no answer sends `not_rerun` and the first run's exit. A failed call's result ends
with the blocks recorded for it (`operation target`, with why one isn't asked about), even when nothing is asked. After
the user denies a block question (Piton's or the agent's), an agent `rerun` of the same command is refused for the rest
of that run. Records
later than 50 ms (node's first refusals can take seconds) aren't chased: they stay on the call, and the sandboxed bash
tool's system-prompt guideline tells the agent that such a failure is likely a block and to ask with `rerun`.

**The block question.** The agent asks for a rerun with `rerun: {runtime: "sandbox" | "host"}` (and a `reason`) after
a command failed in the sandbox and Piton didn't ask. A command the user granted already (a saved entry, or for this
session) runs by the grant first, `rerun` or not: agents ask up front for commands they believe are blocked, and a
question the user has answered isn't asked again. It's asked once the last run of that command failed by the grant
(`Granted`). In `rerun`, `runtime` is only a hint for the side the question opens on, and
anything else in `rerun`, such as a grant, is refused. The question (`agent/command_question.rs`) has the command, who
asked (the agent with its reason, or Piton, which opens in the sandbox), the refusals the kernel recorded for the call's
last run, what `open` would do, and where it runs, a choice (the hint: sandbox at `all`, or the host; both are always
offered) whose host side brings the session's agent-writable variables. Answers, each in the chosen runtime: once; this command for the session, after which later calls of exactly
that command run there without failing or asking until the session ends (before a saved entry that matches, since it's
asked only once the entry wasn't enough; nothing saved, `by: "session"`); deny, with why; or always for a pattern (the
command and its subcommand plus ` *`, to edit), in this project (its source
checkout's `.piton/config.local.toml`) or everywhere (the global `config.toml`). Always appends one
`[[sandbox.commands]]` entry, `runtime = "sandbox"` with `grant = "all"` or `runtime = "host"`, and new sessions use
it.

Only a client answers. It waits its turn in the session's questions ("Questions" above); no answer within `approvals.timeout` (host
configuration, 10 minutes by default, or `"never"`), a dismissal, or the run ending means it doesn't run, and the agent is told which. `open` and `osascript` are decided by their target first
(`agent/open/`): `osascript` is refused; `open` of an `https://` link says it opens in the browser; another URL
scheme names the app Launch Services hands it to (`LSCopyDefaultApplicationURLForURL`, asked by the daemon) and is
refused when none does or the app is one the sandbox could have written; a file or app the sandbox could have written,
as a path or a `file:` URL (decoded to its path), is refused, since macOS would run it unsandboxed. These checks
guard both runtimes. A sandboxed rerun opens every Mach service and launching apps (`grant::all`), so an approved
`open` opens.

**MCP servers that don't work.** The pi package's MCP extension reads its servers' states from pi and tries the failed
ones again (`pi/extensions/mcp/README.md`, "Recovery"). It sends every state as `mcp_servers` when they changed: opening,
connected, dropped, disabled, needing a sign-in, or failed with the error and what tries it next (Piton, the next prompt,
or only the user). The session view shows one warning per server that failed or needs a sign-in
(`session/mcp_servers.rs`), changed in place: when Piton stops trying, and to a note when the server connects or is
turned off. A warning follows the conversation through rebuilds, after the startup notice; a note doesn't. The Environment
widget shows every server.

What the user does to a server there (`session.mcp_server`) goes to pi as a `prompt` with the extension's own command,
`/piton-mcp <action> <server>`, as `/piton-messages` does. The command only starts the action, since pi answers a
command's `prompt` when its handler ends and the session's next prompts wait for that answer; its end shows in the
states, which the extension reads again when an action starts and ends and after the user's own `/mcp`.

**Signing in to an MCP server.** pi's `/mcp login` outside a terminal announces the page's address in a notice and asks for
the address the browser is redirected to. The extension asks that as a form ("Forms" under "The channel to the daemon")
with the page as its link: the apps show an Open Link button. It's a `command`'s, so no run ends it. When the browser
reaches pi's listener on the daemon's host, the sign-in fails, or the user turns the server off, the extension closes
the connection and the form leaves every client. A server whose `auth` names a pi
provider can't be signed in to this way: its box and warning say to run `pi auth login <provider>`.

**Blocks with nothing to rerun** (an MCP server, an extension, pi itself). Every deny Piton emits carries
`(with message "piton-<tag>")`: `<session>-<random>` for pi's sandbox, `<session>-<random>-<n>` for a call's. A
leading tagged `(deny default)` replaces nono's untagged one (a profile has one default action, and the last wins), so
every refusal no rule decides carries the tag; a leading tagged `(deny file-write*)` labels writes outside every grant
(Piton asks nono for no write grants, so every later grant still wins); and the keychain's Mach denies are repeated
tagged. A blocked process's refusal an entry can't lift (a signal, a preferences write) is a notice; an incidental one
(`grant::INCIDENTAL`) is only logged.
The daemon runs one `log stream` (outside any sandbox; `log` refuses inside one) for the Sandbox kernel extension's
tagged reports and routes each to its session by tag (`daemon/refusals.rs`). A call's tag: kept for that call (shown
when it's rerun); a typed command's (`<session>-<random>-u`): the user saw it fail. The session's tag, or a call
forgotten since (its background job): a blocked process, every one brought to the user, in order, and each process,
operation, and target once (again after a live grant that answered it ends). Its question waits its turn in the
session's questions ("Questions" above), never times out, and is asked again when its dialog leaves unanswered with the
run it showed in.

The answers depend on whose block it is (`agent/block.rs`, `Live`). In pi's own sandbox (the session's tag), with its
`lifts` stream open and the live check passing (`grant::live_lift`), it's lifted while pi runs ("Lifts for pi's live
sandbox" above): **Allow until the end of this turn** (until `agent_settled`), **Allow for this session**, **Always** in this project or
everywhere when a saved form exists (the entry is saved and lifted now, and the session's later bash calls get it too,
no restart), or **Not now**. Git's control files and the keychain while fnox is off have no saved form, so only the
live answers; the question says that while a path is open the agent's write and edit tools can change it too. A call's background
job can't take pi's token, and without a stream nothing is lifted live: then only **Always** (for new sessions and
commands) and **Not now**, with why. The saved form is the `[sandbox]` entry that lifts it
(`grant::lift_for`), one key set in its table through the config writer's dotted keys (`KeyPath`, a path quoted):
`"<path>" = "write"` in `filesystem` for a write (a file or a folder alike), `"allow"` in
`network.unix_socket_connections` for a socket it connects to (one in a credential folder too, which that entry opens
for connecting) or in `network.unix_socket_bindings` for one it creates, `"<name>" = "allow"` in `macos.services`,
`allow_tcp_listening = true` for a TCP listen (`network-inbound local:*:<port>`). An entry is offered only when the
launch's configuration, resolved again with it as the nearest file's, allows the refused access. "Everywhere" saves the folder above the path's first component
that names the source or checkout as pi and Claude Code name per-folder state (the path with `/` made `-`), unless that
folder is `/`, home, directly in home, or holds a project. The question names each Always's exact entry; a dismissal
is Not now. It saves no denial, as Codex's prompt doesn't: a block the user never wants is a `"deny"` they write, and a
block an entry of theirs decides (`DeniedBy::UserDeny`: a `"deny"`, a `"read"` written to, a `false` switch, a
service deny) is only logged, never asked or noticed. A path with the refusing process's pid as a whole
number in a component is never offered as that path: the folder above it is, when it isn't under a temp folder, the
home folder or directly in it, and lifts the block; otherwise `NoLift::PerProcess` makes it a notice. A process's
credential read (nono's deny groups) is never asked about: it's a probe programs recover from, so a warning notice
(`session/notice.rs`), once per process and path. A keychain block (`DeniedBy::Keychain`: `Readable` with fnox off,
`ClosedForFnox` with it on, matched exhaustively) and a write to Git's control files are asked about when pi's sandbox
can be lifted live, and are notices otherwise. Refusals by the floor, fnox's files, and operations nothing lifts are
notices too. Every notice that can be quieted
ends with the entry that makes it the user's own (`session/notice.rs`, `Quiet`): a `"deny"` in the block's own table
for a path or a host (the folder, unless that's too broad; it closes it to approved commands too, and the notice says
so), `allow_git_control_files = false` for Git's files, and a `silence` entry for what has no path or host (a Mach
service or a TCP listen, matched by target and optionally the process name). Presets add `silence` entries of their
own (`SilenceSource::Preset`), paths among them: `claude`'s socket probes and the toolchains' bookkeeping. Notices go to the session view
and, as a `notify` record, to attached pi.nvim clients. macOS reports
only a process's first refusal and folds repeats; refusals inside commands that still succeeded aren't surfaced.

Every request and its outcome is logged in the daemon log, never a command's output.

### Project apps

A project's app, running from one checkout with a seed (#994; use in [daemon.md](daemon.md#your-projects-apps)). The project's
configuration describes it (`[apps.<name>]`, `config/model/tables/project_apps.rs`), an agent starts it by name, and the
daemon owns it (`cli/src/project_apps/`, `daemon/project_apps.rs`). A project app knows nothing about how the app is shown.

- **The agent names an app, never a command.** The definition is read from the source checkout's `.piton/`, a protected
  file, for a worker too. The agent gives a name and a seed file, whose real path must be in the checkout or the
  project's `.piton/.local/`. A definition grants nothing by itself, so it isn't part of the trust question.
- **One task per run** (`driver.rs`) runs the definition's commands and is the only one that changes its state. The state
  is one sum type with one transition function (`state.rs`): `preparing`, `seeding`, `starting`, `ready`; from there
  `reloading` and `resetting`, each back to `ready`, a reset without a command of its own through `seeding` again; and from
  any of these `stopping` then `stopped`, or `failed` with its step and reason. `failed` is set only once what the run
  started has ended, so its place is free then. A failed reload leaves the app running as it was: code that doesn't compile
  yet isn't the end of it.
- **Processes** are followed as a bash call's are ("Asking when the sandbox blocks": a session of its own, the whole tree,
  the memory limit). What each command leaves running is the run's, and ends with it. The daemon can't follow what macOS
  launches (`open`), so a run that's ready when its `start` finishes must have a `stop`.
- **Ready** is an address that answers, a text printed, or `start` finishing. The daemon asks the address from outside
  any sandbox, so the configuration takes only this Mac's, and a name is never looked up (`ready.rs`).
- **Where it runs:** the session's own sandbox, tagged `<session tag>-a<n>`, with a proxy user of its own at the gate. What
  the sandbox blocks for it is said in its output, where the agent looks for why it failed. On the host, only as
  "Launching on the host" says. Its commands get the session's launch environment without what reaches `agent.sock`.
- **A Mac app Piton builds** (`Launch::Xcode`, #999): the run's one process is the reloader, `piton xcode-app`
  (`cli/src/xcode_app/`), where the run's commands run. So the daemon never builds, parses, or writes anything in an
  agent's checkout. Its spec is in its environment; it takes asks (`reload`, `open`) as lines of JSON on its input and says
  `ready`, `building`, `updated`, `quit`, and `failed` the same way on its output (`project_apps/xcode.rs`). When its input
  closes it quits the app and ends, so a killed daemon leaves no app; and the library in the app quits it when the reloader
  is gone.
  - *Build:* `xcodebuild` with every function replaceable, opaque types erased, and no hardened runtime, all on its command
    line. An app for macOS 26 or later only is built for macOS 15, with availability checks off: `some View` is then erased to
    `AnyView`. SwiftUI's newer eraser, `DebugReplaceableView`, crashes at launch in a `List` over data whose rows are views of
    the project's own (Xcode 27.1, macOS 27.0.1). The project's own builds still check availability. Each module's files and compiler arguments come from the build's log, and are kept beside the products, since Xcode
    logs a module only when it compiles it.
  - *Hot reload:* the changed file and the version the app runs are compared by their syntax trees (`plan.rs`). When only
    bodies of computed properties and methods differ, in types that aren't classes, generic, or nested, they're compiled
    with the module's arguments as `@_dynamicReplacement`s, linked against the app, and loaded into it (`patch.rs`).
  - *Loaded doesn't mean shown.* The library in the app (`loader/`, compiled with the Mac's Xcode at the first start) runs
    the bodies of the changed views again and answers how many of each ran. None of one, no answer, or a private name of
    SwiftUI's that's gone: it's built and opened again. So is anything the plan isn't sure of. A build only costs time.
  - *Focus:* `open -g`, and in front only when the app was the front one as it was quit.
  - *Platform:* only `mac.rs` opens and quits a Mac app, and `build.rs` names the Mac as its destination; the plan, the
    patches, and the library are written for the Simulator too (#998).
- **One holder at a time** (`ProjectApps::claim`): a name once per checkout of a project, or once per Mac with `once_per =
  "mac"`. A start that finds its place taken is refused with the holder; `replace` asks the user when the holder is another
  session's, and stops exactly the run they were told of.
- **It ends with its session:** the session's task waits for its runs to end before it says the session ended
  (`Hooks::ending`), so a worker's deletion and the daemon's shutdown wait too. `stop` has 20 s.
- **After a crash:** `project_apps` in the state database has each live run's `Spec` and its processes (each by its pid and when
  it started), never its environment. Its folder is a number, that of the checkout the start looked at, and the paths are
  read from that folder's row; a start whose folder can't be recorded is refused. The next start ends them, then runs
  `stop` with the same folder and variables, its environment and sandbox resolved again, before any session resumes. That
  needs the very repository it ran in, by its number, or the place that one was moved to. A worker Piton didn't make goes by
  its path: its row names no repository. A sandboxed run's `stop` never runs on the host: when
  its sandbox can't be resolved, it doesn't run.
- **Its output** is the last 256 KB, in memory, for its own session's agent: every sandbox can read the daemon's `logs/`.
- **Shown** in the session's `context` line (`project_apps`), so in the Apps widget and, for the keyboard, in the session
  menu. Open is the user's alone (`session.project_app`): the daemon opens the address, or the Mac app of a run on the host.
  An app the agent built runs outside every sandbox once it's opened, so a sandboxed run's is never opened.

The agent's side is `project_app` on `agent.sock` (`agent/project_apps.rs`) and the pi package's `project-apps` extension, whose tools
are there only when the project describes a run.

### Launching on the host

One set of rules for what an agent has the daemon launch outside every sandbox: project apps now, and deploying (below) once
it's built.

1. **The user allowed it,** for one repository and exactly what they were shown. No repository, configuration file, or agent
   can. A kept answer is in the state database (`project_app_host_answers`), beside the trust decision and for the same
   `project_folders` row. It ends with that decision, in the same transaction: a reset, a no, or a yes for another of the
   project's repositories. It counts, and is offered, only where pi loads the project's own files (`WorkspaceTrust::pi_trusts`).
   Saving it is refused when trust changed since it was checked.
   - *What runs by it ends with the trust* (`Permission::Always`, `Daemon::end_always_allowed`), not when a newer "Always allow"
     for the same app takes its place. Each command but `stop` starts under
     the run's `Starts`, which closes first, so nothing of it starts once the answer ended.
   - *A start looks again after its last wait* (`Daemon::confirm_start`): the definition, the answer, and the repositories it
     was planned for. Its run is claimed before, so an answer that ends at that moment finds it.
2. **It's trust in the project's agents.** What runs is code from a checkout the agent writes, whatever the command says.
   The question says so.
3. **A request names something** configured or built in, never a command, a path to run, or arguments.
4. **What runs comes from the source's protected configuration,** or Piton's own list, and in the session's own checkout.
5. **The command gets the launch environment** without the session's token, and is followed and ended by the daemon.
6. **What exists once per Mac has one holder,** and taking its place is the user's choice.

### Deploying from a sandbox

Status: planned. Today installs are host-only (`mise run cli:install`, `apps:mac`, `apps:iphone`, `apps:ipad`).

An agent in a sandboxed session may deploy what it built: the daemon, the Mac app, or the iOS app on the iPhone or
iPad. It follows "Launching on the host": the user allows a project's agents to deploy once, since a person approving
each deploy adds no safety (the code the agent wrote runs on the host once deployed, whoever runs the deploy). What
deploying must not do besides is disrupt work in progress, and that's what gates it: the daemon decides when a deploy may
take effect, and an agent can't skip that check.

The sandbox keeps every restriction it has. A deploy is a request, and the host does the work:

- **Deploy socket.** The daemon listens on a second Unix socket (`~/.local/state/piton/deploy.sock`, `0600`). The
  sandbox closes the state folder, so this feature adds an allow for it, making it the only Piton socket the sandbox
  allows besides `agent.sock`. It speaks one request, `{deploy: daemon | mac | iphone | ipad,
  checkout}`, and nothing else: no session control, no host launches, no paths or arguments to run. The control
  socket stays out of the sandbox.
- **Checkout.** The daemon builds from the checkout the request names, accepted only when it's a source or a worker
  that resolves under a known project (as for launches, "Workers"). It runs the existing `mise` task there, on the
  host, with the user's environment: signing, `/Applications`, `launchctl`, and `devicectl` happen in the daemon's
  context.
- **One at a time.** Deploys run in order: they share build folders and devices. Build output goes to
  `logs/deploy/`, which the sandbox can read.
- **CLI.** `piton deploy daemon|mac|iphone|ipad [--from <checkout>]` sends the request (over the deploy socket in a
  sandbox, over the control socket on the host) and prints the outcome; `piton deploy status` shows a pending one.
  Refusals are typed and exit 4, like `piton worker`.

#### Gates

A deploy builds and installs at once when that disrupts nothing, and otherwise waits for a safe moment or is refused,
per target:

- **Daemon.** Replacing the daemon restarts it, and a restart ends every pi (see "Deferred": sessions don't survive
  restarts; they continue from their files, and an in-progress turn is lost). So the daemon is swapped only when no
  session is busy: `working` (a run or a compaction), `needs_input` (a pending dialog), or `stopping`. Idle sessions
  don't hold it back; their clients reconnect (pi.nvim reattaches, the apps resume from their sessions' files).
  - The request builds and signs the new binary right away and stages it next to the installed one. A build failure
    is reported and nothing changes.
  - The swap then waits until every session is idle. That includes the requesting agent's own session: its turn ends
    before the restart, so the agent never cuts itself off mid-turn. The reply says the daemon is staged and which
    sessions it waits for.
  - While a swap waits, the daemon state carries it (`deploy: {target, from, waiting_for: [sessions]}`), the apps
    show it, and the user can restart now (Mac app, or `piton deploy daemon --now` on the host). `--now` isn't
    accepted on the deploy socket. A newer request replaces a staged one.
  - Swap: the old daemon stops every pi as on shutdown, moves the staged binary into place, keeps the previous one,
    and asks launchd to restart it. Before exiting it starts the previous binary as a watchdog: if the new daemon
    doesn't answer on its socket within 30 s, the watchdog restores the previous binary and restarts it, and the
    failure is logged. A broken daemon can't be fixed by a deploy through itself, so it must never stay installed.
- **Mac app.** Replacing it quits and relaunches Piton.app. That ends no session: the app reconnects and resumes
  every watched session from its last `seq`. Not gated by sessions. Gated by the app's outbox: a message not yet
  confirmed is kept on the device but waits until the relaunched app reconnects, so the app is replaced only when its
  outbox is empty (it reports this in its hello and on change; an app that doesn't report it is replaced at once).
- **iPhone, iPad.** Installing relaunches the app on the device, which ends nothing on the Mac. The device must be
  paired and reachable; otherwise the request is refused (`device_unavailable`). Gated like the Mac app when that
  device is connected to the daemon.

The gates apply to every deploy, the user's included: on the host, `mise run cli:install` goes through the same
request while a daemon is running (and installs directly when none is). `--now` is the user's override, never an
agent's.

### The dev instance

A branch is tested on its own daemon and Mac app, beside the installed ones, so testing never restarts the daemon
the user's sessions run on (`mise run dev`, `cli/src/dev/`; use in [development.md](development.md)).

- **One folder,** `~/.local/state/piton-dev/`, holds everything of the instance, and each start recreates it: `state/`
  (the socket, the database), `config/` (its global tier: Piton's defaults with the user's sandbox presets and Tailscale command), `bin/` (the `piton` it runs, a
  copy, so a build in the checkout doesn't change a running daemon's helper), `logs/`, `sessions/` (pi's files, through
  `PI_CODING_AGENT_SESSION_DIR`, set after the login shell's environment is read, so the user's own never wins), `projects/` with their `remotes/`, the app chat's `chat/`, and the app's `unsent/`.
  Only a folder with the instance's marker is deleted. It isn't in the checkout: a socket's path may be at most 103
  bytes.
- **Never a copy of the real database.** Its rows point at the user's checkouts, workers, and conversations: a second
  daemon on them would resume live sessions on files the installed one writes, deliver waiting messages again, and
  delete real workers. A seed makes what a change needs instead.
- **A seed is data,** TOML that the branch's own types validate, not a script: an agent writes it, and it's read on
  the host. Stopped sessions are written through `state::State` and as pi session files; live ones start through the
  creation route on the end-to-end tests' scripted model.
- **Debug builds only,** as a moved socket is. The daemon to stop is found by asking the kernel which process listens
  on the instance's socket, never by a saved pid.
- **On the phone and the iPad** the dev daemon is reached over the tailnet like the installed one, on port 7358. A device
  can't tell when the instance is recreated, so Piton Dev keeps no unsent work there.
- **Piton Dev** is each platform's second app target, from the same sources. Its Info.plist names the instance (`PitonInstance`), which picks its
  socket, logs, and unsent work (PitonKit's `Instance`); its bundle ID keeps its preferences and windows apart. The Mac's
  starts as its daemon's host every time, or as a Mac never set up (`--onboarding`); its role can be changed until it
  quits. The host setup it checks and fixes is the instance's, with the instance's `piton`, configuration, and a CLI link
  inside its folder. That code is `apps/macos/Dev/`, which only Piton Dev is built with; Piton has `apps/macos/Installed/`
  in its place.

## Scope

### v1

1. Daemon: launching pi with the mise environment, registry, Unix socket, `piton attach` joining sessions with its exit codes,
   id multiplexing, `switch_session` and the move sequence, replay, writer, `piton stop`, `piton ls`.
2. Keep-awake assertion.
3. Session view model and the `view` protocol over the tailnet WebSocket.
4. Piton.app: session list, session view, send/steer/follow-up/abort, dialogs, start/open sessions.
5. APNs notifications with inline reply.
6. LaunchAgent registration, sleep helper.
7. Deploying from a sandbox, with its gates.

Order: 1–2 first, verified with a scripted client against real pi and then with pi.nvim; 3–6 after. Progress is
tracked in the tracker, not here.

### Deferred

- Sessions surviving daemon restarts (a shim process per session owning pi's stdio). v1 keeps per-session state
  self-contained so moving it into a shim is mechanical. Until then, restarting Piton ends every pi; the daemon resumes
  its live sessions from their files when it starts (an in-progress turn is lost).
- A "dialog resolved" record so other clients close a dialog answered elsewhere.
- Diff review on the phone (needs workspace file access, cf. pi.nvim #29).
- Creating sessions from Neovim: pi.nvim only joins sessions; creating needs a Neovim client of the `view` protocol
  (#339).

## Upstream watch

Upstream pi has been building multi-client support: a "server mode" (badlogic in pi#4737) and PR pi#7409 (merged
2026-07-31, `packages/client`/`packages/server` with shared/exclusive session leases; those packages are no longer on
`main`). None of it is in pi 1.5.2. Keep Piton's pi-facing side behind one adapter so a future server mode replaces it
rather than the daemon.

`pi-durable` (experimental, in the same repository) is a library for building your own agent harness in your own
process, with its own storage; it doesn't use the pi coding agent's sessions, settings, extensions, or RPC. Piton
stays on the pi coding agent for now (2026-11-13), but a later switch to a pi-durable runner is a real option: it
would bring restart-durable runs, Piton-owned provider login, and a Piton-owned Neovim client. So Piton's interfaces
are designed for the runtime to be replaced:

- **Clients never see pi.** The `view` protocol, `settings.set`, and `daemon.state` speak Piton's own model
  (sessions, items, dialogs, settings); no pi RPC record, pi setting name, or pi file path crosses to a client.
  `piton attach` (pi.nvim's raw RPC) is the one pi-shaped surface, and it's kept separate.
- **One runtime boundary in the daemon.** Launching, the session task's pi I/O, and the RPC-to-view translation
  stay together behind one adapter; nothing else in the daemon reads pi records.
- **Configuration is Piton's.** The resolver's parts (permissions, MCP, rules, skills, policies, workflows,
  settings) are runtime-neutral; only their delivery is pi-specific (a pi extension today, hooks and sections in a
  pi-durable runner). Which of Piton's parts a session gets is Piton's decision at launch too: the daemon passes
  the pi package's enabled parts on pi's command line (workflows only where `[workflows]` is on). Turning each
  area of Piton on or off, and how cleanly each is isolated, is #482. Settings Piton adds (daemon, sandbox, host and client preferences, and what Piton's
  extensions read) live in Piton's files, never in pi's `settings.json`. pi's own configuration (its
  `settings.json`: default model, theme, packages; `auth.json`, keybindings, sessions, a project's `.pi/`) stays
  pi's, and Piton doesn't write it. If the apps ever change something pi owns (the default model, say), it's a
  Piton setting the adapter applies to pi.
- **pi-specific pieces are named as such:** the protected `.pi/` folder, skill discovery through
  `resources_discover`, `PI_CODING_AGENT_DIR`, and pi's session files. They're the parts a switch removes.

## Open questions

1. A collision caused by a `switch_session` Piton can't see (extension, pi's `/resume`): can Piton detect it, and
   should it report only or also stop one side? Researched in #210.
