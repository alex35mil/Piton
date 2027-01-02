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

## What Piton fixes, and what users choose

People work differently, so a habit or a tool of one user is a default at most.

**Fixed for everyone,** because breaking one loses work, leaks something, or speaks for the user:

1. One host holds the work.
2. A repository's committed files can't choose logins or runners, or loosen anything the user hasn't trusted.
3. Piton's database never holds a secret.
4. A message from another agent never counts as the user's approval.
5. Nothing that exists only in one place is deleted without saying so.
6. When Piton can tell that two people changed the same thing, it doesn't silently drop one.

**Chosen by the user,** each with a default, for everything, a scope, or a project:

| What | Default | Also possible |
| --- | --- | --- |
| Tracker, forge | none | GitHub, Linear; one without the other |
| Issues from others | wait in the inbox | straight to Backlog |
| Plans and results on the tracker | published for shared items | never |
| Agents' comments | private until shared | posted at once |
| Approvals of plan, submit, ship | today's gates | none, or more |
| Where agents run | in the sandbox | without it |
| Agents in other projects | ask in a scope, off between scopes | any of off, ask, allow |
| Where work happens | a worker's clone | the source |
| How work lands | a pull request with a forge, else a local merge | commits straight on the target branch; push the branch only |
| Merge method | squash | merge, rebase |
| Plan and review steps | on | off: only items, the board, and sync |
| Secrets | asked for | any source under [Accounts](#accounts) |
| Git login | whatever the user's Git uses, SSH or HTTPS | a login of the scope |
| Agents' own logins | as today: what the shell has | only chosen ones, placeholders with fnox, or none |
| Connecting a runner | Tailscale, set up on the runner itself | set up and connected over SSH |

### Checked against different users

- **No tools at all:** signs in to a model provider, and has items and a board. Git uses the keychain over HTTPS, as macOS sets it up. No fnox, 1Password, mise, or Tailscale is needed.
- **Careful:** links to secrets in a password manager, fnox to hide them from agents, the sandbox, and every approval on.
- **Free:** no sandbox, no approvals, tokens in the environment, agents that post and read everywhere.
- **Straight to main, no pull requests:** the item is done when its commits are on the target branch.
- **Another forge,** such as GitLab: Piton only pushes the branch, and the user opens the merge request there. The part stays submitted until Piton finds its changes in the target, or the user says it's done.
- **A company with rules:** GitHub Enterprise, required checks and reviews, GitHub's merge queue, and Piton's configuration kept out of the repository.
- **No plans or reviews:** the user or an agent moves items by hand, and any session can work on one.

## Terms

- **Scope:** projects kept apart, with their own logins, such as work and personal. Scopes nest. A project belongs to exactly one.
- **Project:** a repository the user works on.
- **Item:** one piece of the user's work, from Backlog to done. It's a Task, an Epic, or a review of someone else's pull request.
- **Attempt:** one line of work on an item: its branch, clone, sessions, and deliveries. There's normally one, and the user doesn't see the word until there are two.
- **Delivery:** one branch on its way into another. A Task in parts has several.
- **Merge:** what landed in a branch, and when.
- **Document:** a plan, notes, result, or report of an item.
- **Source:** the folder where the user keeps the project on a machine.
- **Clone:** the copy of the source that a worker works in.
- **Project folder:** either of them, where the difference doesn't matter.
- **Session:** an agent's work in a project folder. **Conversation:** one file pi writes for it.
- **Subagent:** an agent that works for one session and reports back to it, such as a reviewer.
- **Machine:** the host or a runner.
- **Account:** a login to one service, on one machine, for one scope.
- **Tracker item:** an issue on GitHub or Linear, or a Linear Project, which is an Epic there, as today. It's an item's other copy, or something Piton only knows about.
- **Inbox:** issues and pull requests from other people that wait for the user to accept or decline them. They aren't items yet.
- **Chat:** a standing conversation about one **subject**: Piton itself, a project, an item with subtasks, or a scope.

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
  MACHINE ||--o{ PROJECT_FOLDER : "holds"
  PROJECT ||--o{ PROJECT_FOLDER : "has a source and clones"
  ATTEMPT ||--o{ PROJECT_FOLDER : "uses a clone"
  PROJECT_FOLDER ||--o{ SESSION : "runs"
  SESSION ||--o{ CONVERSATION : "writes"
  SESSION ||--o{ SUBAGENT : "uses"
  ATTEMPT ||--o{ REVIEW_ROUND : "is reviewed in"
  REVIEW_ROUND ||--o{ REVIEW_REPORT : "has"
  SUBAGENT |o--o| REVIEW_REPORT : "writes"
```

### Identity

**A project is recognized by its source's folder,** as today. When the folder has moved, the user says where to, and the project keeps its items and history. When an unrelated repository is at the old place, it's a new project. A fresh clone of the same one stays the project. Either is trusted anew: an answer is for the very repository it was given for, told by its folder and its Git folder, not by the path. Trust never moves by itself.

Every row has the host's own number, never reused. Paths, branches, issue numbers, and titles are facts about a row, so they can change or differ between machines.

- **Items** also have a permanent number per project, written `P-12`, for Piton. Once an item is linked, Piton shows its tracker reference instead (`#12`, `ENG-12`). Both find it, and so does `p12` in search.
- **Branches** are named when work starts, in the format the user's configuration sets, as today: from the tracker's reference when there is one, else from `P-12`. A second attempt's branch ends in `-2`. They're never renamed.
- **The host** keeps its `host_id`, and sessions and chats keep their numbers. Clients name a session by host and number, which stays unique with several hosts (#913).

### Lifecycles

**Something in the inbox** is `waiting` or `declined`. Accepting makes it an item, in the state it has on the tracker. Neither answer changes anything on the tracker: declining only keeps it off the user's board. Closing the issue there is a separate action.

**An item** is Backlog, Todo, In Progress, Done, or Canceled, the same words as on the trackers.

- It's In Progress from its first attempt until it's finished, including between the parts of a Task. While Piton works on it, it shows the attempt's stage: Planning, Implementing, or Ready. Finished work that was merged shows Shipped, and all these words can be changed, as today.
- It's also In Progress, with no attempt, when the user moves it there, or when the tracker says someone works on it outside Piton.
- Done and Canceled can be reopened, and so can its last attempt.

**On Hold** is a mark on an open item, with an optional note, not a state of its own. The item gets its own place on the board and keeps its state and stage, so resuming goes on where it was. Its agent is told, and starts nothing new. Trackers rarely have this status, so there it shows as Todo, or as one the user picks. A Status changed there meanwhile doesn't take the mark off, except Done or Canceled. An agent can't resume an item the user put on hold.

Nothing of a held item ships either, in any attempt: it gives up its merge turn, leaves the forge's merge queue, and keeps "ship it" for when it's resumed. If it was merged there anyway, Piton records that and says so.

**An attempt** is `planning`, `implementing`, `ready`, `kept`, or `dropped`. An item has at most one kept attempt. When an item has several live ones, it shows the furthest one's stage.

- Subtasks and the chat that manages them belong to the item. So an item with subtasks has one attempt at a time, and an attempt can split into subtasks only when it's the only one.
- Dropping an attempt drops all its deliveries that haven't merged, submitted ones too. Their "ship it" is taken back, they leave the merge line and the forge's queue, and Piton offers to close their pull requests. What merged stays. Its branch and clone stay until the user deletes them.

**A delivery** is `open`, `submitted`, `merged`, or `dropped`. It's merged exactly when it has a merge.

**A project folder** is `planned`, `present`, `deleting`, or `deleted`. The row outlives the folder, so an archived session still knows where it ran.

**Deleting** empties a row and keeps it. A deleted item loses its title, text, documents, comments, and labels, and leaves its number, stages, cost, and which clone was for it. A deleted session loses its title, drafts, and conversations. So history stays right, and no number is used again. Deleting an item with subtasks asks whether they go too or stay without a parent.

The tracker's Status is worked out from these, as it is today:

| In Piton | On the tracker |
| --- | --- |
| Backlog, Todo | Backlog, Todo |
| In Progress | In Progress |
| In Progress, Ready, with an open or draft pull request | In Review |
| On Hold | Todo, or the Status the user picked |
| Done, Canceled | Done, Canceled |

A Status changed on the tracker comes in by today's rule:

- **Done or Canceled** finishes the item. Its attempt ends as kept or dropped, and its agent is told. Nothing is deleted.
- **Any other move of an item Piton is working on** stays there, and is shown, until the Status Piton works out changes. A stage that leaves it the same, such as Planning that becomes Implementing, doesn't count. Piton doesn't invent or undo work for it, and doesn't move it back.
- **A move of an item Piton isn't working on** moves the item. In Progress and In Review make it In Progress, with no attempt.
- **Reopening** opens the item again.
- **A Status that no state is set up for** is shown and changes nothing.

### Who owns what

- **The host owns** scopes, projects, items, documents, attempts, deliveries, merges, sessions, chats, messages, the merge queue, usage, and history. It also has a full copy of every conversation.
- **A runner owns** its project folders and any commits not sent yet, its running processes, and its logins. While a session runs there, it writes the conversation.
- **The tracker shares** an item's title, text, state, Priority, labels, parent, blockers, and comments, and the order in a project that mirrors it. Either side may change them. Everywhere else, the order is the host's.
- **The tracker owns** the reference, the assignee, and who wrote an issue or a comment. Piton copies them. Starting an item assigns it to the user, as today.
- **The forge owns** a pull request's state, checks, and reviews.
- **The user's own files own** configuration and every preference, as today: scopes and their logins' sources, what comes in and what's shared, runners, label groups, and the names of Statuses and Priorities. The database only has facts and history. So each value has one home, and preferences travel with the user's dotfiles.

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
- **Switching trackers** disconnects one and connects another. The old links are kept, and the items don't change (#35). Connecting the same place again uses the links it had, so until then an issue stays the item it was, also for other projects that share the tracker.
- **Projects that share a tracker,** such as two repositories in one Linear team: an issue is one item, in one project. When Piton can't tell which, it waits in the inbox, and accepting it asks for the project. So does a link from another app (#515).
- **On Linear, an Epic is a Project,** and a plan is a document, as today. An item that becomes an Epic there gets a Project as its live copy, and the old issue stays linked as replaced.

### What is sent

- **Shared items:** the fields above, and the plan and result, published as today unless the project turns that off.
- **The order the user drags items into** is shared when the project mirrors its tracker: everything comes in, and new items are shared. There's no setting of its own. In any other project it stays in Piton, so the user's dragging doesn't reorder a team's board. See [Order](#order).
- **Never sent:** private items, notes, reviews, and usage.
- **Comments:** each is private or shared. Sharing an item doesn't publish its earlier comments.
- **An agent's comment starts private.** Sending it is a message to people, so the user shares it, unless a permission rule lets agents post in that project. Today only an instruction asks for that (#135).

### Finding changes

The user's own changes go out within seconds. Checks for others' changes run when they matter:

| When | Check |
| --- | --- |
| A board or an item is opened, or Refresh | at once |
| A board stays open | every minute |
| An agent starts or ships an item | at once, that item |
| Other projects, while Piton is used | every 15 minutes |
| The user is away | every hour |

| Work waits for a blocker, a check, or a review | every 5 minutes, also while the user is away |

A project can turn the background checks off, except the last row, which is as today: an agent that waits overnight goes on when it can.

**GitHub** needs three small checks, because no single one sees everything (all measured):

| Check | Sees | Misses |
| --- | --- | --- |
| Issues changed since | title, text, labels, comments, closing | sub-issues, blockers, the board |
| The repository's events | sub-issues, blockers, Status | Priority |
| The board's change time | any board move | which item: a second read finds it, of the items changed since the day of the last check |

- The first two cost nothing against the rate limit when nothing changed. The third costs 1 of 5,000 points an hour.
- A check that finds nothing is about 5 KB. An entry in the events list is about 20 KB, so only a few are asked for at a time.
- The list of changed issues can be up to 8 seconds late, so each check starts a little before the last one ended.

**Linear** lists issues, comments, Projects, and documents by change time. Blockers move the issue's time. A Project's time doesn't move when an issue joins it or its document changes, but theirs do.

**Neither reports every deletion.** A deleted comment moves its issue on GitHub, so reading that issue's comments again finds it. On Linear nothing moves. A deleted GitHub issue just disappears from the lists.

So Piton compares an item with the tracker when it's opened, and everything once a day. For this repository, the daily read of the 120 open issues with their text, relations, and comment IDs took 9 points and 4 seconds. Listing all 632 issue numbers, to find deleted ones, took 7 points and 5 seconds.

### Deciding what to do

For each field, Piton remembers the value both sides last agreed on, as a pair: its own, and what the tracker returned for it. The pair matters because Linear rewrites Markdown: comparing against its own version keeps that from looking like an edit.

- **An automation isn't a person.** GitHub's Project automation changes a Status right after Piton does: when an issue was canceled and closed, its bot set Done one second later. The issue's events name who did it. So a minute after each Status write, Piton looks once whether it held, whichever board is open. When a bot changed it, Piton writes it once more, and then leaves it as it is. Its own state doesn't follow the bot, and what counts as agreed is the Status Piton sent, since the bot can be faster than Piton's next read. A person's change stands, however soon. Where the tracker doesn't say who it was, a change within that minute asks.
- **A late answer isn't a change.** In the minute after a write, a read that still shows the value from before it is ignored, unless the tracker says that it was changed after the write.
- **Only one side changed:** that value goes to the other side.
- **Both changed state, Priority, the parent, or a label of a group that allows one:** the newer change wins, by the time that field was changed. Piton keeps its own time for each field, and GitHub's board gives one for each value. Where the tracker gives none, the item asks instead of guessing. On Linear that was a new issue, whose history was still empty after four minutes. #1070 has to check which other fields have one.
- **Other labels, and blockers:** each one added or removed is its own change.
- **Both changed the text:** the changes are merged line by line. If the same lines clash, both versions are kept, nothing is sent for that field, and the item asks the user to choose.
- **Both changed the title:** the item asks.
- **Comments** follow the rule for text. Only the user's own can change on both sides.

### Order

Only in a project that mirrors its tracker:

- **When it starts mirroring,** the tracker's order comes in. Private items keep their place between their neighbors, and are never sent.
- **Settling both sides:** Piton remembers the whole order both last had. It takes the tracker's order as it is now, then puts each item the user moved since then right under the shared item above it in Piton, from top to bottom. The result goes to both sides, and order never asks.
- **Two items moved to the same place:** by that rule, the user's comes first there.
- **The same item moved on both sides:** the later move wins when both times are known, else the tracker's.
- **Which item was moved there** can be unclear: after a swap of two neighbors, the order looks the same whichever was dragged. GitHub's time for each item can tell. Without that, as on Linear, every item that could have been the one counts as moved there.
- **A neighbor that's gone or private** is skipped, for the next shared item above.
- **Noticing a move:** on GitHub the board's change time moves, and Piton then reads the whole order, as IDs only. Reading only the changed items wouldn't say where they went. On Linear nothing moves, so Piton reads the order of open items when a board is opened and in the daily check.
- **A crash part-way:** which items are being moved is saved before the first one is sent, so the rest follows to the same result.
- **When a project stops mirroring,** both sides keep the order they have, and the remembered one is dropped. Mirroring again starts from the tracker's order.
- **GitHub's board has one order for all columns,** so Piton uses that, and Linear's own order there.

The rule was simulated on 20,000 random cases, and both sides ended equal with nothing lost. Both trackers took a move from the probes, but two-way order wasn't tried on them, so #1070 has to.

### When things go wrong

- **No connection:** changes wait and are tried again, less often each time. Several edits go out as one. The item shows what hasn't been sent.
- **A crash after a write, before it's recorded:** what a write sends is saved before it's sent. The next check finishes that write first, the look at the edit history included, and nothing is sent twice. When nobody can tell whether it arrived, and someone changed the same field since, it asks.
- **A crash or a lost answer while creating something:** each creation carries Piton's own ID, as a hidden comment on GitHub and as the real ID on Linear. That goes for issues, comments, and published plans. Piton looks through everything created since, and compares what it finds with what it had sent, so edits made meanwhile on either side follow the rules above. On Linear, which rewrites Markdown, a different text counts as untouched only when that issue's, comment's, or document's own change time is exactly its creation time. Otherwise it's a possible edit. A Status or Priority that a new issue doesn't get by itself counts as someone's change, and Piton asks before it changes it. If it finds nothing, it asks the user, and never creates it a second time by itself.
- **Someone edits in the moment between Piton's read and its write:** neither tracker can refuse a write based on old data. On GitHub, Piton then finds the overwritten text in the edit history and merges it.
- **The same on Linear** isn't dependable. Its history of a text merged edits that were up to five seconds apart into one, at least for the same user. So Piton waits while someone else changed the issue in the last minute, reads right before it writes, and checks the history after. An edit saved in that last moment can still be overwritten.
- **Deleted on the tracker:** the item stays in Piton, becomes private, and says so.
- **Deleted in Piton:** a private item is deleted. A shared one is canceled, which closes the issue.

A prototype ran such cases against the real services. All 25 checks passed on GitHub, the bot's Done and a person's quick change included. On Linear, 20 of 22 did, and the other two are the overwritten edit above, without and with a crash. It covered title, text, state, and Priority. Labels, comments, parents, blockers, Linear Projects, and the one-minute wait weren't run.

## Shipping

The daemon ships, not the agent, so an agent needs no login for it. The agent still does what needs judgment, and the daemon refuses to go on without it, as today's steps do:

- **Before submitting:** the work is committed, its result written, and its final review finished.
- **The merge's title and message** are the agent's, given with the request to ship.
- **When the target moved,** the agent takes it in and runs the checks that the moved files affect, before the merge and with the turn. In a repository without CI, nothing else would test the two together.
- **A conflict** is the agent's to resolve, with its two reviews.
- **After a merge,** the source's branch is updated and the finished branch is cleaned up.

Submitting and shipping are tools under the user's permission rules and gates. A rule that asks before `git push` or a merge through MCP doesn't see the daemon do it, so the conversion lists such rules, and the user sets the same for the new tools.

- **Submitting** marks the delivery submitted, one part at a time. With a forge, the daemon pushes the branch and opens a pull request.
- **Shipping** takes the merge turn, as today, checks the target again, and merges. With a forge, the forge merges, by the project's merge method. Without one, the daemon does, in the host's source, in the sandbox a source update runs in today, with the same question about protected files. It refuses when uncommitted changes are in the way.
- **Commits straight on the target** need neither. Shipping checks that they're there, and pushes when the user wants that.
- **Only pushing the branch** is for a forge Piton doesn't know. The user or the forge does the rest.
- **Merged by someone else,** on a forge or by hand: Piton notices, and records it for that part.
- **When the item is finished:** a merge of the whole work finishes it. Whether a Task ships whole or in parts is set before its first part is submitted, as today. The one exception stays too: a Task that shipped whole and is reopened goes on in parts, with what shipped as its first part. One in parts is finished only when the user says so, since more parts may come.
- **Done without a merge Piton can find:** the user says so, and the part is dropped with that reason, not recorded as merged.
- **Every way leaves a merge record:** the target, the commit, and the time.

### Waiting for checks and reviews

Today, a forge refuses a merge whose required checks failed, and nothing waits for the ones still running. The daemon will:

- **Remember "ship it"** for the commit it was said about, across restarts, and merge once the forge allows it: required checks passed, and required reviews given. The user can take it back until then.
- **Merge only the commit the approval covers.** That starts as the approved one. It moves on only for a fix this Task's agent made for the checks, and for taking in the target, a reviewed conflict resolution included. Any other new commit, such as a teammate's push, stops the shipping and asks. The merge names the exact commit, so nothing pushed at the last moment slips in. The approval also names the target and the merge method. If either changes meanwhile, Piton asks again.
- **Give the merge turn to others meanwhile.** A branch that waits doesn't hold it. When a repository demands that a branch is up to date, Piton updates it when its turn comes and waits for those checks with the turn. If they fail, or haven't finished after a limit the user can change, 30 minutes by default, the turn passes on. The approval stays, and the branch gets in line again once its checks have passed.
- **Tell the agent when a check fails,** with the check's name and link. The approval still counts for a fix that only makes the checks pass. When the fix changes what the work does, or needs a decision, the agent asks. It says which it is, and the pull request shows the commits since the approval.
- **Hand the user's own work over to GitHub's merge queue** in a repository that requires it, and wait for the result there.
- **Say what it's waiting for,** on the item and its session. A check that never reports, or a review nobody gives, waits visibly and doesn't time out into a merge.

### Someone else's pull request

It's a review item, and it keeps today's rules, which differ from those for the user's own work:

- **On a GitHub Project,** the pull request has its own card, and stays In Review while fixes are made.
- **Merging it** goes through the same waiting and the same turn, but only for the contributor's commit that was reviewed, against the target's commit it was reviewed with. When the target has moved, it's looked at again and approved anew, as today. The rule that lets the user's own work take in the target doesn't apply. So Piton doesn't hand such a pull request to GitHub's merge queue, which would merge it onto whatever landed before it. In a repository that requires the queue, Piton says so, and the user adds it there.
- **Pushing fixes** to the contributor's branch needs its own yes.
- **Afterwards,** the clone goes back to where it was. The contributor's branch isn't cleaned up.
- **Agent and tool configuration** in the pull request stays held back on disk while it's reviewed.

### Git's login

The daemon's own Git, for clones, fetches, and pushes, uses the login the user's Git has, for any host:

- **SSH:** the user's SSH agent and keys.
- **HTTPS:** the user's own login helper, when Piton knows it: the keychain, `gh`, or Git's `store` and `cache`. Others are refused with a message that says what works instead ("Git logins Piton can use" in `docs/daemon.md`). It runs outside the sandbox, with only the user's and the system's Git configuration, so the keychain stays closed to sandboxed sessions.
- **A scope with its own Git login,** a key or a token, uses only that.

**A login never meets the repository's code.** Hooks and settings in a clone can run programs that agents wrote. So the daemon talks to remotes from a small repository of its own, and moves commits between it and the clone without a login. The clone's hooks and settings don't apply there. The clone's record of the remote's branches is updated too, so pushed work doesn't look unpushed when the clone is deleted. Checking files out still runs in the clone's sandbox with the user's hooks, as today. A hook the project wants before a push runs first, in the clone, in the sandbox, without the login. Submodules and large files (Git LFS) go the same way, from the addresses Piton remembers for the project. Where there's none it can use, Piton refuses and says what to do. How it works is in `docs/design.md`, "The project's depot".

**An agent's own Git:**

- **SSH:** in the default scope as today, with the user's whole SSH agent. A scope that doesn't use the default logins gets only its own keys, through an agent socket of Piton's that offers no others, or none until #1089 has built that.
- **HTTPS:** the user chooses whether it gets the host's login: behind fnox as a placeholder (#1076), or as it is, which the agent can then read.
- **Without either,** only the daemon pushes and fetches.
- **Signed commits** use what the user's Git signs with, and a sandboxed session asks to reach it, as today.

Tried with a made-up login: Git used one handed to it for its host only. Pushed from a clone, the clone's hooks could read the login. Pushed from the daemon's own repository, nothing of the clone could. The real keychain wasn't tried.

## How agents reach work

**Tools.** One small set, the same for every project: find, read, create, and change items, comment, set what blocks one, move its stage, submit, and ship. They answer from Piton at once. The steps that made agents read, write, and repair a tracker go, along with the approvals for them.

**Documents are files while an agent works.** They stay where work files are today: in the source's `.piton/.local/`, which every worker's clone links to. So all sessions of a project on one machine see the same files, an Epic's chat can read its Tasks' plans, deleting a clone deletes none of them, and the sandbox's rules stay as they are. In it:

- **`work/P-12/`** has the item's documents and other files, such as designs in HTML and images. Agents write them there, and the daemon saves the last version and every one it sees in between, so they show on the item's page and reach other machines. A second attempt has its own folder inside, `attempt-2/`. A file over 20 MB isn't saved to the host, and Piton says so.
- **`work/P-12/scratch/`** has experiments. Piton doesn't save them. They stay on that machine until the user removes them, which Piton offers for finished items, with the size.

**On a runner,** the project has a source of its own, and the clones there link to that one. The runner's daemon keeps its files and the host's the same.

**Private files stay out of Git.** Before the daemon writes any of this on a machine, it checks what today's steps check: `.piton/.local/` is ignored there, nothing of it is tracked or staged, and the clone's link leads to the source. The same goes for the user's local settings, `.piton/*.local.*`, which can hold private values. On a runner's fresh copy, and when work on an item starts in a project that never ran setup, it adds the ignore rule to the repository's own exclude file, never to a committed one. A worker from before gets its link then too. If the check fails, the files stay in Piton, and the session says why.

The daemon keeps a document's last version, and every one it sees in between, as revisions, and only the newest version of other files. Since agents use their own file tools, it looks right after a change, and a version overwritten before that isn't kept. Each attempt has its own files, so two designs of the same name don't replace each other. When a file changed in two places, both versions are kept, the second under a name that says where it's from. Agents keep using their usual file tools. If the user edits the same document in the app, the changes merge like synced text, from the revision that machine's file was given. When lines clash, both versions are kept until the user chooses, on a private item too.

**Permissions** apply to the tools as to any other. Changing a shared item reaches the tracker, so a project can ask first. The conversion lists the user's rules about today's tracker tools, which would match nothing afterwards.

**A Task list stays agreed,** an Epic's and that of a Task with subtasks. Until the user accepts it, it's text in the plan, as today, and acceptance is for exactly the list that was reviewed. Accepting makes the items, and from then on they are the list, so titles aren't kept twice. What was accepted is kept beside them: titles, kinds, blockers, order, cancellations, and the branch relation.

- **An agent's change to any of that,** in the plan or through the tools, is a proposal. It needs the plan's review and the user's acceptance again, as today. Labels no longer do (#413).
- **The user's own change** in the app is accepted by that.
- **A change on the tracker** by the user is too. By anyone else, it's shown to the user before any Task starts because of it.

The items keep the plan's order, apart from the user's order on the board.

**Who wrote it stays known.** Text an agent wrote carries the harness and model it was written with, also in a private comment that's shared weeks later. The daemon signs it as today when it publishes it. The user's own words, also when an agent passes them on, aren't signed.

**A working agent hears of changes.** When the text of its item changes, by the user, the tracker, or another session, it's told, and brings its plan in line. Today it only looks when it resumes.

**On a runner,** an agent talks to its own daemon, which answers what's local and passes the rest to the host:

| Answered on the runner | Passed to the host |
| --- | --- |
| commands, the sandbox, file writes, processes, the browser, project apps | items, documents and other work files, messages, chats, starts, shipping, previews |

Questions for the user always go to the host.

## How the apps reach work

The apps keep one connection to the host and the protocol they have, with new requests for boards, items, documents, and conflicts. The host sends a board once, then only its changes. The session list, which is sent whole for every change today, goes the same way.

On the converted data, with 633 items, a board query took 2 ms and a search 0.2 ms.

The apps still hold no logic. What's in the inbox, what an item is called, and what a conflict offers are decided by the host.

## Subagents and reviewers

An agent can hand work to another agent in two ways:

- **A subagent** works for one session, on the same machine, in the same folder and scope, with the logins the project resolves to. The user sees it inside its session, not in the sidebar. It ends with its answer.
- **A session** an agent starts, such as an Epic's Task, is work of its own, with its own chat and usually its own worker.

A subagent records what it's for, its model and thinking level, its state, and its conversation when that's kept. A reviewer is one kind. Another kind needs no new table.

**Several reviewers:** a saved reviewer choice becomes a list, wherever it's kept: with a session, a chat, and a new session's draft. In configuration files, `reviewer` takes one name, as now, or a list, so nobody has to change theirs. Until several can run (#39), a list names exactly one, and a longer one is refused where it's set.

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
- **It nests by folder:** a scope inside another's folder is inside that scope. Nothing else says so, so it can't go in circles.
- **In a project, only `config.local.toml` counts.** `[scope]` in a repository's committed file is ignored with a warning, even in a trusted repository. A cloned repository can't choose logins or runners.
- **Everything else is in the default scope,** which the user never sees unless they add another.
- **A project's clones, and its folders on runners,** are in the project's scope, wherever they are.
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

- **Its own model logins:** its own directory, with none of the parent's.
- **Only its own MCP browser login:** its own directory, whose `auth.json` links to the parent's. In a test with fake logins, 40 writes from both sides at once lost nothing. The sandbox never follows a link in a place it opens, so it has to open the parent's file by itself, and that pi can then renew the parent's login.
- **Only its own token:** the token is in the session's environment, and the directory is the parent's or the default one, when the scope uses their logins and that directory holds no login the scope replaced. pi, its extensions, and its MCP servers can read every login in the directory, so a replaced one there would still be within reach. Then the scope gets its own directory, linked as above where it can be. A scope that doesn't use the default logins and has no directory from a parent gets its own, empty one.
- **Claude Code:** its login is in Claude's own folder, so the scope gets one of those.

**One case isn't solved:** a scope with its own browser login for one service that inherits a browser login of the same kind for another. pi keeps all model logins in one file, and all MCP browser logins in another, so linking either would share too much. Keys and tokens can still be inherited, through the environment. For browser logins, #1089 first tries to have pi ask Piton for the parent's token, which pi's configuration may allow. Until that works, the user signs in to the inherited service again for the scope, and Piton says so. Nothing is shared that the scope replaced.

Piton always names the directory when it starts pi. Left out, pi would use its default one, with the user's personal logins.

pi's settings and extensions are shared with the parent unless the user separates them.

### Only the chosen logins

A login shell or a tool such as mise can hold a personal token, and today a session gets all of them. So one place in the daemon decides each project's logins, for every use: starting pi, preparing its environment, syncing, and runners.

- **What wasn't chosen is removed** from the environment before anything of the project runs: the known variables of model providers, trackers, and forges, and pi's and Claude's folders.
- **The daemon's logins and a session's are two lists,** in every scope. A token the user gives only to the daemon is taken out of sessions, also when it came from the shell. Each list inherits on its own, so the daemon can have a GitHub token that merges and sessions one that only reads.
- **What the user's own files set** for a scope or project counts as that scope's account. What a repository's committed files set doesn't, by the check that already guards pi's directory.
- **A missing login stops** what needs it, and says which one. Nothing falls back by itself.
- **The default scope** keeps today's behavior for the rest: sessions get the whole environment, until the user chooses otherwise.

### Access between projects

Whether agents can read other projects' conversations and plans, and message their agents, is set in the user's own files:

Reading and messaging are each off, ask, or allow:

- **Inside a scope:** ask by default.
- **Between scopes:** off by default. Both scopes have to turn it on. If either says ask, the user is asked.
- **The defaults are the user's:** set once in the global configuration, they count for every scope that says nothing else, on both sides.
- **A message is never an approval,** from any project.

**What the sandbox does:** a sandboxed session can open only its own project's conversations and plans, on any machine. It can't open those of other projects, in its scope or outside it, or other scopes' logins. Allowed reading goes through Piton's tools, which ask one check in the daemon. Today, a sandboxed agent can open any project's conversation files directly. As with any block, the user can open them for a command or for good, for example to look into a broken session.

- **When projects share one folder for conversations,** only the session's own files in it are open.
- **On a runner,** the same rules cover the documents and conversations it holds, and it only holds those of its sessions.
- **Code in other scopes** stays readable, as the user chose.
- **A session without the sandbox** (today's `host` runtime, whichever machine it's on) can open any file. There, only the tools hold back.

## Accounts

An account says that a login exists: the service, its name, where the secret is, and whether it works. The secret itself is never in Piton's database.

A token or key comes from any of these, and none of them is required:

- **A link to a secret,** such as `op://Agent/github/credential`. Piton keeps only the link. When the daemon needs the secret, it reads it through the password manager's own program and keeps it in memory only. It isn't read anew for each check: 1Password allows some accounts about 1,000 reads a day, and one check a minute would use more. It's forgotten after some hours without use, when the service refuses it, and by Refresh Credentials.
- **A link that Piton never resolves,** for users who want that: the daemon's requests go through fnox's proxy, as sessions' do today, and fnox puts the secret in. Piton only ever has a placeholder.
- **A command** that prints it, such as `gh auth token` or `pass show github`.
- **An environment variable,** from the shell, mise, or anything else.
- **fnox,** for users who have it.
- **Typed into Piton,** which puts it in the Mac's keychain, or into fnox.

Piton tries a new one at once, and says when it can't be read or the service refuses it. Links and commands are taken only from the user's own files and the app, never from a repository. A program that asks for approval on the Mac each time, as 1Password's app does, can't answer while the user is away, and Piton says that too.

**What agents get** is a separate choice. The daemon uses accounts for syncing, Git, and shipping, so an agent needs no tracker or forge login for its work. For its own tools, such as an MCP server or `gh`, the user gives a session the token, or with fnox only a placeholder. Without fnox, a token an agent is given can be read by it.

- **Model providers** sign in through pi's own code. Run without a terminal, it offered links, device codes, and pasted codes for 8 of its 10 browser logins. The other two weren't reached: one needs an installation ID, and one had no connection.
- **From another device:** use a device code or a pasted code where the provider has one. Otherwise the app can catch the browser's return, if the login offers that.
- **Claude Code** signs in through `claude`'s own login. Run without a terminal, it printed its link and waited for the code, which the app can show and take. Signing in was not completed. A long-lived token from `claude setup-token`, an API key, or a cloud provider's settings work instead.
- **The tracker and the forge** use the account of the project's scope. Today the daemon finds its token through the MCP server's configuration. That link goes, and MCP is only for agents.
- **On a runner,** the same screen signs in there. Browser logins are never copied. The user can choose to send a key or a long-lived token.

This changes the rule that Piton never touches pi's agent directory. It becomes: Piton changes logins there only through pi's own code and at the user's request, and manages only the directories it made.

## Runners

- **A runner runs the same `piton`,** with a small database for what it hasn't sent yet. It connects to the host, and the user approves it there once.
- **Conversations:** the runner sends each new part of the file. pi sometimes rewrites a whole file, so each part comes with a check of what came before, and a mismatch sends the file again.
- **When the host is away,** the session goes on until it needs the host. What it did is sent later, in order.
- **Commits without a forge** travel over the same connection as Git bundles, in both directions.
- **A folder with work the host doesn't have** isn't deleted. That goes for commits, documents, and other work files.
- **Setting one up** works in two ways: from the host over SSH, or on the runner itself, by installing Piton there and entering the host's address. Neither needs the other.
- **The connection** goes over Tailscale, or over SSH for users without it.
- **Where a session runs:** the host, unless the project or the user picks a runner that the scope allows. A scope inherits its parent's runners or has its own list, and an empty list means only the host.
- **What a runner may ask for:** only what belongs to a session it was given: that session, its project's items it may use, and their documents and files. The host checks each request against the session, the machine, and the scope's rules as they are now. When a project's scope stops allowing the runner, its sessions there are stopped, and their work is brought back first.
- **Linux:** a machine says which system it is, and a project can require macOS. The sandbox, the service, and the keychain need a Linux counterpart before one can join.

## History

Recorded from the start:

- **Usage, for each run, model, and thinking level in it:** the session, item, attempt, stage, machine, account name, model, thinking level, tokens, cost, times, and whether it was the main agent or which subagent. What pi names no model for, such as what a tool used by itself, is there without one.
- **Stages:** each change, when, and whether the user, an agent, or the tracker made it.

Neither holds any message text.

## Backups

Today, a plan is also a file and a comment on the tracker. With this design, a private item is only in the host's database. So the daemon keeps copies of the database and the kept files: one a day for a week, and one a week for a month, in a folder the user can choose, such as one that's synced or on another disk. Wherever it is, sandboxed sessions can't open it, as they can't open the state folder. Otherwise a personal session could read the work scope's plans there. `piton state export` and `import` take the kept files along, which they leave out today.

**On a new Mac without a copy,** connecting the tracker brings the shared items back. Plans that Piton published there become documents again, by their marks, as an Epic can be restored today.

**Two copies must not both run.** A copy of the database would resume the same sessions, send the same messages, delete real clones, and sync the same issues. An app keeps unsent messages by chat and session number, so a number given once must never come to mean another chat. After an import or a restored backup, new numbers start far above any the lost copy could have given. So an import asks that the old host is retired, and a copy opened for a rehearsal starts with all of that off. That's why the dev instance never uses the real database, and it still doesn't.

## What stays, changes, and goes

**Stays:** the daemon that owns every pi, the sandbox and its questions, permissions, chats and their memory, messages, gates, reviews, notifications, previews, project apps, the merge queue's turns, and configuration files.

**Changes:**

- Projects, workers, and work are found by their numbers instead of their paths.
- `relations` becomes the work model, and its tracker items become copies.
- `tracker` grows from reading lists to syncing.
- A clone can still be made for an item before any work starts there, and then takes no other work.
- A session's place becomes a project folder, and its pi file a conversation.
- Workflow skills keep the lifecycle and lose the tracker steps.

**What a user will notice as different:**

- The daemon pushes, opens pull requests, and merges. Agents did, through Git and MCP.
- Rules that ask before a push, a merge, or a tracker's tools have to be set for the new tools.
- A sandboxed agent can't open other projects' conversations and plans. Today it can.
- The daemon signs in to the tracker, the forge, and Git with the logins of the project's scope. Today it takes the tracker's from the MCP server's configuration. What sessions get is a separate choice.
- An agent's comment waits for Share, unless the user lets agents post in that project. Today only an instruction makes them ask first.
- "Ship it" waits for checks and reviews. Today, a merge that isn't allowed yet fails.
- Changes to a shared item reach the tracker by themselves, and others' come in. A private item stays in Piton.
- Work files are in `work/P-12/` instead of `tasks/` and `epics/`.
- Labels of an agreed Task can change without a new review.
- Settings for what comes in from a tracker, and what's shared, are new questions when connecting one.

**Goes:**

- The workflow tools that prepare, record, and recover tracker writes. `integrations` and `init` have 16,900 lines today, though the forge's part stays.
- The old `metadata.json` and `resource-ids.json`. The shared `.piton/.local/` stays, with `work/` in place of `tasks/` and `epics/`, and `pull-requests/` until reviews of others' pull requests have moved to items. Deleting a worker reads that record to name a review's unpublished work.
- The tracker picker's live lists, replaced by the board, inbox, and search.
- Setup's part that builds a tracker's fields and labels, except what sharing needs.

## The one-time conversion

It runs once, for the one existing user, and its code is deleted afterwards. The conversion is part of #1070's last step.

**Before:** no Task is in progress. An Epic that's open between its Tasks is fine: the rehearsal had several, #981 among them.

1. Stop the daemon, and copy the whole state folder aside.
2. Read all issues, comments, and pull requests from GitHub. Reading the 632 issues took 33 seconds.
3. Build the new database as a new file. The old one is only read.
4. Check it, as below: everything GitHub counts is there, down to each comment and label. If a check fails, stop: nothing has changed yet.
5. Put the new file in place, and start the new Piton in its trial.

**The trial** lasts until the user says they're keeping it. Until then, nothing is removed for good: a deleted session's conversation, a deleted item's text, and a deleted preview are set aside instead.

**In the trial,** the new Piton is the only one running, on the real data, and syncs.

**The way back,** during the trial: one command stops the daemon, sets the new state aside, and puts back the old state folder and what was set aside. The workers' links to the source and the old work folders were never touched. It checks that every file the old database names is there before the old Piton starts. What Git and the tracker have stays there. Sessions of the old database start stopped, and its waiting messages aren't sent, since both went on in the trial. What only the new Piton had is written out as files first: private items, their comments, and changed documents. The new database is kept. In the trial, chats, sessions, and messages get numbers from a far higher range, so the old Piton never gives one of them to something else, and a phone's unsent message can't reach the wrong agent.

**What carries over:** the host's identity, session and chat numbers, conversations, memories, previews, drafts, flags, messages, trust, and devices. So the apps stay connected, and a message waiting in an app still finds its session. Every issue becomes an item, linked, so nothing is created twice. A Task that never had an issue becomes a private item.

**What stays as files:** scratch folders and reviewers' logs, about 5 GB. Only each review's findings are converted. Designs and other files of the work are copied in.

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
- That run read only the first 20 comments of an issue, and so missed 16. Read again in full, all 964 comments, 1,872 labels, 149 subtasks, and 131 blockers match GitHub's own counts.
- The first try missed 249 documents of subtasks and parts. That's why a document and a review can belong to a delivery.
- Older work folders name 149 more merged pull requests that the database never had. The conversion reads each folder's own files for the branch, pull request, and parts, and GitHub for the merge. A part whose pull request is named nowhere is settled by hand first. In this copy that was one, which merged after the copy was made.
- Every review report on disk converts, with the model that wrote it, as a round with one reviewer.
- The last three points, reviewers as a list, and the schema's final form came after the full rehearsal. They were checked on an empty old database with a few made-up rows, the real work folders, and all issues. **The full rehearsal has to be repeated in #1070,** with the trial and the way back. A new Piton started on a copy has everything that reaches outside turned off.
- 35 finished Tasks were still open in Piton's old record. They follow GitHub.
- Two sessions were about another repository, which wasn't read. They're kept, with no item. The real conversion reads every connected repository.
- Pull request state changes aren't kept, only their current state. The chats' search index isn't either: it's rebuilt from the conversations.
- Six of the old tables were empty: blockers, failed starts, host answers for project apps, the merge queue, worker deletions, and leftover processes. Host answers and failed starts are copied when there are any. The conversion stops if a merge, a deletion, or a leftover process is still going, and it lists waived blockers to set again by hand.
- **Not rehearsed:** the few work folders of two other projects, and starting a new Piton on the result, since it doesn't exist yet.

### The exception to the migration rule

`AGENTS.md` lets the schema change only through added migrations. #1070 adds this there, and removes it with the conversion's code:

> **One exception, for #1070:** the schema in `docs/next-architecture.sql` replaces `MIGRATIONS` as a new version 1, in a new file. `piton` refuses to open the old database and names the conversion, which is the only code that reads it. From then on, the rule applies as before.

The new database has its own SQLite application ID, so an old and a new file can't be confused by their version numbers.

## How it has to be built

This is a large change to a system whose behavior mostly has reasons. While this design was written, comparing it with today's rules found more than 30 mistakes, some of them serious: work lost, a login leaked, a canceled Task turned into Done. There are surely more. So this document says where to go, and proves nothing about a change.

- **Small Tasks,** each with one concern.
- **Every Task lists its differences from today:** what happens now and why, what will happen and why that's better, and how it was checked that nothing breaks.
- **Security work is its own Task.** It's tested by attacking it for real, and nothing is left open without the user's decision.
- **When the code and this document disagree,** stop and ask.

The binding rules are in `.piton/POLICIES.md`, which every agent and reviewer gets.

## What each Epic builds

**1. Local-first work (#1070)**, on one umbrella branch, so the old and the new never run side by side:

1. the new schema and the daemon on it;
2. items, documents, and the agents' tools, with the workflows moved over and the old steps deleted;
3. the board, inbox, search, and item page;
4. GitHub sync, then Linear;
5. shipping: waiting for checks and reviews, merge methods, Git's login, and without a forge;
6. the conversion.

Usage and stage history start here. Scopes exist here only as the default one.

**2. Scopes and accounts (#1089, #819)**, straight to `main` in steps. Scopes go first, since the user needs them soon: defining them, inheriting logins that already exist on the Mac, the filter in the apps, the sandbox, and access between projects (#749). Then the accounts screen, signing in, tokens, and onboarding.

**3. Runners (#1090)**, after both: pairing, running a session elsewhere, copying conversations and commits, choosing a machine, then setup over SSH, which needs the standalone install (#403).

**The last Epic to finish** closes this: what's still only here moves to `docs/design.md`, and this document, its schema file, and the temporary rules in `.piton/POLICIES.md` are removed.

**How early scopes can ship:** they could come before #1070, on today's schema, with only their storage redone. The user chose to have them with accounts. If they're needed sooner, step 2 can go first without changing this design.

Meanwhile, part of it works today: a folder can already have its own pi directory, tokens, and session limit through mise and Piton's configuration files.

## Logged features

None of these changes an identity or an owner:

- **Change trackers (#35):** nothing to add. A new connection, and the old one kept.
- **One Task resolving several issues (#198):** adds a table that links a delivery to the other items it resolves.
- **Stacked pull requests (#446):** adds a column for the delivery that one is based on.
- **Restore a deleted worker (#493):** nothing to add. The clone's row gets its folder back.
- **Start work from other apps (#515):** nothing to add. A linked issue names its item, and a tracker its projects. When several share it, the user chooses.
- **Parked messages (#653):** adds a table under the session.
- **Search by meaning (#740):** adds an index outside this database, over documents, comments, and conversations.
- **Messages to other projects (#749):** nothing to add. Messages already name agents by the host's numbers.
- **Archive (#768):** nothing to add. Sessions, their folders' rows, and their work are all kept.
- **What waits for the user (#867):** adds a table of what's waiting, for a session and item.
- **Parts that never finish (#948):** nothing to add. The item stays In Progress, and deleting its worker can say so.
- **Agents' flags (#974):** nothing to add. A flag already says who set it.
- **Review Panel (#981):** previews already belong to the item. Project apps belong to a project folder.
- **Walkthroughs (#996):** adds steps under a preview.
- **Merging branches together (#1054):** nothing to add. One merge can have several deliveries.
- **Questions and answers in history (#1058):** adds a table under the session.
- **Elevated credentials for one command (#1077):** nothing to add. The sets are the user's configuration.

Three ideas have room and no tables: **releases** group merges, **reports** of where work came from link to items, and a project's **decisions and lessons** link to their item.

## Open issues

**Resolved by #1070:**

- #9 and #18: agents no longer depend on GitHub's automations, and the daemon tells an automation from a person, by the rule above. That includes Canceled being turned into Done, which #18 lists.
- #345, #647, #655, #665, #684, #687, and #695: they're about the inputs and replies of steps that go. The new tools mustn't repeat those mistakes.
- #413: labels are stored once.
- #667: adding an existing item to an Epic is one change in Piton, once the user accepted it.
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
- **An item with subtasks has one attempt at a time,** so its subtasks never belong to only one of several.
- **What comes in and what's shared are per project,** because a team's tracker isn't the user's list.
- **Text conflicts ask, and for small fields the newer change wins.** Where Piton can't know which is newer, it asks too.
- **Reading or messaging another scope needs both to allow it,** because information leaves one and arrives in the other.
- **Code in other scopes stays readable** in the sandbox.
- **Proposed: numbers instead of random IDs.** Only the host creates rows, and today's session numbers stay valid.
- **The order is synced only where the project mirrors its tracker,** because a team's board has its own.
- **An agent's comment starts private.**
- **A second sign-in is accepted** for a scope that mixes browser logins, and so is the small risk of an overwritten text on Linear.
- **A review of someone's pull request is an item,** so it has a place on the board and in the inbox.

## Left to the Epics

- Screens, and the exact tools and requests.
- Hiding a token from agents without fnox.
- Mixing an inherited browser login with a scope's own, for two model providers.
- The names of the configuration tables for trackers and forges, since syncing no longer belongs to the workflows. What comes in, and what's shared, counts only from the user's own files, so a cloned repository can't publish private items.
- Continuing an older conversation after its project moved to a scope with another pi directory.
- Whether the Assistant, which belongs to no project, follows the default scope's access or its own.
- A runner on a Mac that nobody is logged in to.
