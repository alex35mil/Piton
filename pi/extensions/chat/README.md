# Chat Extension

A chat's side in pi: active in a chat's internal session and in a thread (the user's session at the project's source),
whose facts from piton's daemon name them (`owner: chat`, `owner: thread`). In a session in a worker it registers
nothing. A thread gets its role, its own files, and the project chat's memory; no stamps, carry-over, history, or
safety net. Starting sessions is the [starts](../starts/) extension's. Its settings come from the daemon (`chat_state`, `[chats]` in
`docs/daemon.md`); its requests go over the session's channel (`__lib/agent.ts`, `cli/src/agent/chats.rs`).

- **Stamp** (`stamp.ts`, every chat with `timestamps`): an `input` transform puts `[2026-12-14 15:20 +03:00, 2 h since the
  last message]` on its own line before the user's message (after it on a prompt template, so pi still expands it; a skill's command is changed to its text first). Never
  in the system prompt, so the cached prompt stays. What the queue extension takes is stamped when it's handed over.
  The gap reaches back to the previous session in a rotated session's first message.
- **Carry-over** (`carry-over.ts`, rotating chats): at a session's first run, a visible `piton-chat-carry-over` message
  brings the previous session's last exchanges, each message capped, labeled with when that conversation ended:
  `<previous_conversation ended="…" ago="…">`. The previous session is asked for at the first prompt (pi starts a new
  session's extensions before the daemon records the rotation), and whether to add it is decided from the session's
  own entries, so pi's double `session_start` and a daemon restart never add it twice.
- **Essential memory** (`memory.ts`, every chat): read at each prompt and shown in Piton's `<piton>` section, each entry
  with its id and source. `remember` adds an entry and `forget` removes one, as the write mode says: `autonomous` and
  `save-explicit` write (the section says when to), `always-ask` asks the user to approve each change first, `manual` has neither
  tool. The daemon cites the session's turn and refuses growth past the budget.
- **History** (`history.ts`, rotating chats with search on): `history_search` finds earlier exchanges (ranked, capped,
  dated; exact words, so it says to retry with other words); `history_read` returns the turns around a hit word for
  word.
- **Role** (`role.ts`, every chat and thread): a `<piton>` note on what the agent is for: the Assistant helps with
  Piton through its MCP server; a project's is the project's agent (discusses, files work, starts sessions, never
  implements, by default writes nothing outside `.piton/.local/`); a thread takes the same text under its own heading;
  a parent's manages its Epic or parent Task (headed "manager of Epic #427 ‹title›") and drives it as the workflows
  say. The project's and parent's roles add that earlier work lives in the tracker and forge. A project's agent and a
  thread also get the user's own instructions, read at each run from `piton config resolve`'s `role_instructions`,
  keyed by role: `PROJECT_AGENT[.local].md` or `THREAD[.local].md` replaces the role (a one-line preamble stays),
  `APPEND_PROJECT_AGENT[.local].md` or `APPEND_THREAD[.local].md` adds to it, both as the user's content.
- **Long-run safety net** (`safety-net.ts`, rotating chats): at `turn_end` of a turn that made tool calls, past the
  token budget, a `compaction` entry keeps the turn's message and results and replaces what came before with the
  extension's own summary (the request, earlier exchanges, and the steps so far). No model call. The daemon's view
  rebuilds on the `entry_appended` that follows.

See "Chats" in `docs/design.md`.
