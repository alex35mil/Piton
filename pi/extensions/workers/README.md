# Workers Extension

Lets the agent ask piton's daemon to list and delete workers of its session's project. A new worker comes only with a
session (`start_session`, [starts](../starts/)).
Registered only in a session piton's daemon launched.

| Tool | Input | Asks the user |
| --- | --- | --- |
| `list_workers` | none | never |
| `delete_worker` | `path` | as `[sessions.permissions] delete_worker` says |

- **The daemon decides, never pi.** The tools send `worker_list` and `worker_delete` on the session's
  channel (`__lib/agent.ts`). The daemon reads `[sessions.permissions] delete_worker` (`"ask"`, `"allow"`, or `"deny"`; unset asks) and
  asks the user in the session: once, for this session, always (saves `"allow"`), or deny. The permissions extension
  leaves these tools alone, so `[tools.permissions]` rules don't apply to them and the user is never asked twice.
- **Its own project only:** the session's source checkout and that source's workers.
- **Follow-ups:** the source's update, when it changes protected files the sandbox can't write, and uncommitted or unpushed work ("Delete anyway", every time).
- **Deleting the worker the session runs in** ends the session; the worker is still deleted.
- Results are short text for the model, with the typed outcome (`done`, `refused` with the daemon's `WorkerRefusal`, or
  `notDone` with why) in `details`.

See "Workers" in `docs/design.md` and `docs/daemon.md`.
