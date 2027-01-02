# Piton: pi package

The [pi](https://pi.dev) package of [Piton](../README.md): extensions, skills, and coding agent workflows.

> [!IMPORTANT]
> This setup is built for [pi.nvim](https://github.com/alex35mil/pi.nvim). Some extensions (notably [permissions](./extensions/permissions/)) rely on the Neovim plugin for UI interactions like edit reviews. Using this package with the pi TUI will most likely require adjustments.

## Requirements

- Minimum supported Pi: **1.11.0**
- Last validated Pi: **1.11.0**

Upgrading from an older version? See the [upgrade guide](UPGRADING.md).

## Loading

Piton's daemon loads the package into every pi it launches, on pi's command line, not through pi's `packages` setting: `--extension <package>` for the extensions and skills below (this folder's `package.json` declares them), and `--extension <package>/workflows` for the workflows, only in a project that uses them (`[workflows] enabled`, on unless set to `false`). Remove the package from pi's `packages` setting, or it loads twice. The package ships with Piton; a development install sets `[pi] package` in `config.host.toml` to this folder ([daemon docs](../docs/daemon.md)). A pi started outside Piton gets none of it.

Nothing outside [`workflows/`](workflows/) imports from it (`tests/package-boundaries.test.ts`), so everything else works with the workflows off.

## Extensions

- [**app-control**](extensions/app-control/) — `open_ios_app`, `open_page` (with `navigate_page` and `resize_page`), and the tools that see and act in an open app (`view_screen`, `press_on_screen`, `type_on_screen`, `scroll_screen`, `drag_on_screen`, `read_screen_output`, `close_screen`), in a Simulator or a browser of the session's own
- [**project-apps**](extensions/project-apps/) — `start_app` and what's done to a running one: the project's app from the session's checkout, with a seed, through piton's daemon; only in a project that describes one
- [**ask**](extensions/ask/) — `ask`: the agent asks the user to choose or fill something in through piton's daemon, and gets the typed answer
- [**chat**](extensions/chat/) — a chat's internal session only: message stamps, the previous session's carry-over, essential memory with `remember` and `forget`, `history_search` and `history_read`, and the long-run safety net
- [**context**](extensions/context/) — `/context` command for session introspection
- [**fetch**](extensions/fetch/) — `fetch` tool for retrieving URLs as markdown
- [**items**](extensions/items/) — `find_items`, `read_item`, `create_item`, `change_item`, `comment_on_item`, `edit_item_comment`, `set_item_stage`, `waive_item_blockers`: the agent works with its project's items, which Piton keeps, through piton's daemon
- [**mcp**](extensions/mcp/) — MCP server integration
- [**permissions**](extensions/permissions/) — tool execution control with allow/deny/ask rules
- [**piton-context**](extensions/piton-context/) — Piton's one system-prompt section, `<piton>`, that features contribute short notes to (the workflows today)
- [**previews**](extensions/previews/) — `show_mockup`: the agent shows the user a mockup, in variants and revisions, which they open in the apps' Review Panel and comment on; `pick_variant`: they choose one of its variants, and the agent waits
- [**processes**](extensions/processes/) — `stop_process`: a sandboxed session's agent stops what its own commands left running, through piton's daemon
- [**queue**](extensions/queue/) — hands the session's queue to piton's daemon, so the apps show each queued steer and follow-up and can edit, remove, or switch it until it's delivered
- [**review**](extensions/review/) — `review` tool: an independent read-only review of uncommitted work, a commit, a range, a branch, or files; its engine also runs the workflows' reviews
- [**rules**](extensions/rules/) — rule files injected into system prompt, starting with the package's base rules (`rules/`); turn one off with `[rules] <name> = false` in `config.toml`
- [**skill-commands**](extensions/skill-commands/) — `/<skill> <text>` and `/skill:<name> <text>` reach the agent as the text and "Use the <name> skill.", with the message's images
- [**starts**](extensions/starts/) — `start_session` and `request_start_permission`: any session (but the Assistant) starts work the user asked for through piton's daemon, which asks the user; `retry_session` retries one that couldn't start
- [**status**](extensions/status/) — runtime and rate-limit status entries for pi.nvim
- [**template-pastes**](extensions/template-pastes/) — a long paste in a message for a prompt template reaches the agent whole, instead of split into arguments
- [**user-news**](extensions/user-news/) — `tell_user`: the agent has important news that needs nothing from the user, and piton's daemon tells the user's devices
- [**user-request**](extensions/user-request/) — `request_user`: the agent says why it stops for the user, and piton's daemon tells the user's devices
- [**web-search**](extensions/web-search/) — `web_search` tool via Brave Search API
- [**workers**](extensions/workers/) — `list_workers`, `delete_worker`: worker operations through piton's daemon, which asks the user

## Skills

- [**commit**](skills/commit/SKILL.md) — `/skill:commit` creates an authorized, focused Git commit while preserving unrelated work. The bundled skill follows the repository's commit style; Conventional Commits are the default only when no style is established.

## Project workflows

Optional, per project: `[workflows] enabled = false` in any `config.toml` (the global one for a default) leaves them out entirely, with no commands, skills, tools, or parts of Piton's system-prompt section. Workflow operations are discovered on demand through the existing permission-aware Codemode instead of declaring the full catalog in every request. See [tool discovery](workflows/references/tools.md). Reviewer subprocesses load the selected Claude Code provider only when needed, while retaining their read-only isolation.

[`workflows/`](workflows/) contains reusable workflows for Epics and Tasks:

- `/project-setup` — configure the tracker, forge, branches, and policies in prefilled forms;
- `/epic` — plan and maintain an initiative of Tasks; accepting the plan creates a queued issue per Task;
- `/task` — start or resume a Task: standalone work, or one of an Epic's queued Tasks;
- `/backlog` — future-work intake of Epics and standalone Tasks into the tracker;
- `/todo` — ready-work intake of Epics and standalone Tasks into the tracker;
- `/pr` — privately review an incoming PR. You approve a checkout only after seeing a safety score, and each fix, push, publication, and merge needs its own approval. See [incoming PR handling](workflows/references/pr/incoming.md).

Say “Report this workflow issue” to prepare a sanitized report of a Piton problem. The agent drafts it, you approve it, and it gives you a link that opens a pre-filled GitHub issue on Piton for you to submit. See [workflow reporting](workflows/README.md#report-a-workflow-problem).

A project that uses workflows has a tracker (GitHub or Linear) and a GitHub forge, each optional. The tracker object is each Epic and Task's identity, and every Deliverable ships through a merged PR. Workflow artifacts live under `.piton/.local/` and never enter Git. Runtime provider operations use Pi-registered MCP tools through the same permission extension as every other agent. Guided setup may additionally inspect Linear and provision an explicitly approved GitHub Project through credential-isolated direct APIs. See the [workflow setup and artifact guide](workflows/README.md).

## Parallel workers

Run several Tasks at once, each in its own copy-on-write copy of the repository with Pi inside Piton's sandbox on the macOS host. Workers share workflow artifacts with the source checkout through symlinks, and a sandboxed session's runtime lets them use separate `[tools.permissions.sandbox]` rules. Piton creates and deletes workers and launches Pi in them; see the [repository root](../README.md).
