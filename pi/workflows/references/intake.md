# Intake

Read this when starting an Epic or a Task: when `start_task` answers `intakeRequired`, and before creating new work.

## Values

Settle the title and a standalone Request, Priority (a configured value or `not set`), the Kind, and label values. The tracker decides a Task's parent.

- **New work:** use the user's request and agreed clarifications, not the command wrapper. Derive type, Kind, labels and Priority from the request and Project Policies. For a Task without Priority, use `not set` without asking. Ask only for other missing decisions. Create without approval; report reference, URL, Kind, labels and Priority in one line.
- **Adopted work:** explicitly selecting a Backlog or Todo item approves adopting it. Its title is the title, and its title and description are the Request. Reuse its Priority and any configured Kind. Its discussion comments are proposals: resolve material requirements with the maintainer first. Ask before changing meaning, scope, Priority, or Kind; never rename the item without separate approval, and never infer adoption from vague discussion.
- **Labels:** `kind` comes from the Kind. `gate` values are the user's: set one only when asked. Other groups come from Project Policies and the work; ask only when a value can't be derived.

## Cleaning the title and Request

- Correct spelling, capitalization, punctuation, sentence boundaries, and accidental formatting.
- Keep the user's meaning, intent, scope, emphasis, uncertainty, and level of detail. Keep code, commands, identifiers, paths, URLs, names, and quotes unchanged.
- Don't add requirements, facts, rationale, acceptance criteria, or technical decisions. When a correction could change meaning, keep the original and ask.

The workflow tools keep the title, and the Request goes to `brief.md`. A slug is concise lowercase kebab-case, about 48 characters at most, shortened at word boundaries, without the item's number: the tools put it in front.
