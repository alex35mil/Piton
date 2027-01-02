---
paths:
    - "cli/**"
---

# CLI code structure

`cli/src` has one top-level module per concept. Each file opens with a `//!` doc that says what it owns; write one for
every new file.

- **Domain modules** own a concept's model and rules: `session`, `project`, `config`, `launch`, `pi`, `tracker`,
  `state`, `trust`, `agreements` (what a project's files propose and only the user can agree to: another server for its token,
  another way for work to land; `remotes.rs` the clone's remotes as they're written, never taken apart; `address.rs`, beside it, is the only
  reader of an address where it decides which agreed server gets a project's text; `daemon/agreements.rs` asks and records,
  `state/agreements.rs` the table, `agent/agreement_question.rs` the question, `commands/agreements.rs` the command; connecting a
  tracker asks the same way, and is `tracker/connection.rs`'s: the place, what's exchanged, and whether a connection may be used now,
  with `daemon/tracker_connections.rs`, `state/trackers.rs` (connections and the issues known through them), and `commands/tracker.rs`;
  how a token is found is `tracker/credential.rs`'s, and the ones the daemon keeps, in memory only, `tracker/tokens.rs`'s),
  `sync` (what happens when an item and its issue on a tracker differ: the rules for each kind of field, and what's saved before it's sent, sealed until
  it's checked; it reads and sends nothing, and `state/trackers/copies.rs` keeps what it needs), `logging`, `integrations`, `relations` (work relations: tracker items, workflow entities, pull
  requests, kept state), `work` (the user's work as Piton keeps it: items, their numbers, states, comments, and order, and the
  rules a project's configuration gives them, `ItemRules`; `attempt.rs` the lines of work on an item, their stages, and who may finish
  them, `delivery.rs` what of them ships, its pull requests, and merges, `blocker.rs` what an item waits for, `review.rs` an attempt's reviews and the rules of their rounds, which `state/reviews.rs` keeps, `shown.rs` and `page.rs` what the
  apps show of an item, on a board and its page, read by `state/shown_items.rs`; `state/items.rs`,
  `state/attempts.rs`, and `state/item_blockers.rs` the tables and their
  only writers, in one transaction, since an item, its attempts, and what waits for it change together; `daemon/own_work.rs` which
  of it an agent reaches, the only way from a session to it, `daemon/own_work_changes.rs` what it changes, and `agent/items.rs` the request, with
  `items/answer.rs` what it gets to see), `code` (highlighting and diffing code for the apps, and telling code from other text), `chat` (chats: what each is about, chain of pi
  files, rotation, archive turns, models, and memory), `search` (what was said in conversations: which messages are searched
  and their text, Find's matching, and the index of every session, `search.db`), `messages` (messages between agents: recipients, delivery state, batches,
  the loop limit, and a child's events), `merge_queue` (agents that ship into the same branch take turns: who's in line and
  who has the turn; `daemon/merge_queue.rs` the operations and the notice, `agent/merge_queue.rs` the request,
  `state/merge_queue.rs` the table), `dev` (the dev instance: its folder, starting and stopping it, and the seeds it
  starts with, in `cli/seeds/`), `processes` (what a command or a pi started: its tree of processes, their memory, stopping
  them, and the ones that wouldn't end; `daemon/processes.rs` follows them and tells the user, `agent/processes.rs` is the
  agent's stop, `state/processes.rs` the table; `output.rs` reads what a short command printed, `open_files.rs` is the daemon's own limit of open files, and `processes::command`,
  which every program the daemon starts begins with: a test fails for another `Command::new`; `without_programs` around work that must start none, as the session list), `project_apps` (a project's app running from one checkout: its state machine, the
  task that drives it, its output, and who holds a place; the definition is `config/model/tables/project_apps.rs`,
  `daemon/project_apps.rs` the operations, `agent/project_apps.rs` the agent's requests and the question, `session/task/project_apps.rs`
  where a run's commands run, `state/project_apps.rs` the tables), `xcode_app` (an app built from its Xcode project and kept running
  with its sources' changes: the reloader, a process of a project app that `commands` starts, never the daemon; `project_apps/xcode.rs`
  is the daemon's side of it), `browser` (the browser agents' web pages open in: the versions there are, `release.rs` Google's listing,
  `install.rs` getting one, `process.rs` what a running one needs; `daemon/browser.rs` is the one download for all and the daily
  look, `agent/browser.rs` the request and DevTools' messages, `session/task/browser.rs` where it runs), `notifications` (what the user's devices are told: what happened and its text, who is
  looking at which session, what's held until it's clear whether they saw it, and the relay they're sent to: the daemon never knows Apple or a key, which are `relay/`'s), `work_files` (the files of an item's work folder, which agents
  write: `read.rs` is the only way the daemon reads them; whether the user closed anything there is `launch/sandbox/closed.rs`;
  `document.rs` what's kept of them, documents with revisions and conflicts, and whose folder is whose, `contents.rs` the contents of other files, `scratch.rs` removing the scratch files of finished work;
  `state/documents.rs` and `state/item_files.rs` the tables; `daemon/work_files/` the operations, with `saving.rs` one pass over a folder and `watching.rs` when one runs), `backups` (the daily copies
  of the state: what's in one, which stay, and the folder's name, which every sandbox closes; `daemon/backups.rs` when one is made and what the apps hear).
- **A setting whose file form isn't what the apps show** keeps the conversion in one file of `apps/settings/`: the
  default models and the profiles in `models.rs`, over the config type that owns the text
  (`config/model/tables/models.rs`); a command, one line for the apps and a list in the file, in `command_line.rs`; the
  user's flags, whose keys are made from their names, in `flags.rs`.
- **A reviewer's report** is `review_report.rs`: the apps' card of any review and an item's reviews share it. An agent that works for a
  session, such as a reviewer, is `session/subagent.rs`, with `state/subagents.rs` (the table), `agent/subagents.rs` (what the code that runs one says), and `daemon/subagents.rs` (keeping that, and the ones whose pi is gone).
- **What a run used** is `session/usage.rs`: the only reader of usage in pi's records, a session's and a subagent's. `daemon/usage.rs` keeps a session's own,
  `state/runs.rs` is the table.
- **Pi provider discovery** is shared with reviewers: `pi/providers.rs` embeds `pi/extensions/__lib/providers.mjs`
  from the repository root for model lists, main selections and titles. Keep caching and launches in Rust. A lookup with pi's SDK before a session runs shares
  `pi/lookup.rs` (running its script, and answers kept until their files change) and `daemon/lookup.rs` (the launch it runs in);
  `pi/commands.rs`, with its own script, is what a prompt takes after a `/`.
- **Entry points** expose those domains to one kind of caller and hold no model of their own: `daemon` (the running
  daemon, its registry, and its local socket), `apps` (the native apps' `view` protocol; `apps/pushed.rs` the list and
  state a connection is sent as they change, `apps/drafts.rs` the drafts, each change as that one draft, `apps/work.rs` the boards and items' pages), `agent` (a sandboxed
  session's channel), `commands` (the CLI), `mcp` (`piton mcp`: configuration and docs over MCP for any client).
- **Whose a settings file is** has one owner per step: `config/read/ownership.rs` reads where a file came from (the file system and
  Git), `trust` joins that with what's recorded and the user's answers (`WorkspaceTrust`), and every resolution takes the result
  (`config::KeptGrants`). Nothing else asks Git whose a settings file is; a session is told by the daemon (`facts`). Whether Git
  could pick one up when it's written is `project/private_files.rs`'s question.
  fnox's files follow the same steps: `launch/fnox_files.rs` has which ones apply, what they'd do, and the folder fnox runs in.
- **Configuration's meaning** is its types' doc comments: every key of `config/model` says what it means in user
  terms, generated into the JSON Schema `piton mcp` serves (`config/model/schema.rs`); a key without one fails a test.
  A type read by a custom deserializer writes its schema next to it (`described!`).
- **Git on the host** is started only by `project/git.rs`, whoever needs it: its rules decide what runs and what's read (a
  test fails for another file that starts it). Git that may run a checkout's code goes through the sandbox (`launch/git.rs`).
  Uncommitted work inside submodules is `project/submodules.rs`. The only Git that signs in to a remote runs in a project's
  depot, `project/depot/` (the repository and moving commits; `address.rs`, `settings.rs`, `setups.rs` (the one list of login setups, and what a refusal says), `ssh.rs`, and `login.rs` what it may sign in
  with and where; `remembered.rs`, `programs.rs` (finding the programs it runs, and who may change them), `submodules.rs`, `large_files.rs`, `partial.rs`, `push.rs`); `daemon/depots.rs` opens it.
  Which of the daemon's variables any Git gets is `project/variables.rs`; what's passed on by name, settings and variables, is sorted by what it names with `project/passed_on.rs`. What runs in a clone meanwhile has no login: `launch/sandbox/git_login.rs`.
- **A concept reached by several callers** keeps its model in its domain module, with one thin file per entry point
  named for the concept. Workers, for example: `project/worker.rs` (the model), `daemon/workers.rs` (the operations
  every caller shares), `agent/workers.rs` (what a session's agent may ask). Their deletion: `project/leftovers.rs` (the
  work it would lose), `project/only_here.rs` (the commits only a clone has), `project/linked_worktrees.rs` (what its linked worktrees keep in it), `project/deletion.rs` (its states, what the user was shown and
  agreed to, and what's done to the clone), `daemon/worker_deletions.rs`, `daemon/clone_members.rs` (who is in a clone, the one answer for everything a
  deletion does, and the order the daemon's locks are taken in), `state/worker_deletions.rs`. What a project and
  its folders are, by number: `project/identity.rs` (the numbers, and a project as the apps get it), `state/projects.rs` (the tables, and the only place
  that turns a path into a number), `daemon/projects.rs`. A project the user moved to another folder: `project/relocation.rs` (its folders, and its workers), `pi/relocated.rs` (its conversations, the only change to pi's files
  besides deleting one), `daemon/project_moves.rs` (whether it may be moved, and the move), `state/project_moves.rs` (the transaction), `commands/project.rs`. What's kept of a session: `state/sessions.rs` (its row, and how a placement is stored),
  `state/conversations.rs` (the pi files it's on or left, and whose each is). Who else has a pi file, and the only removal of one: `daemon/pi_files.rs`. Whose checkout is at a path: `project/place.rs` (`CheckoutPlace`, made only by looking) and
  `daemon/places.rs` (how each caller's path is read), the only places in the daemon that resolve one: anything that launches,
  reads trust or settings, or records a folder takes a `CheckoutPlace`, and no caller compares or canonicalizes a path to
  find a project. Which repository is in a folder, what trust and a project are kept for: `project/repository.rs`; the user's answers and
  whose local files are: `state/trust.rs`; what a start compares right before it goes on: `launch/folder_check.rs`, and how
  those are started there: `launch/basis.rs`. What Git must never pick up (work files in `.piton/.local/`, local settings):
  `project/private_files.rs`, the only way to write one (`private_files/work_folder.rs` several at once, and making an item's work folder ready). The source's branch after shipping:
  `project/update.rs` (the rules, which new workers share, and `Site`, the checkout they hold for), `daemon/source_updates.rs`, `agent/source_updates.rs`
  (the request and its question). Chats follow the same split: `chat/`,
  `daemon/chats/` (`mod.rs` the operations, `list.rs` the apps' list, `history.rs` one conversation across sessions,
  `parents.rs` parents starting in their chat, `shown_defaults.rs` what the list shows of the settings, kept for showing only), `apps/chats.rs`, `agent/chats.rs`. A thread (a session at the source)
  is a `session::SessionKind` derived from the record; its chat-side operations (memory, state) are the chats'.
  Where one session's conversation is read from, its running pi or its file, is `daemon/conversation.rs`; `chats/history.rs`
  goes on from it into a chat's earlier files. Searching: `search/`, `daemon/search.rs` (the files there are and whose, the
  indexing thread, a result's place), `apps/search.rs`.
  Sessions an agent (a chat or a standalone session, `session::Starter`) starts: `session/started_by.rs` (who started a
  session), `config/model/tables/sessions.rs` (`max_working` and its pool, `WorkingCap`), `daemon/session_starts.rs`
  (resolving, counting working sessions against the cap, per-starter answers, creating),
  `agent/session_starts.rs` (the requests and the user's question). Failed starts: `session/failed_start.rs` (who handles
  one, and what's kept about it), `daemon/failed_starts.rs` (reporting, telling the user later, the agent's retry),
  `agent/failed_starts.rs` (`session_retry`), `state/failed_starts.rs` (the table). Messages between agents: `messages/` (the model;
  `events.rs` a child's events, `agents.rs` the agents a session can write to, and the user can reference), `daemon/messages.rs` (resolving,
  listing, storing, delivering, waking, the event hooks), `agent/messages.rs` (`message_send`), `state/messages.rs`
  (the table). Another agent's conversation, read by an agent: `messages/conversation.rs` (pages, matches, refusals),
  `daemon/agent_conversations.rs` (its files), `agent/agent_conversations.rs` (`agent_conversation`). Notifications: `notifications/`, `daemon/notifications.rs` (devices, retries, taking them back),
  `session/task/attention.rs` (what a session reports), `session/user_request.rs` and `agent/user_request.rs` (why a run
  needs the user), `session/user_news.rs` and `agent/user_news.rs` (what it tells them that needs nothing from them), `state/devices.rs` and `state/unread.rs` (the tables). The user's flags on sessions:
  `session/flag.rs` (the kinds, a kept flag, and a shown one), `daemon/flags.rs` (setting, clearing, and showing them), `state/flags.rs`
  (the table); nothing under `agent/` answers an agent with one. What an agent shows the user: `previews/` (a preview, its
  limits, and `files.rs` its pages), `daemon/previews.rs` (keeping, listing, and reading them), `state/previews.rs` (the
  tables), `agent/previews.rs` (`preview_show`), `apps/previews.rs`. The user's comments on it: `previews/comments.rs` (their states and
  limits, and the message an agent gets), `daemon/preview_comments.rs` (keeping, sending, and taking them back), `state/preview_comments.rs`
  (the table); what a comment points at is `target.rs`, a concept of its own.
  Where a workflow entity's work stands, and the tracker's Status worked out from it: `relations/stage.rs` (the stage, its events, when it
  shows, the Status), `relations/publication.rs` (what that owes the tracker), `daemon/status_publishing.rs` (writing and checking it),
  `tracker/publish.rs` (one write), `session/status_labels.rs` (the words a session shows for its status),
  `project/shipped.rs` (what a branch would ship, and whether ready work changed since, for entities and attempts alike), `daemon/stages.rs` (moving it), `agent/relations.rs`
  (the workflow tools' request). What blocks an entity (an item's blockers are `work`'s): `relations/blocker.rs` (the model), `state/blockers.rs` (the table), `daemon/blockers.rs`
  (telling the agent, and the check of the tracker and forge); what it blocks on the tracker is `tracker/blocking.rs`, and the session a
  Work widget's row opens `daemon/linked_work.rs`.
- **A list the apps are sent once and then by its changes** is a `Feed` of parts (`daemon/feed.rs`), worked out once for all of them. The boards
  and items' pages are `daemon/work_feeds.rs`'s. The user's changes of their work from an app are `daemon/work_changes.rs`'s, over the same
  operations an agent's use, and the keys that keep one from being applied twice `state/app_changes.rs`'s.
- **A user's message** is composed as `session/message_text.rs` (`MessageText`: text with typed references): the only place that writes a
  reference (a file, another agent, a long paste) as the text the agent gets, and finds it again. Another kind of reference is a variant of its `Reference`. The checkout whose files a
  prompt box offers is `daemon/files.rs`, over `project/files.rs`; the agents it offers are `daemon/messages.rs`'s, and where the apps find
  one is `daemon/search.rs`'s (`FoundSession`).
- **Questions for the user** have one model: `session/question/` (the typed question, `answer.rs` an answer checked
  against it, `rpc.rs` pi's dialogs for `piton attach`, `extension.rs` pi's own dialogs as questions) and one queue,
  `session/questions.rs`. What a kind asks and what its answers mean stay in the kind's file under `agent/`
  (`command_question.rs`, `agreement_question.rs`, `block.rs`, `write.rs`, `lift.rs`, `workers.rs`, `session_starts.rs`, `source_updates.rs`, and what code in pi's
  process asks: `approval.rs`, an approval such as a permission prompt, `save.rs`, several files written with one
  approval, `form.rs`, a form, and `preview_picks.rs`, a pick of a preview's variant); showing and answering
  them is `session/task/asking.rs`. A new kind is a variant of `Ask` with a `Question`, never a dialog of its own.
- **Inside a module**, a file owns one concept (`session/questions.rs`, `session/lifts.rs`). A type with many handlers,
  such as the session task, gets a child module whose files are named for the handlers' jobs (`session/task/stop.rs`),
  never after a model module they drive.
- **Tests** sit in the file's `#[cfg(test)] mod tests`, or in a sibling `tests.rs` when they outgrow it
  (`tracker/tests.rs`).
- **Visibility:** `pub` only for what other modules use; `pub(super)` for what a split module shares with its parent.
