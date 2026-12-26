# Ask Extension

Lets a session's agent ask the user to choose or fill something in, through piton's daemon. Registered only in a session
piton's daemon launched.

- **`ask {question, explanation?, fields}`:** one or more fields, each with an `id` that names its answer:
    - `choice`: one of a few options, each with a short description, one of them `recommended`. The user can type an answer
      of their own unless `own` is `false`.
    - `choices`: any number of the options.
    - `text`: a line, or several with `multiline`.
    - `settings`: a few settings with their values already chosen.
- **The result** is the typed answer by field id: `{"option": "…"}` or `{"own": "…"}` for a choice, a list of labels, a
  text, or the settings' values by id. When the user skips the question, the agent is told so and goes on.
- **The run waits** for the answer, which never times out. An approval shows ahead of it. Cancelling the run closes it.
- **It approves nothing** that a permission rule or a workflow gate decides. The permissions extension leaves the tool
  alone: the user isn't asked whether they may be asked.
- **Which to use:** `ask` when a few concrete answers settle it now; [`request_user`](../user-request/) when the agent
  stops and the user has to look at something; plain text when it's a conversation.

Code in the package asks with the same form: `askForm` in [`__lib/form.ts`](../__lib/form.ts), which also lets an option
reveal further fields and a form carry notes, details, and a link. The MCP sign-in is one.

See "Questions" in `docs/design.md`.
