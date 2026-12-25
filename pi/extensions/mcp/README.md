# MCP Extension

Composes Pi 1.11.0's native MCP support with this package's tool metadata and decorators. Pi owns connections, authentication, discovery, resources, execution, result conversion, and shutdown. Registering `/mcp` through this composition replaces the built-in extension; it does not start a second transport.

## Configuration

`mcp[.local].json` (root key `mcpServers`) in every level of Piton's `.piton/` chain: the global tier `$XDG_CONFIG_HOME/piton/` (default `~/.config/piton/`), parent folders' `.piton/` strictly below home, and `<repo-root>/.piton/`.

`piton config resolve` merges them farthest first by exact server name; a nearer entry replaces the whole entry. Global servers load independently of project trust; every other level requires trust. In Piton's sessions, project trust is the user's decision in Piton (`piton trust`), passed to pi as `--approve` or `--no-approve`. Names differing only by `-` and `_` conflict rather than overriding one another. A server's `auth` (`{ "provider": "<name>" }`, which sends that pi provider's login to the server's `url`) is accepted only in the global tier's files; in a parent folder's or a repository's, resolution fails, as pi accepts it only in its user-level `mcp.json`. Keep private project registrations outside Git; setup ensures the shared `/.piton/*.local.*` line in `.git/info/exclude`. They are never moved into global configuration.

Before any file, the resolution holds a built-in `piton` server: Piton's own (`<piton> mcp`, run by the binary that resolves the configuration, in a session the daemon's), so every session can explain and configure Piton. Each server carries its `origin`: a file and its level, or `built_in`. A file's `piton` entry replaces it whole; an entry with `"enabled": false` and nothing else is skipped, which turns a server off.

Every effective server is registered through `pi.registerMcpServer()`. The composed native extension consumes those registrations without discovering another set of project files. `/mcp` retains native connection management; enabled/exposure changes to registered servers last for the session. Native `pi mcp` shell commands do not load this adapter or manage its project tiers.

Example for any tier:

```json
{
    "mcpServers": {
        "tools": {
            "url": "https://example.com/mcp",
            "headers": { "Authorization": "Bearer ${TOOLS_TOKEN}" },
            "exposure": "codemode"
        }
    }
}
```

Pi validates native per-server settings and resolves credentials. Stdio entries use `command`, `args`, `env`, and `cwd`. HTTP entries use `url`, `headers`, and native OAuth settings. Server names contain letters, digits, `_`, and `-`. The top-level `autoEnableCodemode` follows the same tier precedence and defaults to native behavior.

Use `/reload` after configuration changes in a compatible harness. See the [breaking settings migration](../../UPGRADING.md#pi-130) before activating this version.

## Native behavior

- Connections start in the background when the session starts. Pi retains readiness waits, and reconnects a dropped server on the next call to one of its tools.
- **Recovery** ([`recovery.ts`](./recovery.ts)): pi doesn't retry a server whose first connection failed. Its tools were never registered, so no call can reach it. This extension reconnects every failed server it registered after 5 s, 15 s, 60 s, and then every 5 minutes, for about 30 minutes, and at once when a prompt starts. After that, a prompt tries remote servers at most every 5 minutes, and local (stdio) ones not at all, since a program that can't start won't fix itself. A script that calls the server's tools during an attempt waits for it. Each attempt runs pi's own `/mcp reconnect <server>`, which also works by hand. In a session piton's daemon launched, the servers' states go to the daemon as `mcp_servers` when they change, and the apps' conversation shows one warning per server that failed or needs a sign-in. Servers that are still opening, connected, disabled, or waiting for a sign-in are left alone.
- **Actions** ([`actions.ts`](./actions.ts)): the apps' Environment widget reconnects, signs in to, or turns a server off or on through `/piton-mcp <action> <server>`, which the daemon sends. Turning off unregisters the server for the session; no file changes, and a new session starts from the files. The states are reported again when an action starts and ends, and after the user's own `/mcp`. In a Piton session, a sign-in's question is a form of the daemon's ([`__lib/form.ts`](../__lib/form.ts)) with the page as its link: no run ends it, and it's withdrawn when the sign-in ends.
- Server exposure is `codemode` by default; `deferred`, `direct`, and `hidden` are also supported, with native per-tool overrides.
- `codemode` and deferred discovery reach the same native definitions and permission hooks as direct calls.
- Native structured results, errors, progress, resource handling, namespaces, renderers, and output schemas are preserved.
- Native tool names can be normalized or shortened with hashes. The catalog records actual registered names and original server/tool identity separately.
- In a Piton session, when pi's sandbox is widened while it runs for a block in a process pi started (`piton:lift-granted` with `forChild`), every stdio server this extension registered is registered again, so it starts again and inherits the new access. Servers other extensions registered keep their sandbox; a notice names them and points to `/mcp reconnect <name>`. A grant for pi's own process restarts nothing.
- A fresh catalog snapshot is published before each available definition is registered. Hidden and withdrawn definitions leave the available catalog; shutdown clears it.
- Annotation hints are untrusted declarations. Read-only permission selectors match only an explicitly true hint.

## Tool decorators

Subscribe to `MCP_TOOL_DECORATORS_EVENT` from [the shared MCP contract](../__lib/mcp.ts). Its `use(decorator)` method accepts a synchronous callback receiving the complete native definition, original identity/pre-decoration input schema/annotation hints, and transport identity (`stdio`, or `streamable-http` with its URL). Headers and environment values are not included.

Decorators execute outside the event emitter, before catalog publication and registration. They can wrap execution or extend the agent-facing schema and description while preserving the tool name and remaining native fields. Each native registration starts from its fresh definition, so dynamic registration does not stack wrappers. Decorator failures propagate through native registration.

Install listeners during factory loading and dispose them on shutdown. There is no process-global decorator registry. Workflow publication policy remains outside this provider-neutral integration.

## Reporting writes

In a session piton's daemon launched, the extension's own decorator ([`changes.ts`](./changes.ts)) runs first: after a call to a tool not marked `readOnlyHint: true` resolves without `isError`, it sends `changed` with the tool's server name on the daemon's channel. When that server is the project's tracker or forge server, the session's widgets read their facts again, so a pull request the agent opened or merged shows at once. The report is fire and forget: a failure never affects the call. Outside such a session nothing is sent.
