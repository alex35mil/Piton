# Phase

Phase is the state of the agent's work, as the user sees it in Piton: Planning, Implementing, Ready, or Shipped. Piton keeps it for every entity, a local Task's too; the tracker shows only Status. Nothing waits on it.

The steps move it, so there's no Phase to set or clear by hand:

| Event | Status | Phase |
| --- | --- | --- |
| `start_task`, `start_epic`, `init_local_task` | In Progress | Planning |
| The plan is approved, or the direct path chosen: `set_activity` with `implementing` | In Progress | Implementing |
| Implementation, reviews, fixes, and conflict resolution | In Progress | Implementing |
| The result is reported: `inspect_delivery_gate` with `submit` | In Progress | Ready |
| `submit_task`, or `prepare_lifecycle_mutation` with `inReview` | In Review | Ready |
| `ship_task`, or `prepare_lifecycle_mutation` with `done` | Done | Shipped |
| `prepare_lifecycle_mutation` with `canceled`, for a local Task too | Canceled | none |

- **Ready needs a finished final review.** Without one, `inspect_delivery_gate` answers `notReady` with the reason: finish the review and call it again.
- **After Ready,** a run that changes the work's files makes Phase Implementing again until the changed result is reported and `inspect_delivery_gate` called again. Answering a question, committing, or merging the target cleanly doesn't.
- **An Epic or a parent Task** is Implementing from the user's acceptance until it ships or [completes](./plan-tasks.md#completing-a-parent). A plan that [waits for approval](./planning.md#plan-approval) stays in Planning.
- **Submitted work under correction:** call `set_activity` with `implementing` before the first edit. It returns the write that takes Status back from In Review to In Progress.
- **In Review** starts only after real submission: a created or recovered reviewable PR, or published revisions. A local commit is not submission.
- **A reply with `keptState: notReported`** means Piton couldn't be told: report it in one line and continue.
- Provider automation can change Status, such as GitHub moving pushed work back to In Progress. Don't configure automation or infer Phase from Status.
