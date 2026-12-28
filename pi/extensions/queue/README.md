# Queue Extension

Hands the session's queue to piton's daemon, so every client shows each message sent while the agent works and can
edit, remove, or switch it until it's delivered. Registered only in a session piton's daemon launched; elsewhere pi
queues as it always does.

- **Taking:** an `input` with a `streamingBehavior` (a steer or a follow-up pi would queue), from any source but
  `extension`, is answered `handled` at once and sent to the daemon (`queue` `add` on the session's channel,
  `__lib/agent.ts`) with its images. It never waits for the daemon: an input handler that waits lets the run pass its
  boundaries meanwhile.
- **Handing over:** at `turn_end`, `agent_end`, and `agent_settled` it asks the daemon for the one message to deliver
  there (`queue` `next`, with how the turn or run ended) and gives it to pi with `sendUserMessage` (`deliverAs` its
  lane; at `agent_settled` none, which starts a run), with `expandPromptTemplates` so prompt templates expand
  as they would have (a skill's command is changed by the `skill-commands` extension). pi awaits these handlers before it reads its own queue, so the message goes at that boundary.
- **Waiting for an edit:** while a queued steer is being edited, the daemon answers a turn's end only once the edit is
  done, so the agent waits there, however long it takes. pi answers an abort, and exits, only when the handler returns:
  when the run's signal aborts, the extension tells the daemon (`queue` `stopped`), which answers with nothing. When the
  connection is lost, the run goes on without a message.
- **What the daemon hands over** (`cli/src/session/queue.rs`): the waiting steer (steers merge as they're queued), or one
  follow-up when the run would stop; nothing after an abort (the queue waits for the user), and nothing after an
  error pi may retry or a cut-off reply until the run settles. A run the user stopped during a tool ends that turn as
  any other, so an aborted `ctx.signal` is reported as an abort whatever the turn's message says.
- **Other agents' messages** (`messages` extension): when the user's queue has nothing for a boundary, the daemon may
  hand a batch of them instead: between turns as a steer, at the run's end as a follow-up. It goes to pi as one custom
  message (`sendMessage` of type `piton-message`, with `triggerTurn`), never a user message, so nothing in it expands or
  runs.
- **`/piton-messages`:** the daemon sends this command to an idle pi when messages wait for it; the command runs the
  settled boundary, which asks for them. An RPC prompt of an extension command adds no user message.
- **When the daemon can't take a message,** pi gets it back as it would have queued it.

See "The queue" in `docs/design.md`.
