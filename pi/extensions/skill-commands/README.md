# Skill Commands Extension

A skill sent as a command reaches the agent as the user's text and a short line, "Use the task skill.", with the message's
images. The agent reads the skill itself, so the message never holds the skill's text.

- **Forms:** `/skill:<name> <text>` always means the skill. `/<name> <text>` does when no extension command or prompt template
  has that name. It covers every loaded skill, the workflows' included. A skill whose name another command has says so in its
  line, "Use the review skill (/skill:review).".
- **Piton shows the command as it was typed:** the daemon reads it back from the line (`cli/src/session/skill_request.rs`). Both sides
  check the cases in `pi/tests/fixtures/skill-requests.json`.
- **With no text,** the message is the line alone. A text that starts with `/` goes after the line, so pi doesn't expand it.
- **A skill kept from the model** (`disable-model-invocation`) isn't in the system prompt, so its line has the file's path.
- **Queued messages** stay as typed in piton's queue and change when they're handed over.
- **A chat's stamp** goes on the changed text: the chat extension asks the same function first (`../__lib/skill-commands.ts`), so
  the order pi runs the extensions in doesn't matter.

Why not a registered command or pi's own expansion: pi gives a command's handler no images, and its expansion puts the whole
skill into the user's message (`docs/pi-findings.md`).
