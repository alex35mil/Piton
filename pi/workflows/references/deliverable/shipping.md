# Ship a Deliverable

Read this when the user asks to ship a Task ("ship it"), or the `ship` gate answers `continue`.

## What shipping authorizes

The whole remaining sequence, without another merge or cleanup question: [submission](./submission.md) when no PR exists yet, then merge, Done, and cleanup.
- It covers the head shipping builds from the current work, a conflict resolution's included.
- An ordinary resume or an externally changed tracker status is not a request to ship.
- It never authorizes merging a parent's umbrella branch, another target or merge method, or deleting remote or umbrella branches. A parent ships its own umbrella branch by [umbrella branches](../umbrella.md#shipping).

## Merge and finish

Call `ship_task` and run its `next`; follow the [repository merge contract](../integrations/forge/merge.md). Never merge locally.

1. Before the merge it asks for the PR read and a `commitTitle`: follow what it says. Its `next` is the merge, then the PR read. When the merge reports failed checks, stop.
2. Call `ship_task` again with what `then` names. Only a merged read returns the rest: Done with Phase cleared, the unblocked report, `cleanup_delivery_branch`, `update_source_branch`, and `inspect_session_analysis`. When that returns `enabled`, read [session analysis](../session-analysis.md). A part gets `record_task_part` instead of Done and cleanup ([parts](./parts.md)).
3. A failed unblocked read, cleanup, or source update is reported in one line and doesn't undo the merge or Done.

On `waiting` or `targetMoved`, follow its `then`. A notice from "Merge queue" says it's this one's turn: call the tool it names. It continues the shipping already approved. When GitHub rejects the merge for conflicts, stop and read [conflict resolution](./conflicts.md).

## When something blocks

Cleanup checks out the stored target, fast-forwards it to origin, and deletes only the local delivered branch; it refuses on any mismatch. A blocked merge, missing evidence, unavailable origin, ahead or diverged target, head mismatch, or worktree failure stops shipping and keeps the branch: report what completed and the blocker. Claim it fully shipped only when the clone is on the synchronized target and the local branch is deleted.

Never stash, reset, clean unrelated files, force checkout, push the target to hide divergence, delete remote or umbrella branches, or revert a confirmed `done`. The one allowed reset is the approved `git reset --keep` in [conflict resolution](./conflicts.md#review-the-merge).
