# App Control Extension

An agent opens an app, sees it, acts in it, and reads its output, in any session on a Mac, with no Piton window open. Today an
app is an iOS app in a Simulator; web pages are to use the same tools.

- **`open_ios_app {app, arguments?, environment?, url?, device?}`:** opens an `.app` built for the Simulator, or an installed bundle
  ID, in a Simulator of the session's own.
- **For any open app:** `view_app` (its picture, and its elements with a reference each), `press_in_app`, `type_in_app`,
  `scroll_app`, `drag_in_app`, `read_app_output`, and `close_app`.
- **An action** finds its element again on the screen as it is, and says whether the screen changed: a touch can go nowhere
  without an error.
- **The Simulator** is in a device set of its own, never the user's. It shuts down when the agent's run ends, keeps the app and its
  data for the next one, and is deleted with the session. The helper that owns it deletes it when pi is killed.
- **Its apps are contained.** macOS starts them outside the session's sandbox, so each gets a sandbox of its own: no files of the
  user's, no writing outside the Simulator, no other program's socket, no launching of Mac apps.
- **It needs Xcode,** and says so without it. The helpers (`simulator/native/`) are built with it when a session first opens an app.
  Everything Apple doesn't document is used only there; when an Xcode update breaks a part, the tools say which, and pictures and
  output still work.

A new kind of app is a `ControlledApp` (`app.ts`) and a tool that opens it. See "App control" in `docs/design.md`.
