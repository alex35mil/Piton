# Starts Extension

Lets an agent start sessions for work the user asked for, through piton's daemon. Registered in every session piton's
daemon launched except the Assistant, which has no project: a project's or a parent's chat, a thread, and a session in
a worker (a Task's, say), from the owner the session's facts name.

| Tool | Input | Asks the user |
| --- | --- | --- |
| `start_session` | `work` (`{kind: "item", item}` or `{kind: "prompt", text, title?}`), `instructions?`, `settings?` | as `[sessions.permissions] start_session` says |
| `request_start_permission` | `reason` | as `[sessions.permissions] start_session` says |
| `retry_session` | `session` | no |

- **The daemon decides the rest:** the item's worker (its own, else a new one), the first prompt, and the base branch;
  an Epic's or a parent Task's item starts its own chat. `settings` carries only what the user named (a profile or
  model, thinking, gates); the runtime is the project's default.
- **Who asks:** on `"ask"`, the agent's session shows the start and offers once, for this chat (or for this session),
  always in this project, everywhere, or deny. `request_start_permission` asks the same with no start, so the user grants
  driving up front.
- **The limit:** a start is refused while the project's pool has `[sessions] max_working` sessions working (running
  a turn, or being created), whoever started them. Idle sessions and ones waiting for the user don't count. The
  refusal (`limit_reached`) lists the working sessions.
- **A failed start:** the agent that started the session gets a notice, whichever it is, and `retry_session` retries it in
  the same session, once, from the step that failed. The daemon refuses a start that's another agent's to retry, one
  retried already, and one only the user can settle (trust, protected files, a setting); the user is told of those, and
  of a start the agent leaves. The Epic's or parent Task's chat that manages the session is told too.
- **No parent:** only a parent's chat manages what it starts. A session the project's chat, a thread, or another
  session started has no parent to report to: once it runs, the agent that started it hears nothing.
- Results are short text for the model, with the typed outcome (`done`, `refused` with the daemon's `StartRefusal`, or
  `notDone` with why) in `details`.

See "Agents start sessions" in `docs/design.md` and `docs/daemon.md`.
