# Project Apps Extension

Lets the agent run the project's app from its session's checkout, through piton's daemon. Registered only in a session
piton's daemon launched, in a project whose configuration describes an app (`[apps.<name>]`).

| Tool | Input | Does |
| --- | --- | --- |
| `list_apps` | none | the apps the project describes, and the ones this session runs |
| `start_app` | `name`, `seed?`, `on_host?`, `replace?` | starts one, waits until it's ready |
| `app_logs` | `name`, `lines?` | its last output |
| `reload_app` | `name` | takes changed code, and says what became of it |
| `reset_app` | `name` | back to its seed |
| `stop_app` | `name` | ends it |

- **The agent names an app, never a command.** The commands come from the project's configuration, which the agent can't
  change without the user.
- **The daemon decides and asks:** before an app leaves the sandbox, and before it takes another session's place.
  `[tools.permissions]` applies to the tools as to any other: in a session on the host, an app runs on the host too, and
  the rules are what holds the agent back.
- **Only its own session's apps.** They end with the session.
- **Running isn't seeing.** These tools run the project's app for the user. An agent sees one with the `app-control`
  extension's, which open an iOS app or a page of its own: `close_screen` closes that, and `stop_app` ends the app here.
- **A Mac app described by its Xcode project follows saves by itself** (`cli/src/xcode_app/`). `reload_app` is for having a
  change at once, for what became of it, and for resources.
- An app that fails, a refusal, and a denial fail the call, with the reason and the app's last output.

See "Your project's apps" in `docs/daemon.md` and "Project apps" in `docs/design.md`.
