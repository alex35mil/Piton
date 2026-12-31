# App Control Extension

An agent opens an app, sees its screen, acts on it, and reads its output, in any session on a Mac, with no Piton window open. An app is an
iOS app in a Simulator, or a web page in a browser.

- **`open_ios_app {app, arguments?, environment?, url?, device?}`:** opens an `.app` built for the Simulator, or an installed bundle
  ID, in a Simulator of the session's own.
- **`open_page {page, size?}`:** opens an address, or an HTML file, in the session's own browser. `navigate_page {go}` goes back, forward,
  or loads it again; `resize_page {size}` changes its window.
- **The screen tools, for any open app:** `view_screen` (its picture, and its elements with a reference each), `press_on_screen`, `type_on_screen`,
  `scroll_screen`, `drag_on_screen`, `read_screen_output`, and `close_screen`.
- **An action** finds its element again on the screen as it is, and says whether the screen changed: a touch can go nowhere
  without an error.
- **The Simulator** is in a device set of its own, never the user's. It shuts down when the agent's run ends, keeps the app and its
  data for the next one, and is deleted with the session. The helper that owns it deletes it when pi is killed.
- **Its apps are contained.** macOS starts them outside the session's sandbox, so each gets a sandbox of its own: no files of the
  user's, no writing outside the Simulator, no other program's socket, no launching of Mac apps.
- **It needs Xcode,** and says so without it. The helpers (`simulator/native/`) are built with it when a session first opens an app.
  Everything Apple doesn't document is used only there; when an Xcode update breaks a part, the tools say which, and pictures and
  output still work.
- **The browser** is Chrome Headless Shell, which Piton's daemon downloads and starts in a command's sandbox, so pages need a session the
  daemon launched. Playwright drives it over the daemon's connection (`page/connection.ts`). It closes when the agent's run ends; what its
  pages store stays in memory for the session's next one.
- **In a page,** `read_screen_output` is its console, uncaught errors, failed requests, and answers of 400 and up. A popup is the page that's seen
  until it closes. A dropdown's option is chosen by typing its name.

A new kind of app is a `ControlledApp` (`app.ts`) and a tool that opens it. See "App control" in `docs/design.md`.
