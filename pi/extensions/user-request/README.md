# User Request Extension

Lets a session's agent say why it stops for the user, through piton's daemon. Registered only in a session piton's
daemon launched.

- **`request_user {reason, headline, context?}`:** `reason` is `decision`, `approval`, `blocked`, or `review`. The
  user's devices get the headline and context as a notification when the run ends, unless the user is at the session.
- **Never asks or waits:** the tool answers at once, and the user's answer arrives as the next message. It approves
  nothing. A question that a few concrete answers settle now is [`ask`](../ask/)'s.
- **One per run:** a later call replaces the earlier one. It goes when the user sends the session something.
- **Workflows send their own** where the work waits for an approval: a plan, a submit, a ship.

See "Notifications" in `docs/design.md`.
