# Processes Extension

Lets a sandboxed session's agent stop what its own commands left running, through piton's daemon. Registered only in a
sandboxed session piton's daemon launched: elsewhere `kill` works.

- **`stop_process {pid}`:** stops the command that started `pid`, with everything it started. A pid that isn't one of
  this session's commands' is refused.
- **Never asks:** it reaches only what this session's agent started itself.
- **Rarely needed:** a command that times out, is stopped, or goes over the memory limit takes its processes with it, and
  what a finished command leaves behind ends with the session's pi.

See "Commands" in `docs/design.md`.
