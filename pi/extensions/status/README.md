# Status Extension

Publishes Pi status entries (`ctx.ui.setStatus`) that editor integrations such as pi.nvim read. In RPC mode they arrive as `extension_ui_request` messages with method `setStatus`.

## Status keys

- **`piton:providers`** is private to the daemon. At session start it lists provider names before credential filtering. The daemon uses it to check the first prompt’s destination and identify configured choices in the model picker. It does not forward this status to editors.

- **`status:runtime`** is `host` or `sandbox`, set on `session_start` from the session's runtime (see the [permissions runtime](../permissions/README.md#runtime)). It's cleared while the daemon can't be asked; the permissions extension reports that error.
- **`status:limits`** is the current model provider's rate-limit usage as flat JSON, for example `{"h5":26,"h5Reset":1793359800,"wk":61,"wkReset":1793588400,"provider":"claude-code","at":1793350000000}`. It's cleared while the current provider has reported nothing.
  - `h5` and `wk` are the 5-hour and weekly usage in whole percent.
  - `h5Reset` and `wkReset` are each window's reset timestamp, exactly as the provider reports it.
  - `provider` names the provider the report is for; `at` is when the report arrived, in Unix milliseconds.
  - Only the windows the provider last reported are included, such as `{"wk":61,"provider":"claude-code","at":1793350000000}`. A reset time appears only with its window's percentage.

## Rate-limit sources

- **`claude-code`:** on `message_end`, the assistant message's latest `claude-code.rate-limit` diagnostic. Usage is `unifiedWindows.five_hour` / `seven_day` `utilization` × 100, and resets are their `resetsAt` (Unix seconds).
- **`openai-codex`:** on `provider_stream_event`, read `rate_limits.primary` and `secondary` from `codex.rate_limits`. Each window's `window_minutes` identifies it: 300 for five hours, 10080 for weekly. Ignore missing or unknown durations. Keep each window's `used_percent` and optional `reset_at` (Unix seconds) together. A lone weekly primary produces only `wk` and its reset when present.
- **`openai`:** [ChatGPT sign-in on Pi 1.10.0](../../../docs/pi-findings.md#chatgpt-subscription-windows-pi-1100) supplied no subscription windows in the response we checked. The status stays clear rather than using API throttling or another provider's report.

## Updates

- Each window is read on its own. One whose percentage is missing or not a number is left out, and so is a reset time that's missing or not a number.
- Each provider keeps its latest payload in memory. They survive model and session switches and reset when extensions reload.
- A payload with at least one window replaces the stored values. A window or reset time the provider stops reporting disappears, so an old value never looks current. A payload with neither window is ignored.
- After every update and on `model_select`, the current provider's values are published. Publishing a stored report again keeps its `at`, so a reader that merges reports from several sessions (the Piton daemon's Limits widget) keeps the newest by when the provider sent it, not by when it was published.

## Configuration

None.
