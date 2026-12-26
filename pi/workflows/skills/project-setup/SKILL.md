---
name: project-setup
description: "Use to interactively initialize or reconfigure Epic and Task workflows for a repository, including branch naming, tracker and forge integrations, and Project Policies."
allowed-tools:
    - "run_project_setup"
    - "inspect_project_setup"
    - "prepare_artifacts"
    - "configure_mcp"
    - "configure_project"
    - "inspect_permissions"
    - "configure_permissions"
    - "inspect_linear_workspace"
    - "preview_linear_status_setup"
    - "apply_linear_status_setup"
    - "inspect_github_repository_setup"
    - "inspect_github_project_setup"
    - "inspect_github_project"
    - "preview_github_project_setup"
    - "apply_github_project_setup"
    - "inspect_label_setup"
    - "preview_label_setup"
    - "apply_label_setup"
    - "render_incoming_pr_intake"
    - "inspect_integrations"
    - "read(.piton/*)"
    - "write(.piton/*)"
    - "edit(.piton/*)"
    - "read(.gitignore)"
    - "read(.git/info/exclude)"
    - "edit(.git/info/exclude)"
---

# Project setup

Set up or change the repository's Epic and Task workflows with the user.

**Never:** initialize an entity, change work items or pull requests, stage files, alter the Git index, commit, or push. Linear and GitHub change only through a preview the user approved.

## Read first

- [Core rules](../../references/core.md)

## In a Piton session

Call `run_project_setup`. It inspects the project, asks the user everything in prefilled forms, previews and asks before it changes the tracker, and saves every file with one approval. Don't ask, inspect, or summarize first, and never repeat its questions in chat.

- Pass `from` only when the user wants to change a certain part, and `private` only when they ask to keep setup out of Git.
- When it refuses because this isn't a Piton session, read [setup in the conversation](../../references/setup/conversation.md) and follow it instead.

**What it returns:**

| State | Do |
| --- | --- |
| `done` | [Report](#report) |
| `left`, `not_answered` | Say in one line that the answers are kept, and end the turn |
| `denied` with a reason | Run it again with `from` at the step the reason is about; ask when it isn't clear |
| `denied` without one | End the turn |
| `reloading` | End the turn; setup goes on by itself |
| `needs_help` | Explain the problem, help fix it, and run it again: it goes on there |

**Fixing a problem:** find the cause with the read-only setup tools first. When the user wants something the forms don't offer, read the [setup contract](../../references/setup.md), use the separate setup tools, and get approval of each exact preview.

## Report

Briefly, from what the tool returned:

- branch names, roles, and who the permissions are for;
- the files saved, and that nothing was committed;
- the default status on GitHub: confirmed, or skipped and still to do. Never call a skipped step done;
- with fork intake, what's left before it works: it's written, not active.

Don't label anything `Next` or imply another action is required. End with `Available workflow commands when you want to start work:` and briefly define `/epic <initiative>`, `/task <request, issue, or existing Task>`, `/backlog <potential work>`, and `/todo <queued work>`.
