# User News Extension

Lets a session's agent tell the user something important that needs nothing from them, through piton's daemon.
Registered only in a session piton's daemon launched.

- **`tell_user {headline, context?}`:** the user's devices get it as a notification when the run ends, unless the user
  is at the session. Without a context, the reply follows the headline.
- **When it matters:** in a run another agent's message started, whose plain reply notifies no one. What needs the user
  is [`request_user`](../user-request/)'s.
- **One per run:** a later call replaces the earlier one. A workflow step that goes on doesn't take it back, and a
  request or a failure in the same run is told with it. It goes when the user sends the session something.
- **Workflows send their own** when an Epic or a parent Task is finished.

See "Notifications" in `docs/design.md`.
