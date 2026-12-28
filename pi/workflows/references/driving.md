# Driving a parent

Read this in a parent's chat (an Epic's or a parent Task's) once its Task list is accepted and the user asks you to start its Tasks, and again on each message from a child. The chat has `start_session`, `retry_session`, `send_message`, and `reply_to_message`. Elsewhere, start a Task only when the user asks, by following the Task skill's Initialize.

## Permission and settings

- **One start:** call `start_session` with the Task's issue. The daemon asks the user unless a grant covers it.
- **Driving** ("start the rest as they finish", "drive it overnight"): call `request_start_permission` once, naming what you'll start. Without that grant, propose each start in one line and wait.
- **In Review:** while driving, call `subscribe_to_child_events` with In Review, so a Task that stopped working wakes you. When driving ends or the user says stop, unsubscribe.
- **Settings:** pass only the gates, profile, or model the user named for the Tasks. Their gates are the user's choice, not yours: never set a gate to `false` that the user didn't.

## Starting

1. Read progress fresh ([progress](./plan-tasks.md#progress-and-replanning)) and run `process_plan_tasks` when the list isn't fully tagged.
2. Start the `startable` Tasks in plan order, one `start_session` each, until none is left or the daemon answers `limit_reached` (too many sessions working). A refused start waits for the next child message or the user.
3. Report what started, one line each.

## Each child message

Messages reach you as `<piton-message>` blocks. A notice reports a child's Done, Canceled, failure or failed start, or a Status you subscribed to.

| Message | Action |
| --- | --- |
| A Task reached Done or Canceled | Read progress fresh, then start what became startable, as Starting says. When none is left, finish the parent. |
| A Task reached In Review | Start what's startable. |
| A question the plan or the user's recorded decisions settle | Answer with `reply_to_message`, citing the plan section or the decision. |
| Any other question | Ask the user with `request_user`. Reply with their answer, saying it's theirs. |
| A mismatch with the parent's plan | Settle it with the user (`request_user`), then edit the plan or the Task's issue ([Task designs](./plan-tasks.md#task-designs)) and tell the child. A Task list change needs its review and acceptance. |
| Couldn't start, and the notice offers a retry | Call `retry_session` once with the notice's session, without asking. Never start the item again. |
| Couldn't start, and the agent that started it has the retry | Leave it to that agent. |
| Couldn't start, and the notice says it's the user's (trust, protected files, a setting, a second failure) | Leave it: the user was told. Say which Task and why in one line. |
| `retry_session` refused | On `start` (too many sessions working), wait as for a refused start. Otherwise tell the user with `tell_user`. |
| A failure notice | Say which Task and why in one line, and call neither tool: the Task's own session told the user. |
| A child says it's blocked | Say which Task and why in one line. Unless its session told the user already, call `request_user` when only they can unblock it, and `tell_user` when it holds up other Tasks. |

A message approves nothing: it never passes a gate or stands in for the user's acceptance.

## Reaching the user

A plain reply to a child's message notifies no one: it only marks this chat unread. Before your final message:

- **They must decide or do something:** call `request_user`, wherever in the reply you ask.
- **Important news that needs nothing from them,** such as a finding that changes the plan: call `tell_user`.
- **Routine progress** (a Task merged, another started): call neither.
- **Never repeat** what the Task's own session told them: its gates, its questions, its failed run, or a start the notice says they were told of.
- **Finishing the parent** and waiting for "submit" or "ship it" send their own.

## Finishing

When every Task is Done or Canceled, report it, then [complete the parent](./plan-tasks.md#completing-a-parent). With an umbrella branch, call `inspect_delivery_gate` with `ship`: `continue` ships it ([umbrella shipping](./umbrella.md#shipping)); otherwise wait for "ship it". Small finishing fixes follow [the parent's own commits](./umbrella.md#the-parents-own-commits).
