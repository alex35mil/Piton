# Review Extension

Registers a `review` tool: one independent, read-only review of a change, by a reviewer pi in a fresh context.

## Usage

Ask for a review of any change and the agent calls `review` with a target:

- `uncommitted`: staged, unstaged, and untracked changes against `HEAD`;
- `commit`, `range`: one commit, or commits from a base to a head;
- `branch`: the current branch since its merge base with a base, through the working tree;
- `paths`: files or folders as they are.

Pass what the change must do as `context` (requirements, decisions, policies that apply, earlier findings to verify). Without it, the reviewer checks correctness, regressions, and security. The tool returns the findings, each blocking or a note, and a signoff. It saves nothing of the review: run it again with the earlier findings in `context` to verify fixes.

The result's `details` declares the validated report as a view (`{view: {type: "review", findings, signoff}}`, the convention in `__lib/tool-view.ts`), so Piton's apps show it as a findings card. The text result is the same rendered report.

The reviewer is read-only: it runs with the rules and permissions extensions, file reads, and the `git_read` tool (read-only Git subcommands without a shell). `model` picks the reviewer's model; extension providers must be enabled in the invoking session.

## Layout

- `index.ts`, `standalone.ts`: the extension and the `review` tool.
- `engine/`: running a reviewer and a review round (`round.ts`, `agent.ts`, `model.ts`, `subagent.ts`), its findings (`findings.ts`), diffs for prompts (`diff.ts`), the reviewer's `git_read` tool (`git-read.ts`), and the prompt pieces every review shares (`prompt.ts`). Workflow reviews (Tasks, Epics, incoming PRs) call the engine with their own prompts and round folders.

The engine and the tool never import from `pi/workflows/`.

**The standalone review.** `standalone.ts` verifies refs with `git rev-parse --verify --end-of-options` (they can't start with `-`) and requires paths inside the repository. The prompt embeds the target's diff from `engine/diff.ts`; targets that include the working tree tell the reviewer to read untracked files, which the diff leaves out. It runs `executeReviewRound` with the `filesAndGit` toolset in a temporary directory that is always removed, and returns the rendered report. A failure keeps the reason and any unvalidated output and drops the removed round's file paths. It reads no Project Policies, which belong to workflows.

**The engine.** `findings.ts` owns finding fields, the two severities (`blocking`, `note`), report parsing, and canonical rendering. A report is `blocked` exactly when it has a blocking finding; parsing rejects a mismatch. Parsing accepts exactly one report object surrounded by prose or a code fence, then validates it strictly and names missing or unexpected keys. `agent.ts` runs the read-only reviewer subprocess in a private session directory that `round.ts` creates per round and always deletes; the child keeps `--no-extensions`, `--no-skills`, and `--no-prompt-templates`, loading the rules and permissions extensions and, for `filesAndGit`, `git-read.ts`. `model.ts` resolves the reviewer through pi's model resolver with the invoking session’s active providers. For an extension provider the child also loads its entry file and `provider-guard.ts`, which checks the registration and a fingerprint of the selected model and endpoint before prompting. `subagent.ts` tells piton's daemon, in a Piton session, which model the reviewer runs on, when it starts and ends, and the tokens and cost of each of its responses. The daemon keeps those, also for a standalone review, and nothing of what was read or found. A review goes on uncounted when the daemon can't be told. `round.ts` shares execution, report, transcript, and outcome persistence: an invalid report resumes the session once with the validation error, then writes `invalid-report.md` and throws with the output marked unvalidated.

**`git_read`.** `engine/git-read.ts` registers it only in reviewer subprocesses. It runs one allowlisted subcommand through `execFile` without a shell, with `GIT_TEST_DISALLOW_ABBREVIATED_OPTIONS=1`, hooks, fsmonitor, pager, colour, external diff, signature verification, content filters, and custom merge drivers disabled, and refuses inherited relocation variables. It refuses arguments that write files, run programs, or read untracked, ignored, or out-of-repository content, including any abbreviation of a refused long option, and requires `--write-tree` for `merge-tree`. Reviewer tools run under the user's permission settings with no UI, so under `default_mode = "ask"` they must be allowed by name.

## Configuration

Piton keeps a session's reviewers as a list, which has one until a review can run several: the daemon refuses another
length. The engine reads fresh agent facts once per round. A correction keeps the
same provider and model as the original report. By default
(`@main`) it follows the invoking context’s model and thinking level, also when pi runs outside Piton. Pin only
the level with `@main:high` or choose a fixed `provider/id[:thinking]` in a model profile or the prompt.
An explicit tool model overrides that choice for one review. See [Models](../../../docs/daemon.md#models).

For an extension provider, the shared [provider lookup](../__lib/providers.mjs) runs enabled extension
factories without a session, in the invoking workspace under its current trust. The reviewer loads only
the chosen provider alongside its own tooling. One file must register it at startup without help from
other extensions. The reviewer denies project trust when running in a different directory. Discovery and
review skip package installs. Before prompting, the reviewer checks that the provider registered and
that its model and destination match the invoking session, including any URL supplied at sign-in.
The tool allowlist limits the model, not the extension's code: only enable
providers you trust.
