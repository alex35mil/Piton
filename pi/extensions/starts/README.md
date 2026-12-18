# Starts Extension

Lets an agent start sessions for work the user asked for, through piton's daemon. Registered in every session piton's
daemon launched except the app's chat, which has no project: a project's or a parent's chat, a thread, and a session in
a worker (a Task's, say), from the owner the session's facts name.

| Tool | Input | Asks the user |
| --- | --- | --- |
| `start_session` | `work` (`{kind: "item", item}` or `{kind: "prompt", text, title?}`), `instructions?`, `settings?` | as `[sessions.permissions] start_by_agent` says |
| `request_start_permission` | `reason` | as `[sessions.permissions] start_by_agent` says |

- **The daemon decides the rest:** the item's worker (its own, else a new one), the first prompt, and the base branch;
  an Epic's or a parent Task's item starts its own chat. `settings` carries only what the user named (a profile or
  model, thinking, gates); the runtime is the project's default.
- **Who asks:** on `"ask"`, the agent's session shows the start and offers once, for this chat (or for this session),
  always in this project, everywhere, or deny. `request_start_permission` asks the same with no start, so the user grants
  driving up front.
- **The limit:** each agent has its own count of unfinished started Tasks: a parent's chat under `[chats.parent]
  max_running`, the project's chat and every session under `[chats.project] max_running`.
- **No parent:** only a parent's chat manages what it starts. A session the project's chat, a thread, or another
  session started has no parent to report to.
- Results are short text for the model, with the typed outcome (`done`, `refused` with the daemon's `StartRefusal`, or
  `notDone` with why) in `details`.

See "Agents start sessions" in `docs/design.md` and `docs/daemon.md`.
