# Project Policies

## Changing today's system (Epics #1070, #1089, #1090, and their Tasks)

Applies to planning, implementing, and reviewing every Task of these Epics, and any other work that builds a part of `docs/next-architecture.md`. Most of today's behavior was decided for a reason, often a bug or a leak that already happened. The design itself needed many corrections for forgetting such reasons, so neither the design nor an approved plan proves that a change is safe.

**Temporary.** Whichever of the three Epics finishes last removes this section: its Task list has a closing Task for it, and the Epic isn't completed before that. The same Task removes `docs/next-architecture.md` and `.sql`, once what they say is in `docs/design.md`, and their mentions in `AGENTS.md` and `docs/design.md`. If an Epic is canceled, ask the user whether the rest still needs this.

- **Always plan it.** These Tasks never take the direct path.
- **One concern per Task.** Split a Task whose parts can be built and checked apart. A security change is never a side effect of another Task.
- **`## Differences from today` in every plan.** For each behavior the Task adds, changes, drops, or moves:
  - what happens today, with the place in the code and the documents;
  - why it's so: from `docs/design.md`, `docs/daemon.md`, code comments, tests, and the commit or issue that introduced it. When no reason is found, say where you looked;
  - what happens after the change, how that serves the Task's goal, and what will show that it's really better: something you can observe or measure, compared with today where that's possible;
  - who or what depends on today's behavior, and how you check that it isn't broken or worse.

  Read the code before writing it. "None" needs the same evidence.
- **Ask before a difference the design doesn't name,** and when the code, the design, and a reason disagree. Never settle it quietly, or work around it.
- **Prove it.** Behavior that stays has a test that passes before and after the change. Each improvement is shown by what the plan named: "should be faster" isn't a result. The result lists each difference with what was checked, how, and what wasn't. When a change turns out not to be better, stop and ask.
- **An Epic's plan** gives every difference in the design's "What stays, changes, and goes" that belongs to it exactly one owning Task, and marks the security Tasks.

**Security.** This covers the sandbox, permissions and approvals, trust, logins and secrets, scopes and access between projects, hooks and anything else a repository or an agent can make the daemon run, runners, what's published, and deleting data. For these, besides the above:

- **The plan waits for the user's approval,** also when a tool answers `continue`. Only the user's yes to this plan counts. So that the tools hold it too, a parent's Task list, an Epic's or a parent Task's, gives such a Task the label `gate=plan`, which the user asked for here. The tools read the issue itself: when an existing issue joins the list, or a Task turns out to be about security, check that the issue has the label, and add it. A local Task has no issue, and gets none for this: its agent ends the turn and waits for the same yes.
- **It says** what is protected and from whom, the realistic ways around it, and what stays open.
- **Doubt closes.** When a check fails or can't tell, access is refused and the user is told.
- **Test the attack, not only the feature,** against the real mechanism: the real sandbox, a real hook, a real second process. A mock doesn't count as proof. Where that needs the host, ask for the run.
- **No gap is left for later quietly.** A known one is closed, or the user decides about it in plain words before it ships.
- **A second final review** by a model from another provider, with the `review` tool. Its target is the whole branch against the branch it ships into, also when parts are committed. Pass it this section, the approved plan, and the result with its evidence as `context`, since the tool adds none of them. Handle its findings as the first review's, and keep the model and what became of each finding in `notes.md`. When no other provider is set up, tell the user before shipping.

**Reviewers** check today's code and documents themselves instead of trusting the plan's list. What blocks depends on what's reviewed:

- **An Epic's plan:** a difference with no owning Task or several, a Task with several concerns, or a security Task that isn't marked.
- **A Task's plan:** a difference that's missing or wrong, a reason nobody looked for, or no way given to prove an improvement, a kept behavior, or a closed attack. The proof itself can't exist yet.
- **The final result:** anything of that unproven, or proven by something weaker than the plan said, and for security, any open gap the user hasn't decided about.

## Repeated work (planning, implementing, and reviewing every Task)

Some work Piton does again and again: building the session list, handling a watched file's change, or anything done for every message or key. A Task that adds to such work measures it before and after the change, in the same way and on the same data, and its result has both numbers. A final review without both numbers blocks.

## Safe by recommended setup (security work)

- **The plan names the setups we recommend.** Piton keeps those safe, with a test against the real mechanism.
- **Basic protection covers the rest** where it's cheap: the usual places and the default settings.
- **Other setups get a line of advice in the docs,** not code. Refuse one only when Piton itself would do harm.
- **A review blocks on** a recommended setup that isn't safe, Piton itself giving something away or losing work in normal use, something worse than today, or an untrue promise. Anything else is a note.
- **Likelihood decides, for security too.** A case counts when ordinary use of a recommended setup reaches it, or when a hostile repository or agent can cause it there without the user's unusual help. One that needs several unusual steps in a row, a coincidence within moments, or the user working against themselves gets a line in the private report: no code, no test, no question to the user.
- **A second finding of the same kind** means narrowing the promise or fixing the cause, not another special case.
- **The user agrees once to the limit,** in the plan, instead of to each rare case.
- **`docs/daemon.md` tells users** what's recommended, what Piton keeps safe there, what it doesn't, and what to do instead. It's the source for the website's docs (#1223). It gives advice and never describes how a gap could be used.
- **Where this differs from "Security" above,** such as "Doubt closes", "No gap is left for later quietly", and what blocks a final result, this section counts.

## Security findings stay private (all work)

This repository is public. A suspected security issue, in the released Piton or in work that isn't merged yet, never goes where others can read it: issues, comments, pull requests, reviews, commits and their messages, branch names, tests, or documents in the repository.

- **Tell the user** in the session, and write the details in the work's `scratch/report-private.md`, which is never committed.
- **In public text,** write only "one point is handled privately". Don't name the area, the file, or how it's triggered.
- **When unsure** whether something is a security issue, treat it as one and ask the user.
- **Before publishing,** read the whole text once for this, including review findings and plan sections copied into it.
- **A fix for the released Piton** isn't pushed before the user says so, since the change itself can show the issue.
- **Already published?** Tell the user at once. Editing isn't enough: old revisions stay readable, and only the user can delete them.

## Labels (intake and label corrections)

Adds Area and Provider selection rules to the label step of Epic, Task, Gig, Backlog, and Todo intake.

- Area: pick every area whose code or guidance the work changes.
  - `pi-workflows`: `pi/workflows/` and tests or instruction budgets that cover workflow code or guidance.
  - `pi-context`, `pi-fetch`, `pi-mcp`, `pi-permissions`, `pi-rules`, `pi-status`, `pi-web-search`: the matching `pi/extensions/<name>/`.
  - `pi-package`: pi package plumbing: `pi/package.json` and its lockfile, Pi upgrades, `pi/tsconfig.json`, `pi/extensions/__lib/`, the `pi/tests` harness itself, and `pi/skills/commit`.
  - `daemon` (Area: CLI): `cli/` and `docs/daemon.md`.
  - `apps-kit`: `apps/packages/PitonKit/`.
  - `apps-ui`: `apps/packages/PitonUI/`.
  - `apps-ios`, `apps-macos`: the matching app target (`apps/ios/`, `apps/macos/`, its target in `apps/project.yml`) and platform-specific behavior in the shared packages, such as `#if os(...)` branches. iPadOS is `apps-ios`.
  - `nvim`: `nvim/`.
  - `tooling`: repository-wide tooling: `mise.toml`, the nono sandbox profile, signing, the log collector install, `.agents/` configuration, shared `apps/project.yml` settings, and repository-wide schema or tooling migrations. A repository-wide migration is `tooling` only, even when it touches area code.
  - Cross-cutting: a change to the daemon↔app wire protocol takes `daemon` and `apps-kit`. A change to the `piton` CLI contract that the Neovim plugin uses takes `daemon` and `nvim`. A doc under `docs/` takes the areas whose behavior it describes.
- Provider: add `github` or `linear` only when the behavior exists only for that provider (its tracker, forge, Project, or API). Leave it empty when the behavior is provider-neutral, even if the report's example used one provider.
