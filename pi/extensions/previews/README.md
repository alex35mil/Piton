# Previews Extension

Lets a session's agent show the user a mockup, and have one of its variants picked, through piton's daemon. Registered only
in a session piton's daemon launched.

- **`show_mockup {title, variants: [{name, file}], addressed?: [{comment, did}]}`:** each variant is a self-contained HTML file. The daemon keeps its
  own copy, so later edits to the files change nothing the user sees.
- **The same title again** adds a revision to the same mockup; another title starts another one.
- **The user comments on parts of it** in the panel, and sends the comments together: they arrive as a message from them,
  with a picture of each part. `addressed` says what the agent did about each, by its number, as it shows the next
  revision.
- **`pick_variant {title, question}`:** asks the user to pick one of the newest revision's variants, and waits. The result
  has the variant, or what they want instead in their words, with the comments they hadn't sent yet. Its answer approves
  nothing.
- **The user sees it at once** in the Review Panel beside the conversation when they're looking at the session and there's room.
  Otherwise the conversation has an entry, and they open it when they like, on the Mac, iPad, or iPhone.
- **The files are read in pi's process,** under the session's own sandbox. The daemon never opens a path the agent names.
- **The result has each file's path alone on its line,** so a Neovim user can open it from there.
- **A mockup gets nothing from the user's app:** no network, no files, no data of other mockups. What it needs is inline.

See "Previews" in `docs/design.md`.
