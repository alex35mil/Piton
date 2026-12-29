# Deliverable situations

Read the matching section only when that situation arises.

## Changing kind

When the user requests or approves a kind change, record it with `set_task_kind`.

- Any supported kind can change to any other, at any lifecycle, including `done` and `canceled`.
- With a configured `kind` label group, swap the item's `kind` label to match through `prepare_label_mutation`, keeping every other label ([labels](../integrations/shared.md#labels)). Otherwise only the workflow tools keep it.
- A kind-only update leaves lifecycle, identity, branch, Task parent, `brief.md`, and existing artifacts unchanged. Future work follows the new kind's strategy.
- Actual scope or behavior changes follow the normal [planning](../planning.md#changing-a-plan) rules, separately from the kind change.

## Canceling

Only when the user says the Task is canceled:

1. A planned Task is canceled through its parent's [accepted Task list](../plan-tasks.md#accepted-task-list) instead.
2. Call `prepare_lifecycle_mutation` with `canceled`. Run its `mutation`, then its `closeIssue`, when present. For a local Task it cancels the work in Piton and returns no call.
3. With a tracker item, list what the Task blocks ([blockers](../integrations/shared.md#blocked-by-relations)).
4. The branch and any PR stay. Closing the PR or deleting the branch needs its own approval.

## Design artifacts

When the requested output is a UI mockup, layout, or visual concept:

- Create and iterate on a self-contained HTML file under `designs/`. Inline CSS and JS; require no build, server, network, or CDN; make it openable directly from disk.
- Show it with `show_mockup`: alternatives as variants of one mockup, and every changed version under the same title. Then say what to look at, ask for review, and resolve feedback before final review. When the user sent comments, say in `addressed` what you did about each.
- When you can't go on until the user picks one of the variants, ask with `pick_variant`, which waits. Their answer decides the design only, never a gate or an approval.
- Without that tool, print each file's repository-relative path alone on its own line, so Neovim `gx` can open it.
- Designs stay local with the entity. When the user wants one in the repository, they choose where it belongs outside `.piton/`, as a normal approved change.
