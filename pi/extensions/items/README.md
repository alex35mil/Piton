# Items Extension

Lets the agent work with its project's items, the work Piton keeps itself, through piton's daemon. Registered in every
session the daemon launched, but not the Assistant's, which works for no project.

| Tool | What it does |
| --- | --- |
| `find_items` | lists or searches the items |
| `read_item` | one item with its text, comments, blockers, and attempts |
| `create_item` | a new item, in Backlog or Todo |
| `change_item` | words, state, Priority, parent, labels, blockers, and place in the order |
| `comment_on_item` | adds a comment |
| `edit_item_comment` | replaces an agent's comment |
| `set_item_stage` | `planning`, `implementing`, or `ready` |
| `waive_item_blockers` | goes on despite what blocks it, when the user said so |

- **The daemon decides.** It looks up every name (`P-12`) in the session's own project and applies the rules. What the
  project doesn't have is refused in the same words, whoever has it.
- **Permission rules apply** as to any tool, such as `allow = ["find_items", "read_item"]` or `ask = ["change_item"]`.
- **One call is one change:** all of it is applied, or nothing.
- **`version`** is of the words the agent read. New words over older ones are refused, with what's there now. A change answers
  with a new one only when it wrote the words.
- **`on_users_word`** passes on a decision only the user makes: finishing a Task without subtasks that was worked on here, waiving a blocker,
  and the plan gate's label. `users_own_words` says that a text is the user's, so it isn't marked as an agent's.
- **Left out on purpose:** accepting a Task list, sharing, deleting, submitting, and shipping.
- **Results:** short text for the model, and the answer itself as `structuredContent` for scripts (`answers.ts`). A refusal
  throws, with what to do next in its words.

Files: `index.ts` the tools, `answers.ts` what they return, `request.ts` the daemon's request, `text.ts` the model's text.

See "Items" and "Which items an agent reaches" in `docs/design.md`.
