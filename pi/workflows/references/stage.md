# Stage

Stage is where the work stands, as the user sees it in Piton: Planning, Implementing, Ready, Shipped, or Canceled. Piton keeps it for every entity, a local Task's too, and writes the tracker's Status from it. Nothing waits on it.

Never write the Status of started work yourself. The steps move the stage, and Status follows:

| Event | Stage | Status |
| --- | --- | --- |
| `start_task`, `start_epic`, `init_local_task` | Planning | In Progress |
| The plan is approved, or the direct path chosen: `set_stage` with `implementing` | Implementing | In Progress |
| Implementation, reviews, fixes, and conflict resolution | Implementing | In Progress |
| The result is reported: `inspect_delivery_gate` with `submit` | Ready | In Progress |
| `submit_task`, or a submitted PR's work reported ready again: `set_stage` with `ready` | Ready | In Review, while the PR is open |
| `ship_task`, the merge of the whole work's PR, or `set_stage` with `shipped` | Shipped | Done |
| `set_stage` with `canceled` | Canceled | Canceled |

- **Ready needs a finished final review.** Without one, `inspect_delivery_gate` answers `notReady` and `set_stage` stops, with the reason: finish the review and call it again.
- **A plan that's ready but can't be built yet,** because it waits for other work, stays in Planning: call `set_stage` with `implementing` only when you begin.
- **Blocked isn't a stage.** Piton shows work that waits for [other work](./integrations/shared.md#blocked-by-relations) as Blocked while its agent is stopped, whatever the stage.
- **After Ready,** a run that changes the work's files makes the stage Implementing again until the changed result is reported and `inspect_delivery_gate` called again. Answering a question, committing, or merging the target cleanly doesn't.
- **An Epic or a parent Task** is Implementing from the user's acceptance until it ships or [completes](./plan-tasks.md#completing-a-parent). A plan that [waits for approval](./planning.md#plan-approval) stays in Planning.
- **Submitted work under correction:** call `set_stage` with `implementing` before the first edit.
- **Moved on the tracker:** Done or Canceled set there finishes the work in Piton too. Any other move stays until the next stage change. Don't configure automation, or infer the stage from Status.
- **A reply with `keptState: notReported`** means Piton couldn't be told: report it in one line and continue.
- **Status that can't be written** doesn't stop the work: Piton tries again and shows the user why.
