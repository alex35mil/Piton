# Template Pastes Extension

A long paste sent from Piton's prompt box is a fenced block in the message (`cli/src/session/message_text.rs`). In a message for a
prompt template, `/review` and then the paste, pi reads what follows the name as arguments, as a shell does: it splits them at spaces
and line breaks and joins them with single spaces. The block would arrive on one line.

- **Right before pi expands the template,** each pasted block is put in double quotes, which pi's parser takes as one argument with its line
  breaks. The quotes and backslashes it has stay as they are.
- **The quotes hold a line break on each side of the block,** so its fences are on lines of their own wherever the template puts it.
- **A quote typed before the paste and never closed** (`get rid of 'em`) would reach into it, so its word goes in the other quotes, which pi takes off.
- **Everything else stays:** what the user typed around the paste, blocks they typed themselves, and messages that aren't for a template.
- **Both sides find the same blocks:** the daemon's tests and this extension's check the cases in `pi/tests/fixtures/pasted-blocks.json`.
