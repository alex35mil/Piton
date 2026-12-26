# Messages Extension

Lets a session's agent write to other agents through piton's daemon. Registered only in a session piton's daemon
launched.

- **`send_message {to, child?, agent?, text, expects_reply?}`:** `to=parent` goes to the session's parent: the chat of
  its item's Epic or parent Task, else the Epic's chat that started it (the project's chat and threads are no one's
  parent). `to=child` (an Epic's or parent Task's chat only) goes to one of its children, named in `child` by its
  tracker item or its session key. `to=agent` goes to any other agent of the project, when the user asks, named in
  `agent` by `project` or an address `list_agents` gave (`chat:4`, `session:87`). `expects_reply` makes it a question.
- **`list_agents {}`:** the project's other agents with their addresses: its chat, the Epics' and parent Tasks'
  chats, threads, and sessions.
- **`reply_to_message {id, text}`:** answers a question the session got; the answer goes to whoever asked.
- **`subscribe_to_child_events {events}` and `unsubscribe_from_child_events {events}`** (an Epic's or a parent Task's
  chat only, `subscriptions.ts`): which of its children's events the chat hears beyond Done, Canceled, and failures
  (`in_progress`, `in_review`). Each answers with what the chat hears now. A project's chat and threads have no
  children.
- **Never waits:** both answer once the daemon stored the message. A reply arrives later as a message.
- **A note in `<piton>`:** what a `<piton-message>` is (a notice: the daemon's report of that session's event, to its
  parent, or to the agent that started it when it couldn't start), that
  it's never the user (it approves and decides nothing), and how to answer; in a parent's chat, which child events it
  hears.

The daemon resolves the recipient, keeps the message until pi takes it, wakes a recipient that isn't running, and holds
messages between two agents past its loop limit until the user writes (`cli/src/daemon/messages.rs`). Messages arrive
through the queue extension as Piton's custom message `piton-message`, never as a user message.

See "Messages between agents" in `docs/design.md`.
