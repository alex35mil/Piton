# Previews Extension

Lets a session's agent show the user a mockup, through piton's daemon. Registered only in a session piton's daemon
launched.

- **`show_mockup {title, variants: [{name, file}]}`:** each variant is a self-contained HTML file. The daemon keeps its
  own copy, so later edits to the files change nothing the user sees.
- **The same title again** adds a revision to the same mockup; another title starts another one.
- **Nothing opens by itself:** the conversation gets an entry, and the user opens the Review Panel when they like, on the
  Mac, iPad, or iPhone.
- **The files are read in pi's process,** under the session's own sandbox. The daemon never opens a path the agent names.
- **The result has each file's path alone on its line,** so a Neovim user can open it from there.
- **A mockup gets nothing from the user's app:** no network, no files, no data of other mockups. What it needs is inline.

See "Previews" in `docs/design.md`.
