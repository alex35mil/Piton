# App Runs Extension

Lets the agent run the project's app from its session's checkout, through piton's daemon. Registered only in a session
piton's daemon launched, in a project whose configuration describes a run (`[app_runs.<name>]`).

| Tool | Input | Does |
| --- | --- | --- |
| `list_app_runs` | none | what the project describes, and this session's runs |
| `start_app_run` | `name`, `seed?`, `on_host?`, `replace?` | starts one, waits until it's ready |
| `app_run_logs` | `name`, `lines?` | its last output |
| `reload_app_run` | `name` | takes changed code, and says what became of it |
| `reset_app_run` | `name` | back to its seed |
| `stop_app_run` | `name` | stops it |

- **The agent names a run, never a command.** The commands come from the project's configuration, which the agent can't
  change without the user.
- **The daemon decides and asks:** before a run leaves the sandbox, and before it takes another session's place.
  `[tools.permissions]` applies to the tools as to any other: in a session on the host, a run is on the host too, and
  the rules are what holds the agent back.
- **Only its own session's runs.** They end with the session.
- **A Mac app described by its Xcode project follows saves by itself** (`cli/src/xcode_app/`). `reload_app_run` is for having a
  change at once, for what became of it, and for resources.
- A run that fails, a refusal, and a denial fail the call, with the reason and the run's last output.

See "App runs" in `docs/daemon.md` and `docs/design.md`.
