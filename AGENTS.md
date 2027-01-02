# AGENTS.md

Piton: the user's setup for running pi coding agents on macOS.

## Areas

- `pi/`: the pi package (TypeScript): extensions, skills, and the Epic and Task workflows. Rules for it are in
  `.agents/rules/` and load by path. The workflows (`pi/workflows/`) are optional per project: nothing outside them
  imports from them (`pi/tests/package-boundaries.test.ts`); shared code lives in `pi/extensions/`.
- `cli/`: the Rust crate for the `piton` binary (daemon + CLI). Owns `pi --mode rpc` processes so sessions outlive their clients, creates
  and deletes worker clones, and serves the apps. pi.nvim (public) joins running sessions through `piton attach`.
- `apps/`: the Swift side (iOS, iPadOS, macOS). All code lives in Swift packages under `apps/packages/`; app targets
  (`apps/ios`, `apps/macos`) stay thin.
- `relay/`: the notification relay (TypeScript): takes a daemon's notifications and hands them to Apple. Each
  relay has one key, for one Piton's iPhone and Mac apps: dev and local on a Mac, production as a Cloudflare Worker (`relay/README.md`).
- `nvim/`: the Neovim plugin (Lua) over `piton worker`: the agent picker, tabs, worker deletion. Public API and
  integration hooks are in `nvim/README.md`; no globals or built-in keymaps. Snacks and pi.nvim are dependencies,
  not the user's dotfiles. `mise run nvim:test` loads every module and tests the UI boundaries in clean Neovim.

Each area's code structure (where a new module, file, or type goes, and how it's named) is a path-scoped rule in
`.agents/rules/`: `cli-structure.md`, `pi-extensions-structure.md`, `pi-workflows-structure.md`, `apps-structure.md`,
`nvim-structure.md`. Update an area's rule in the same change that reshapes its structure.

## Docs

- `docs/design.md`: problem, principles, architecture, scope, and what Piton relies on from pi.nvim. Read before
  changing architecture or protocols.
- `docs/next-architecture.md`: the agreed design for local-first work, scopes, accounts, and runners, not built yet. Read before
  planning work on the state database, trackers, or the workflow tools.
- `docs/pi-findings.md`: pi RPC behavior Piton relies on, verified against real pi. Re-verify before relying on
  anything not listed.
- `docs/development.md`: layout, tasks, sandbox, signing.
- `docs/daemon.md`: running the daemon and CLI, configuration.
- `docs/logging.md`: local logging controls, bounded files, collector setup, and sandbox log access.

## Rules

- Piton hasn't shipped: never add compatibility for earlier versions (format version bumps, aliases, messages naming
  removed keys). Change formats in place. The exception is the state database (`cli/src/state/db.rs`): its schema
  changes only through a new migration appended to `MIGRATIONS`, never by editing an existing one, so a database
  already at that version is migrated instead of silently missing the change.
  **One exception, for #1070:** the schema in `docs/next-architecture.sql` replaces `MIGRATIONS` as a new version 1, in a
  new file. `piton` refuses to open the old database and names the conversion, which is the only code that reads it. From
  then on, the rule applies as before. Until the conversion, Tasks of #1070 edit version 1 in place
  (`cli/src/state/schema.sql`).
- Clients hold no logic. Branches, names, and every other decision live in the piton core (`cli/`); the apps, the
  Neovim plugin, and the pi package's tools send intent and show results. Design for the native apps first; the
  Neovim plugin adapts to the core afterwards.
- The Inspector is internal: the full-window view that features such as the explorer (files and diffs) and Mermaid
  diagrams are built on. Its name never reaches the user: not in configuration keys, settings, action names, labels,
  tooltips, or `docs/daemon.md`. Name what the user sees there by its feature (Explorer, a diagram). Code and
  `docs/design.md` may say Inspector.
- Piton is a product: design for every user's setup. This machine's configuration, Git settings, and checkout state
  are one example, never the basis for a design decision. Use them only to reproduce or verify behavior.
- Run project tasks through mise from the repository root: `mise run <task>` (`pi:test`, `pi:typecheck`,
  `cli:build`, `cli:test`, `cli:lint`, `apps:build`, `apps:test`, `nvim:test`, `relay:test`, `build`, `test`, `lint`, `format`).
  `mise tasks` lists them. Tests are grouped by what they need (`pi:test:unit`, `pi:test:sockets`, `cli:test:unit`,
  `cli:test:sockets`, `cli:test:host`, `apps:test:unit`, `apps:test:e2e`): the aggregates run what the environment
  allows and list the groups they skipped (`docs/development.md`).
- Run tests only through those tasks, also a few of them or a temporary probe (`mise run apps:test:unit --filter <pattern>`):
  they end a hung run and name the test that hung. Never run a bare `swift test`. When a run times out, find out why that
  test hung before running it again.
- Never load the machine on purpose (busy loops, stress tools, long repeated test runs) without asking the user first,
  saying how heavy it is and for how long: they're working on it.
- Look at every UI change before its PR opens: `mise run apps:render <screen>` draws the app's screens from fixed data to
  PNGs, in the sandbox, with nothing shown. Draw each screen the change touches, in every state and layout it affects,
  light and dark, open the PNGs with the read tool, and fix what's wrong. When the change concerns focus, keys, clicks, or
  a menu, do them (`--do`) and check the focus it reports too. A state no screen has gets one in
  `apps/packages/PitonScreens/Sources/Screens/`. The PR says what was looked at, and what a picture can't show (iOS's own
  code, blurs) and so wasn't (`docs/development.md`, "Seeing and driving the UI").
- For what a render on the Mac can't show (touch, the on-screen keyboard, iOS text selection, UIKit rows, sheets), and only for
  that, use an iOS Simulator through `open_ios_app` and the screen tools, never `simctl` scripts or a throwaway app of your
  own: `mise run apps:screens` builds the prepared screens as an iOS app, and `mise run apps:build` Piton's own
  (`docs/development.md`, "In an iOS Simulator").
- `apps:bench` (`piton-bench`) takes over the user's screen while it runs: its window stays in front and receives the
  scroll and key events it sends. Run it only for a reason you can name: a Task's before and after measurements, a
  regression it showed that needs finding or a fix that needs confirming (bisecting commits, checking a fix), or the
  user asking. Never run it just in case, to explore, or for what a unit test or a probe that doesn't take the screen
  can answer. Each run measures only the phases the reason concerns (`--phase`). Don't ask or wait for the user: say in
  one line why it runs, that it's taking the screen, and for how long, then run it (`docs/development.md`, "Measuring
  the conversation").
- To run or show a branch's app, use the dev instance, never `cli:install` or `apps:mac`: it runs the checkout's daemon
  and Piton Dev beside the installed Piton and ends no session of it. Asked to run it, do it all: write a seed for the
  change in the worker's `.piton/.local/`, check it with `cli/target/debug/piton dev check <seed>`, then call
  `start_app` with `dev` and the seed (without that tool, ask for one host run of `mise run dev --seed <seed>`), and ask
  for a host run of `dev:iphone` or `dev:ipad` when a change to the app should be seen there. The user approves the run and
  types no commands (`docs/development.md`, "Testing a branch beside your Piton").
- `apps/Piton.xcodeproj` and `apps/*/*Info.plist` are generated from `apps/project.yml` by XcodeGen. Never edit or
  commit them; Info.plist keys go in the target's `info.properties`.
- Piton must not change how pi works: the daemon runs `pi --mode rpc` as the user would and never touches pi's
  settings, agent directory, session files, or extensions, except to write a change to a protected file (pi's agent
  directory included) that the user approved as a diff, to delete a session's file when the user confirmed deleting
  that session, and, only when the user moves a project themselves, to write its conversations anew with the new folder
  and delete each old file once the new one is complete and the project uses it (`cli/src/pi/relocated.rs`).
- Domain modeling: sum types matched exhaustively, no wildcard arms over domain enums (enforced by clippy lints in
  `cli/Cargo.toml`), typed errors.
- Installing or launching (`cli:install`, `relay:dev`, `relay:local`, `relay:install`, `relay:uninstall`, `relay:status`, `dev`, `dev:stop`, `dev:iphone`, `dev:ipad`, running an app), device-log collection (`logs:install`,
  `piton logging collect`), and `cli:test:host` are host-only. For any of them, ask for a host run up front with the
  reason, and never start it in the sandbox first. In a sandboxed worker, build and run the other test groups. Agents read the dedicated
  `~/.local/state/piton/logs/` directory, never its parent or the daemon socket.
- Host steps for the user: list them in the final message with each step's exact commands or edits, never a pointer
  to notes. For configuration, read the user's files first and say what changes on this machine, or that nothing
  does. `config.local.toml` files (a checkout's or a parent's `.piton/`, the global `~/.config/piton/`) are
  gitignored, so `rg --files` skips them: take the list from `piton config check` in each project, or search with
  `rg --files -uu`. Say which steps end live sessions (the agent's own included), keep to one daemon restart as the last step,
  and say which branch the host checkout must be on.
- When a change alters documented behavior, update the docs in the same change.
