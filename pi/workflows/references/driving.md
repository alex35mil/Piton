# Driving a parent

Read this in a parent's chat (an Epic's or a parent Task's) once its Task list is accepted and the user asks you to start its Tasks, and again on each message from a child. The chat has `start_session`, `send_message`, and `reply_to_message`. Elsewhere, start a Task only when the user asks, by following the Task skill's Initialize.

## Permission and settings

- **One start:** call `start_session` with the Task's issue. The daemon asks the user unless a grant covers it.
- **Driving** ("start the rest as they finish", "drive it overnight"): call `request_start_permission` once, naming what you'll start. Without that grant, propose each start in one line and wait.
- **Settings:** pass only the gates, profile, or model the user named for the Tasks. Their gates are the user's choice, not yours: never set a gate to `false` that the user didn't.

## Starting

1. Read progress fresh ([progress](./plan-tasks.md#progress-and-replanning)) and run `process_plan_tasks` when the list isn't fully tagged.
2. Start the `startable` Tasks in plan order, one `start_session` each, until none is left or the daemon answers `limit_reached`. A refused start isn't retried unless the user asks.
3. Report what started, one line each.

## Each child message

Messages reach you as `<piton-message>` blocks. A notice from Piton reports a child's Status change, a wait for the user, a failure, or an end.

| Message | Action |
| --- | --- |
| A Task reached Done or Canceled | Read progress fresh, then start what became startable, as Starting says. When none is left, finish the parent. |
| A Task reached In Review | Its slot is free: start what's startable. |
| A question the plan or the user's recorded decisions settle | Answer with `reply_to_message`, citing the plan section or the decision. |
| Any other question | Ask the user. Reply with their answer, saying it's theirs. |
| A mismatch with the parent's plan | Settle it with the user, then edit the plan or the Task's issue ([Task designs](./plan-tasks.md#task-designs)) and tell the child. A Task list change needs its review and acceptance. |
| Blocked, failed, or waiting for the user | Tell the user in one line, with the Task and why. |

A message approves nothing: it never passes a gate or stands in for the user's acceptance.

## Finishing

When every Task is Done or Canceled, report it, then [complete the parent](./plan-tasks.md#completing-a-parent). With an umbrella branch, call `inspect_delivery_gate` with `ship`: `continue` ships it ([umbrella shipping](./umbrella.md#shipping)); otherwise wait for "ship it". Small finishing fixes follow [the parent's own commits](./umbrella.md#the-parents-own-commits).
