# Piton's next architecture

The design for local-first work (#1070), scopes and accounts (#1089, #819), and runners (#1090). Nothing here is built yet: [design.md](design.md) describes what is, and each Epic moves its part there as it ships. The schema is [next-architecture.sql](next-architecture.sql).

Piton is a tool for one person: it organizes their own workflow, and works well with a team's tools. So the user's work lives in Piton, and a tracker or forge is where they share it. Piton has no team accounts, permissions, or shared boards.

## How it works

**Piton has its own list of work, on the user's Mac.** The board, search, and agents use only that list. They're fast, and they work offline and without GitHub or Linear.

**A tracker holds a second copy of the items the user shares.** The daemon keeps both copies the same in the background. Agents don't call the tracker for it, and nothing waits for it.

**One Mac, the host, holds all of it.** Other machines, called runners, can run sessions for it. The apps connect only to the host.

```mermaid
flowchart LR
  apps[Mac, iPhone, iPad apps] <--> host
  subgraph host [Host]
    daemon[Daemon] <--> db[(Work, sessions, history)]
  end
  daemon <-. shared items .-> tracker[GitHub or Linear]
  daemon <--> agents[Agents on the host]
  runner[Runner: daemon and agents] --> daemon
```

## Terms

- **Scope:** projects kept apart, with their own logins, such as work and personal. Scopes nest. A project belongs to exactly one.
- **Project:** a repository the user works on.
- **Item:** one piece of work, from inbox to done. It's a Task, an Epic, or a review of someone else's pull request.
- **Attempt:** one line of work on an item: its branch, checkouts, sessions, and deliveries. There's normally one, and the user doesn't see the word until there are two.
- **Delivery:** one branch on its way into another. A Task in parts has several.
- **Merge:** what landed in a branch, and when.
- **Document:** a plan, notes, result, or report of an item.
- **Checkout:** a folder with a project's code on one machine: the source, or a worker.
- **Session:** an agent's work in a checkout. **Conversation:** one file pi writes for it.
- **Subagent:** an agent that works for one session and reports back to it, such as a reviewer.
- **Machine:** the host or a runner.
- **Account:** a login to one service, on one machine, for one scope.
- **Tracker item:** an issue on GitHub or Linear. It's an item's other copy, or an issue Piton only knows about.

Today's code calls what a chat is about its scope (`ChatScope`). That becomes the chat's subject, so scope means one thing.

## The model

```mermaid
erDiagram
  SCOPE ||--o{ SCOPE : "contains"
  SCOPE ||--o{ PROJECT : "has"
  PROJECT ||--o{ ITEM : "has"
  ITEM ||--o{ ITEM : "is parent of"
  ITEM ||--o{ ATTEMPT : "is worked on in"
  ATTEMPT ||--o{ DELIVERY : "ships through"
  MERGE ||--o{ DELIVERY : "lands"
  DELIVERY ||--o{ PULL_REQUEST : "may have"
  ITEM ||--o{ DOCUMENT : "has"
  ITEM ||--o{ TRACKER_ITEM : "may be copied to"
  MACHINE ||--o{ CHECKOUT : "holds"
  PROJECT ||--o{ CHECKOUT : "is checked out in"
  ATTEMPT ||--o{ CHECKOUT : "uses"
  CHECKOUT ||--o{ SESSION : "runs"
  SESSION ||--o{ CONVERSATION : "writes"
  SESSION ||--o{ SUBAGENT : "uses"
  ATTEMPT ||--o{ REVIEW_ROUND : "is reviewed in"
  REVIEW_ROUND ||--o{ REVIEW_REPORT : "has"
  SUBAGENT |o--o| REVIEW_REPORT : "writes"
```

### Identity

Every row has the host's own number, never reused. Paths, branches, issue numbers, and titles are facts about a row, so they can change or differ between machines.

- **Items** also have a permanent number per project, written `T-12`. Once an item is linked, Piton shows its tracker reference instead (`#12`, `ENG-12`). Both find it, and so does `t12` in search.
- **Branches** are named when work starts: after the tracker's reference when there is one, else after `T-12`. They're never renamed.
- **The host** keeps its `host_id`, and sessions and chats keep their numbers. Clients name a session by host and number, which stays unique with several hosts (#913).

### Lifecycles

**An item** is `inbox`, `backlog`, `todo`, `active`, `done`, or `canceled`.

- Someone else's issue or pull request starts in `inbox`. Accepting it moves it to `backlog`; declining cancels it.
- It's `active` from its first attempt until it's finished, including between the parts of a Task.
- `done` and `canceled` can be reopened.

**An attempt** is `planning`, `implementing`, `ready`, `kept`, or `dropped`. An item has at most one kept attempt. When an active item has several, it shows the furthest one's stage.

**A delivery** is `open`, `merged`, or `dropped`. It's merged exactly when it has a merge.

**A checkout** is `planned`, `present`, `deleting`, or `deleted`. The row outlives the folder, so an archived session still knows where it ran.

The tracker's Status is worked out from these, as it is today:

| In Piton | On the tracker |
| --- | --- |
| Inbox | left as it is |
| Backlog, Todo | Backlog, Todo |
| Active | In Progress |
| Active, ready, with an open pull request | In Review |
| Done, Canceled | Done, Canceled |

### Who owns what

- **The host owns** scopes, projects, items, their order, documents, attempts, deliveries, merges, sessions, chats, messages, the merge queue, usage, and history. It also has a full copy of every conversation.
- **A runner owns** the folder of a checkout and any commits not sent yet, its running processes, and its logins. While a session runs there, it writes the conversation.
- **The tracker shares** an item's title, text, state, Priority, labels, parent, blockers, and comments. Either side may change them.
- **The tracker owns** the reference, the assignee, and who wrote an issue or a comment. Piton copies them. Starting an item assigns it to the user, as today.
- **The forge owns** a pull request's state, checks, and reviews.
- **The user's own files own** configuration, as today, including which folders are which scope.

## Trackers

### Connecting one

A project has at most one connected tracker. Connecting asks two things, and both can be changed later:

- **What comes in?** Everything, only what's assigned to the user, or only what they pick. Any single issue can be found by a live search and brought in.
- **Are new items shared?** If not, an item stays private until the user chooses Share.

| | Comes in | New items |
| --- | --- | --- |
| Own project, or one with a friend | everything | shared |
| A team's project | assigned to me | private |
| Someone else's repository | what I pick | private |

- **An issue Piton only knows about** is a tracker item with no item: a teammate's blocker, their Task in the user's Epic, or their Epic around the user's Task. It shows its title, status, and assignee, and never appears as the user's work.
- **An issue that's reassigned** leaves the board if the user hasn't started it. If they have, it stays, and Piton says so.
- **In a repository the user can't edit,** what the tracker refuses stays in Piton only.
- **Switching trackers** disconnects one and connects another. The old links are kept, and the items don't change (#35).

### What is sent

- **Shared items:** the fields above, and the plan and result, published as today.
- **Never sent:** private items, notes, reviews, usage, and the user's order. GitHub and Linear both hide order changes from a change check, and the order is personal anyway.
- **Comments:** each is private or shared. Sharing an item doesn't publish its earlier comments.
- **An agent's comment starts private.** Sending it is a message to people, so it needs the user's approval, unless a permission rule allows it. Today only an instruction asks for that (#135).

### Finding changes

The user's own changes go out within seconds. Checks for others' changes run when they matter:

| When | Check |
| --- | --- |
| A board or an item is opened, or Refresh | at once |
| A board stays open | every minute |
| An agent starts or ships an item | at once, that item |
| Other projects, while Piton is used | every 15 minutes |
| The user is away | every hour |

A project can turn the background checks off.

**GitHub** needs three small checks, because no single one sees everything (all measured):

| Check | Sees | Misses |
| --- | --- | --- |
| Issues changed since | title, text, labels, comments, closing | sub-issues, blockers, the board |
| The repository's events | sub-issues, blockers, Status | Priority |
| The board's change time | any board move | which item: a second read of the items changed today finds it |

- The first two cost nothing against the rate limit when nothing changed. The third costs 1 of 5,000 points an hour.
- A check that finds nothing is about 5 KB. An entry in the events list is about 20 KB, so only a few are asked for at a time.
- The list of changed issues can be up to 8 seconds late, so each check starts a little before the last one ended.

**Linear** lists issues and comments by change time. Blockers move the issue's time.

**Neither reports every deletion.** A deleted comment moves its issue on GitHub, so reading that issue's comments again finds it. On Linear nothing moves. A deleted GitHub issue just disappears from the lists.

So Piton compares an item with the tracker when it's opened, and everything once a day. For this repository, the daily read of the 120 open issues with their text, relations, and comment IDs took 9 points and 4 seconds. Listing all 632 issue numbers, to find deleted ones, took 7 points and 5 seconds.

### Deciding what to do

For each field, Piton remembers the value both sides last agreed on, as a pair: its own, and what the tracker returned for it. The pair matters because Linear rewrites Markdown: comparing against its own version keeps that from looking like an edit.

- **Only one side changed:** that value goes to the other side.
- **Both changed state or Priority:** the newer change wins, by the time that field was changed. Piton keeps its own time for each field. GitHub's board gives one for each value. Linear's history gave one for Priority on older issues, but nothing on a new issue after four minutes, and no state change was seen in it. #1070 has to check that. Without a field's time, the issue's own time is used, so a later edit of another field can make an older change look newer.
- **Labels, parent, and blockers:** each one added or removed is its own change.
- **Both changed the text:** the changes are merged line by line. If the same lines clash, both versions are kept, nothing is sent for that field, and the item asks the user to choose.
- **Both changed the title:** the item asks.
- **Comments** follow the rule for text. Only the user's own can change on both sides.

### When things go wrong

- **No connection:** changes wait and are tried again, less often each time. Several edits go out as one. The item shows what hasn't been sent.
- **A crash after a write, before it's recorded:** the next check sees both sides equal, and nothing is sent twice.
- **A crash while creating an issue:** each creation carries Piton's own ID, as a hidden comment on GitHub and as the issue's ID on Linear. Piton looks for it before it creates again.
- **Someone edits in the second between Piton's read and its write:** neither tracker can refuse a write based on old data. On GitHub, Piton then checks the edit history, finds the overwritten text, and merges it. Linear offers no earlier text, so that edit is lost.
- **Deleted on the tracker:** the item stays in Piton, becomes private, and says so.
- **Deleted in Piton:** a private item is deleted. A shared one is canceled, which closes the issue.

A prototype ran 17 such checks against the real services. All passed on GitHub. On Linear, 15 did. The other two are the limits above: the lost edit, and an older Priority that looked newer. It covered title, text, state, and Priority, not yet labels, comments, parents, and blockers.

## Shipping without a forge

- **Submitting** marks the delivery ready. With a forge, it opens a pull request.
- **Shipping** takes the merge turn, as today, checks the target again, and merges. With a forge, the forge merges. Without one, the daemon does, in the host's source checkout, and refuses when that has uncommitted changes in the way.
- **Either way there's a merge record:** the target, the commit, and the time.

## How agents reach work

**Tools.** One small set, the same for every project: find, read, create, and change items, comment, set what blocks one, move its stage, submit, and ship. They answer from Piton at once. The steps that made agents read, write, and repair a tracker go, along with the approvals for them.

**Documents are files while an agent works.** The daemon writes an item's documents into its checkout, under `.piton/.local/work/<item>/`, and saves each change as a revision. Agents keep using their usual file tools. If the user edits the same document in the app, the changes merge like synced text. Each checkout has its own copies, so today's link to the source's folder goes.

**Permissions** apply to the tools as to any other. Changing a shared item reaches the tracker, so a project can ask first.

**On a runner,** an agent talks to its own daemon, which answers what's local and passes the rest to the host:

| Answered on the runner | Passed to the host |
| --- | --- |
| commands, the sandbox, file writes, processes, the browser, app runs | items, documents, messages, chats, starts, the merge turn, previews |

Questions for the user always go to the host.

## How the apps reach work

The apps keep one connection to the host and the protocol they have, with new requests for boards, items, documents, and conflicts. The host sends a board once, then only its changes, as it does for the session list.

On the converted data, with 633 items, a board query took 2 ms and a search 0.2 ms.

The apps still hold no logic. What's in the inbox, what an item is called, and what a conflict offers are the host's.

## Subagents and reviewers

An agent can hand work to another agent in two ways:

- **A subagent** works for one session, on the same machine, in the same checkout and scope, with the logins the project resolves to. The user sees it inside its session, not in the sidebar. It ends with its answer.
- **A session** an agent starts, such as an Epic's Task, is work of its own, with its own chat and usually its own worker.

A subagent records what it's for, its model and thinking level, its state, and its conversation when that's kept. A reviewer is one kind. Another kind needs no new table.

**Several reviewers:** a saved reviewer choice becomes a list, wherever it's kept: with a session, a chat, and a new session's draft. In configuration files, `reviewer` takes one name, as now, or a list, so nobody has to change theirs.

A review round lists its reviewers from its start, each with its model. Each one's report is empty until it finishes, so a reviewer that failed is seen. How the reports combine is left to the feature. The proposal is that any blocking finding blocks the round, and the agent merges duplicates.

## Scopes

### Defining one

A scope is defined in the user's own configuration, on a folder above projects or in a project:

```toml
# ~/Projects/work/.piton/config.toml
[scope]
id = "work"
name = "Work"
use_default_logins = false
```

- **`id` is its identity.** The folder can move, and can differ on another Mac.
- **In a project, only `config.local.toml` counts.** `[scope]` in a repository's committed file is ignored with a warning, even in a trusted repository. A cloned repository can't choose logins or runners.
- **Everything else is in the default scope,** which the user never sees unless they add another.
- **A project's workers and its checkouts on runners** are in the project's scope, wherever they are.
- **Moving a project** to another scope moves its items and history with it. Its earlier conversations stay readable.

### Inheriting

A project uses the nearest scope's login for each service, then its parents'. A top-level scope says whether it then uses the default logins, and Piton asks when it's created. If nothing is found, the session says which login is missing.

The user's case, checked on the schema:

```mermaid
flowchart TB
  work["Work: Claude login"] --> internal["Internal: own Linear login"]
  work --> a["Client A: own Linear login"]
  a --> p["Client A's app uses Work's Claude and Client A's Linear"]
```

Other settings keep today's rule: the nearest configuration file wins.

### Separate logins in pi

pi keeps one login per provider in its agent directory, and one per MCP server name and address. So Piton manages a directory for each scope that needs one:

- **Its own model login:** its own directory.
- **Only its own MCP browser login:** its own directory, whose `auth.json` links to the parent's. In a test with fake logins, 40 writes from both sides at once lost nothing.
- **Only its own token:** no directory. The token is in the session's environment.
- **Claude Code:** its login is in Claude's own folder, so the scope gets one of those.

pi's settings and extensions are shared with the parent unless the user separates them. A directory the user already set, for example with mise, is used as it is.

### Access between projects

Whether agents can read other projects' conversations and plans, and message their agents, is set in the user's own files:

- **Between scopes:** off by default. Reading and messaging each need both scopes to allow it.
- **Inside a scope:** the user chooses. The proposed default is to ask, as #749 suggests.
- **A message is never an approval,** from any project.

**What the sandbox does:** other scopes' conversations, plans, and logins are closed to sandboxed agents, and allowed reading goes through Piton's tools. Today, a sandboxed agent can open any project's conversation files directly. Code in other scopes stays readable, as the user chose. Sessions on the host have no sandbox, so there only the tools hold back.

## Accounts

An account says that a login exists: the service, its name, where the secret is kept, and whether it works. The secret stays with pi, Claude, the Mac's keychain, the environment, or fnox, and never in Piton's database.

- **Model providers** sign in through pi's own code. Run without a terminal, it offered links, device codes, and pasted codes for 8 of its 10 browser logins. The other two weren't reached: one needs an installation ID, and one had no connection.
- **From another device:** use a device code or a pasted code where the provider has one. Otherwise the app can catch the browser's return, if the login offers that.
- **Tokens for GitHub, Linear, and others** can be typed into Piton, which keeps them in the keychain. The environment and fnox keep working.
- **On a runner,** the same screen signs in there. Browser logins are never copied. The user can choose to send a key or a long-lived token.

This changes the rule that Piton never touches pi's agent directory. It becomes: Piton changes logins there only through pi's own code and at the user's request, and manages only the directories it made.

## Runners

- **A runner runs the same `piton`,** with a small database for what it hasn't sent yet. It connects to the host, and the user approves it there once.
- **Conversations:** the runner sends each new part of the file. pi sometimes rewrites a whole file, so each part comes with a check of what came before, and a mismatch sends the file again.
- **When the host is away,** the session goes on until it needs the host. What it did is sent later, in order.
- **Commits without a forge** travel over the same connection as Git bundles, in both directions.
- **A checkout with work the host doesn't have** isn't deleted.
- **Where a session runs:** the host, unless the project or the user picks a runner that the scope allows.
- **Linux:** a machine says which system it is, and a project can require macOS. The sandbox, the service, and the keychain need a Linux counterpart before one can join.

## History

Recorded from the start:

- **Usage, for each run and model:** the session, item, attempt, stage, machine, account name, model, thinking level, tokens, cost, times, and whether it was the main agent or which subagent.
- **Stages:** each change, when, and whether the user, an agent, or the tracker made it.

Neither holds any message text.

## What stays, changes, and goes

**Stays:** the daemon that owns every pi, the sandbox and its questions, permissions, chats and their memory, messages, gates, reviews, notifications, previews, app runs, the merge queue's turns, and configuration files.

**Changes:**

- Projects, workers, and work are found by their numbers instead of their paths.
- `relations` becomes the work model, and its tracker items become copies.
- `tracker` grows from reading lists to syncing.
- A session's place becomes a checkout, and its pi file a conversation.
- Workflow skills keep the lifecycle and lose the tracker steps.

**Goes:**

- The workflow tools that prepare, record, and recover tracker writes. `integrations` and `init` have 16,900 lines today, though the forge's part stays.
- `metadata.json`, `resource-ids.json`, and the shared `.piton/.local/` folder.
- The tracker picker's live lists, replaced by the board, inbox, and search.
- Setup's part that builds a tracker's fields and labels, except what sharing needs.

## The one-time conversion

It runs once, for the one existing user, and its code is deleted afterwards. The conversion is part of #1070's last step.

**Before:** no Task is in progress. An Epic that's open between its Tasks is fine: the rehearsal had several, #981 among them.

1. Stop the daemon, and copy the whole state folder aside.
2. Read all issues, comments, and pull requests from GitHub. Reading the 632 issues took 33 seconds.
3. Build the new database as a new file. The old one is only read.
4. Check it, as below. If a check fails, stop: nothing has changed yet.
5. Put the new file in place, and start the new Piton.

**The way back:** stop the daemon, put the copied folder back, and install the previous Piton. Work files stay where they are, so nothing there needs restoring. Work done in between stays in Git and on GitHub, but Piton forgets it.

**What carries over:** the host's identity, session and chat numbers, conversations, memories, previews, drafts, flags, messages, trust, and devices. So the apps stay connected, and a message waiting in an app still finds its session. Every issue becomes an item, linked, so nothing is created twice. A Task that never had an issue becomes a private item.

**What stays as files:** scratch folders and reviewers' logs, about 5 GB. Only each review's findings are converted.

### Rehearsal

It ran on a copy of the real database, the real work folders, and this repository's issues, in about 4 seconds.

| Kept | Count |
| --- | --- |
| Sessions, with the same numbers | 239 of 239 |
| Conversation files found | 303 of 303 |
| Pull requests | 232 of 232 |
| Messages | 315 of 315 |
| Work documents on disk | all |
| Past usage | all 239 sessions |

- No reference was broken, and a second run gave the same result.
- The first try missed 249 documents of subtasks and parts. That's why a document and a review can belong to a delivery.
- Older work folders name 149 more merged pull requests that the database never had. The conversion reads each folder's own files for the branch, pull request, and parts, and GitHub for the merge. A part whose pull request is named nowhere is settled by hand first. In this copy that was one, which merged after the copy was made.
- Every review report on disk converts, with the model that wrote it, as a round with one reviewer.
- The last two points, and reviewers as a list, came after the full rehearsal. They were checked on an empty old database with a few made-up rows and the real work folders. The full rehearsal wasn't repeated.
- 35 finished Tasks were still open in Piton's old record. They follow GitHub.
- Two sessions were about another repository, which wasn't read. They're kept, with no item. The real conversion reads every connected repository.
- Pull request state changes aren't kept, only their current state. The chats' search index isn't either: it's rebuilt from the conversations.
- Six of the old tables were empty: blockers, failed starts, host answers for app runs, the merge queue, worker deletions, and leftover processes. Host answers and failed starts are copied when there are any. The conversion stops if a merge, a deletion, or a leftover process is still going, and it lists waived blockers to set again by hand.
- **Not rehearsed:** the few work folders of two other projects, and starting a new Piton on the result, since it doesn't exist yet.

### The exception to the migration rule

`AGENTS.md` lets the schema change only through added migrations. #1070 adds this there, and removes it with the conversion's code:

> **One exception, for #1070:** the schema in `docs/next-architecture.sql` replaces `MIGRATIONS` as a new version 1, in a new file. `piton` refuses to open the old database and names the conversion, which is the only code that reads it. From then on, the rule applies as before.

The new database has its own SQLite application ID, so an old and a new file can't be confused by their version numbers.

## What each Epic builds

**1. Local-first work (#1070)**, on one umbrella branch, so the old and the new never run side by side:

1. the new schema and the daemon on it;
2. items, documents, and the agents' tools, with the workflows moved over and the old steps deleted;
3. the board, inbox, search, and item page;
4. GitHub sync, then Linear;
5. shipping without a forge;
6. the conversion.

Usage and stage history start here. Scopes exist here only as the default one.

**2. Scopes and accounts (#1089, #819)**, straight to `main` in steps. Scopes go first, since the user needs them soon: defining them, inheriting logins that already exist on the Mac, the filter in the apps, the sandbox, and access between projects (#749). Then the accounts screen, signing in, tokens, and onboarding.

**3. Runners (#1090)**, after both: pairing, running a session elsewhere, copying conversations and commits, choosing a machine, then setup over SSH, which needs the standalone install (#403).

**How early scopes can ship:** they could come before #1070, on today's schema, with only their storage redone. The user chose to have them with accounts. If they're needed sooner, step 2 can go first without changing this design.

Meanwhile, part of it works today: a folder can already have its own pi directory, tokens, and session limit through mise and Piton's configuration files.

## Logged features

None of these changes an identity or an owner:

- **Change trackers (#35):** nothing to add. A new connection, and the old one kept.
- **One Task resolving several issues (#198):** adds a table that links a delivery to the other items it resolves.
- **Stacked pull requests (#446):** adds a column for the delivery that one is based on.
- **Restore a deleted worker (#493):** nothing to add. The checkout's row gets its folder back.
- **Start work from other apps (#515):** nothing to add. A link names a tracker, which names the project.
- **Parked messages (#653):** adds a table under the session.
- **Search by meaning (#740):** adds an index outside this database, over documents, comments, and conversations.
- **Messages to other projects (#749):** nothing to add. Messages already name agents by the host's numbers.
- **Archive (#768):** nothing to add. Sessions, their checkouts, and their work are all kept.
- **What waits for the user (#867):** adds a table of what's waiting, for a session and item.
- **Parts that never finish (#948):** nothing to add. The item stays active, and deleting its worker can say so.
- **Agents' flags (#974):** nothing to add. A flag already says who set it.
- **Review Panel (#981):** previews already belong to the item. App runs belong to a checkout.
- **Walkthroughs (#996):** adds steps under a preview.
- **Merging branches together (#1054):** nothing to add. One merge can have several deliveries.
- **Questions and answers in history (#1058):** adds a table under the session.
- **Elevated credentials for one command (#1077):** nothing to add. The sets are the user's configuration.

Three ideas have room and no tables: **releases** group merges, **reports** of where work came from link to items, and a project's **decisions and lessons** link to their item.

## Open issues

**Resolved by #1070:**

- #9 and #18: agents no longer depend on GitHub's automations. What they do is an ordinary change that comes in.
- #345, #647, #655, #665, #684, #687, and #695: they're about the inputs and replies of steps that go. The new tools mustn't repeat those mistakes.
- #413: labels are stored once.
- #667: adding an existing item to an Epic is one change in Piton.
- #784 and #801: a start finds the item in Piton, with no search on the tracker.
- #198 and #948, if their small additions are included.

**Changed:**

- #35 becomes a setting.
- #135 becomes the private comment above.
- #172 becomes a check before an item is shared.
- #59 is covered by the inbox.
- #275 and #547 shrink with setup.
- #39 becomes the list of reviewers.
- #715 is mostly the usage record, which names each subagent.
- #85 stays, for the logs left as files.
- #714 and #829 stay, in the forge's part.
- #913 is only for hosts that share nothing.

**Should wait:** new work on trackers, workflow tools, or the database until #1070, and #996, because it adds saved data. The rest of #981 can go on.

Nothing is closed until the part that resolves it ships.

## Decisions

The user's, unless marked as proposed:

- **Piton holds all work,** and the tracker is a copy, because GitHub and Linear are slow to work in and agents spend steps on them.
- **One host.** Several databases could start the same Task twice.
- **Reviewers are a list,** and one report per round would have had to change for it.
- **Attempts are in the model now,** because adding them later moves branches, sessions, and pull requests.
- **What comes in and what's shared are per project,** because a team's tracker isn't the user's list.
- **Text conflicts ask, and small fields don't.**
- **Reading or messaging another scope needs both to allow it,** because information leaves one and arrives in the other.
- **Code in other scopes stays readable** in the sandbox.
- **Proposed: numbers instead of random IDs.** Only the host creates rows, and today's session numbers stay valid.
- **Proposed: the user's order isn't synced,** since neither tracker reports changes to it.
- **Proposed: an agent's comment starts private.**
- **Proposed: a review of someone's pull request is an item,** so it has a place on the board and in the inbox.

## Left to the Epics

- Screens, and the exact tools and requests.
- How a sandboxed session gets a token kept in the keychain without being able to read others.
- Whether the Assistant, which belongs to no project, follows the default scope's access or its own.
- The default for access between projects of one scope.
- A runner on a Mac that nobody is logged in to.
