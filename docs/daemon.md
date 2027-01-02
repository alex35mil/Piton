# Daemon and CLI

## Running it

```sh
mise run cli:build
cli/target/debug/piton daemon                # foreground; ctrl-c stops every pi
cli/target/debug/piton start ~/Projects/foo --prompt "later" --sandbox --draft  # a draft the apps show, in the sandbox
cli/target/debug/piton start ~/Projects/foo --host --prompt "hello"   # started at once: title, launch, prompt
cli/target/debug/piton start ~/Projects/foo --new-worker --title "Fix login" --prompt "hello"  # in a new worker
cli/target/debug/piton start ~/Projects/foo.workers/fix-login --prompt "hi"  # in that existing worker
cli/target/debug/piton ls                    # live pis
cli/target/debug/piton stop --session <pi session id | session file | piton key>
cli/target/debug/piton trust status ~/Projects/foo  # whether its committed grants apply (Repository trust, below)

mise run cli:install                         # stable binary in ~/.cargo/bin + launchd agent (host only)
piton service status | piton service uninstall
piton --version                                 # package version and the git commit it was built from
piton setup check                               # what this host needs, each step with its fix (--json: the Mac app's)
piton setup apply cli                           # do a step piton can: configuration, cli, or state
tail -f ~/.local/state/piton/logs/daemon/current.log  # bounded daemon log
```

## Sessions

The daemon keeps every session the apps or `piton start` create, in its state database: its steps as they run, a
failed step (retry or discard it), live, and stopped. Starting an Epic's item (or a parent Task's) goes to that
parent's chat instead of a session of its own: `piton start` prints the chat, and the apps open it. When a Task's
accepted plan lists subtasks, its session moves into its own chat, and its pi restarts once it's idle. Until a session is created, a prompt written in the apps
(or saved with `--draft`) is a draft, which every client shows; so is each prompt box's unsent text (a live session's composer), kept while it has text. Stopping a session stops its pi; the session
stays listed and resumes from the apps. Restarting the daemon ends every pi, and the daemon resumes the sessions that
were live when it starts again. That includes restarting the Mac or logging out: the sessions that were running come
back at the next login. A project's history in the apps also lists pi's own session files there that Piton
never recorded.

Deleting a worker, from any client, archives its sessions: they leave the list, and their conversations stay in the
project's history (they can't resume without the worker). The apps can delete a session for good, with its pi session
file, and can delete a worker with the sessions its confirmation lists. A conversation's file stays while another session or chat
is on it too.

**Before you delete a worker:** let its agent finish or stop it, save your files, and commit and push what you want to keep. Copy a
prompt you typed in an Epic's or parent Task's chat and didn't send: the chat moves to History, which doesn't show it. Let Piton delete
the worker instead of removing its folder yourself: Piton looks for work first, and puts the conversations away.

**Before a worker is deleted, you're shown what would be lost:** changed and new files, commits and stashes that only the worker
has, work like that in its submodules and linked worktrees, and prompts you typed but never sent. Three things aren't shown, so look
yourself when they matter to you:

- files Git ignores, and files you told Git not to look at (`skip-worktree`, `assume-unchanged`). In a new folder, or a submodule with
  changes, they aren't named either, but Piton asks again when one is added or changes there, such as build output;
- commits you left behind, such as amended ones or a dropped stash, which only Git's log of old states still has;
- messages still waiting in a session's queue, which are deleted with its worker: look at the queue first.

A repository you cloned by hand inside a worker, or inside a linked worktree there, is best pushed first: not everything in it is listed.

A worker with an unfinished review of a pull request (`/pr`) shows the pull request's files as uncommitted changes, also when you
changed nothing. Once the review is finished or restored, they're gone from the list.

**Your yes is for what you were shown.** When something else is in the worker by then, such as a new file, a new commit, or more
changes in a listed file, nothing is deleted and you're asked again. While an agent is still working in the worker, its further
changes to the files you were shown go too; the question says so. `piton worker delete --force` deletes whatever is there. A
file saved right before the worker goes may be missed, so save first.

**A deletion is refused, or fails, when Piton can't tell that it would delete what you meant.** The message says why:

- *"is another folder now"*, or *"isn't at … any more"*: the worker's folder was moved or replaced. Keep Worker takes the
  deletion back. To delete a folder you moved, remove it yourself. The conversations stay.
- *"there's work in it that you weren't shown"*: it appeared after you said yes. The worker's sessions are stopped, and you can
  resume them. Retry shows you what's there now.
- *"runs in …, but isn't this worker's"*: you removed the worker's folder by hand and made it again, and a session of the first one
  still runs. Stop that session, then retry.
- *"is still running and can't be ended"*: a process that a session started won't stop, and may still write there. End it, with
  `sudo` if it runs as another user, then retry.
- *"can't save"*: Piton couldn't write its database, for example because the disk is full. Make room, then retry.

The apps don't wait for a worker's deletion: its sessions show "Deleting" until the clone's files are gone, and a restart
of the daemon goes on with it. When it fails, the worker is as it was, with its sessions stopped: a notification opens the
session, which shows why. Keep Worker leaves everything there, and you can resume the sessions. Retry shows you again what would be
lost. With a parent's worker, its children's workers go first, and the ones that went before the failure are gone: the message names
them, and the ones that were kept. After a restart of Piton in between, it only says that some are gone.

When only some files couldn't be removed, the sessions show "Files not removed": the worker can't be kept any more, and Retry removes
what's left. See "Sessions" in [design.md](design.md).

Every live session, idle ones included, keeps a few files open in the daemon, so it raises its own limit of open files when it
starts, whether launchd, a terminal, or the dev instance started it; there's nothing to set. Its log says how many it has room
for (`open files: room for 10240; what the daemon starts keeps 256`). Sessions, commands, and your project's apps keep the limit the daemon
was started with. When it still runs out, a message says that Piton has too many files open: try again in a moment, or stop
some sessions.

## Workers

A worker is an agent together with its clone: a copy-on-write copy of your checkout that it works in, so many work on one
project at once without touching your files. See "Workers" in [design.md](design.md). `piton worker create` makes a
worker's clone, for a session you start there yourself; starting a session in a new worker makes it for you.

```sh
piton worker create "Fix login" --item-id KID-5   # from the current checkout: ../<repo>.workers/fix-login
piton worker create "Fix login" --source ~/p/app  # from another checkout (or any of its workers)
piton worker ls [--source <checkout>]
piton worker info [<path>]                         # the worker whose clone contains a path; works without the daemon
piton worker delete ../<repo>.workers/fix-login [--force] [--with-children]  # a parent's: its children's workers too
piton worker delete <path> --force --seen <seen>   # for scripts: only if it's still what an earlier refusal (--json) showed
```

Each repository's workers have their clones in one folder beside it, `<repo>.workers/`, created with the first worker and
removed with the last. Clones stay inside the repository's parent folders, so mise, fnox, and `AGENTS.md` files there apply in
workers as in the repository.

A clone's folder is the worker's name as a slug: letters transliterated to ASCII (`Ünïcödé` → `unicode`, `Привет` →
`privet`), lowercased, every other run of characters one `-`, cut at a word boundary to 48 characters. A name with
nothing left (only emoji) is refused.

`--item-id` records the stable ID of the work item (a tracker issue or Project, an incoming pull request) the worker is
for, in the worker's row in the state database, with its base branch. `piton worker info` reads that row without the
daemon. A worker made before the daemon kept rows has no item and the default branch as its base.

An agent in a session can list and delete its own project's workers too, through the `list_workers` and `delete_worker`
tools (the pi package's `workers` extension). Piton asks you in the session first, unless `[sessions.permissions]
delete_worker` answers ("Agents start sessions" below); listing never asks. It gets a new worker only by starting a
session in one. Deleting a worker with uncommitted or unpushed
work, or with sessions you flagged ("Flags" below), asks again every time, showing them. A session may delete the worker it runs in; it ends with it.

Per-project settings live in `.piton/config.toml` in the source checkout (read only from there, never from a worker):
`[workers.clone]` says how clones are made, `[workers.permissions]` decides what Piton does for workers without
asking, and `[sandbox]` adds grants for sandboxed pis (see "Sandbox" below).

```toml
[workers.clone]
skipped_paths = ["apps/.build/index-build"]  # not copied into a new worker's clone

[workers.permissions]
update_protected_files = "ask"   # ask, allow, or deny: a new worker's .pi/ differing from yours, or a source update
                                 # changing .piton/ or .pi/, whoever started it
```

Each key can go in any level's `config.toml` or `config.local.toml`; the nearest that sets it wins. A repository's
committed `"allow"` counts only once you trust the repository.

**Your local settings stay out of Git.** Before Piton writes a project's `config.local.toml` or another `.piton/*.local.*` file
(a saved "Always allow", `piton config set --local`, a change you approve), it makes sure that Git ignores it. If no rule does,
it adds `/.piton/*.local.*` to the repository's `.git/info/exclude`, which no commit has, and tells you. If the file is in
Git, or a line of the repository's brings it back, nothing is written, and Piton says what to change. New workers get no copy of
these files; Piton reads the source's.

**Your items' work files.** When work on an item of Piton's own runs, its plans, notes, results, and designs are files in the project's
`.piton/.local/work/P-12/`, where `P-12` is the item's number. Agents write them there, you can too, and Piton saves them. A second
attempt at the item has its own folder inside, `attempt-2/`. Nothing starts work on such items yet.

- **Recommended:** keep the project on your Mac's own disk, `.piton` and `.piton/.local` ordinary folders, and anything private outside
  them. Then there's nothing to set up, and every session of the project can read what's in there.
- **Markdown files (`.md`) are documents.** Piton keeps the last version, and every one it sees in between: it looks a tenth of a second after
  a change, and again while changes go on. A version that's overwritten before that isn't kept.
- **Of any other file, Piton keeps the newest version.**
- **When you and an agent change one document,** the changes are put together line by line. If both changed the same lines, the document
  shows the version that was saved first, the other is kept too, and the agent's file stays as it is until you choose.
- **A file that's deleted stays in Piton.** When the whole folder is gone or emptied, for example after `git clean -fdx`, Piton writes its
  files again the next time work on the item starts.
- **Not saved:** `scratch/`, which is for experiments, and files or folders whose names start with a dot. Piton never removes them by itself. Only
  `scratch/` can be removed from an app, as described below.
- **Also not saved, with the reason in the daemon's log:** a file over 20 MB, what's past 1,000 files or 200 MB in one folder, a link, a file
  with a second name (a hard link), and a `.md` file that isn't text. Split a large file, or keep it elsewhere.
- **Only on a disk with Apple's file system (APFS),** which every Mac's own disk has. On an external disk with another one, or on a network folder,
  nothing is saved. Move the project to your Mac's disk.
- **Some `"deny"` lines in `[sandbox.filesystem]` stop the saving for a project:** one for its `.piton/.local` or something in it, and any
  whose path goes through a link or has `..` in it, wherever that leads. Write the real folder there instead. The message names the line and
  what to write.

**Removing scratch files.** Once an item is Done or Canceled, Piton can remove its `scratch/`. It says how many files there are and how big they
are, and removes them only when you confirm. The item's page in the apps will offer it; no screen has it yet.

- **There's no copy.** What's removed is gone. Reviewers' logs are in `scratch/` too. Plans, results, designs, and the reviews themselves stay.
- **Not while a session still runs for the item,** also an idle one. Stop it first. Sessions of other items aren't asked about: if one still
  needs files there, move them first.
- **Only the folder you saw is removed.** When it's another one by then, or the number of files or their size is different, nothing goes, and you
  look again. A change that leaves both the same isn't noticed.
- **Links in it are removed as links.** What they lead to stays. If `scratch` is a link itself, Piton leaves it alone.
- **If it stops halfway,** for example at a locked file or when the daemon ends, the rest is in `.removed-scratch` beside it. Piton says so and
  offers that first the next time.
- **It needs what saving needs:** a disk with Apple's file system, and no `"deny"` line in the project's `.piton/.local`. Folders more than 100
  deep aren't removed. In each of these cases, remove the folder yourself.

**Git must ignore that folder.** Project setup makes sure it does. In a project that never ran setup, Piton adds the line `/.piton/.local` to
the repository's `.git/info/exclude` when work on an item starts there, and tells you once. No commit has that file. In a worker made before,
it adds the same line, and the link to the project's work files, unless something else is in the link's place: then the work isn't
opened there, and nothing is changed. Nothing is added when Git ignores the folder already, when the line wouldn't help, or when something in
the folder is in Git.

- **To undo it,** first move `.piton/.local` out of the checkout, since a commit could take it otherwise. Then remove the line `/.piton/.local` from
  `.git/info/exclude`. Piton adds it again when work on an item starts there.
- **To have it for everyone in the project,** put the line in `.gitignore` instead. Then Piton adds nothing.

**Limits with work files and local settings.** Work files are what's in `.piton/.local/`; local settings are `.piton/*.local.*`.
Piton refuses these cases before it changes anything, and the message names the file:

- **A new worker, while a local settings file is a link to a file inside your checkout.** No worker is made. Move that file to the
  link's place, or out of the checkout, and create the worker again. Links to files outside the checkout, such as your dotfiles,
  work.
- **Saving a work file together with the `.gitignore` line it needs.** Nothing is saved. Save the `.gitignore` first, by itself,
  and then the file. Project setup isn't affected.
- **Saving a `.gitignore` among the work files.** It isn't saved. Put the line in the checkout's own `.gitignore`, or change the file
  yourself.
- **Saving work files or local settings together with other changes to an ignore file.** Only new lines at the end of the
  checkout's own `.gitignore` that ignore more can come with them. Save any other change first, by itself.
- **A new file, while Git still has a file from the same folder that you deleted,** and one of the two names has letters that aren't
  English. It isn't saved. Commit the deletion, or restore the deleted file, and try again.
- **A broken or unusual Git folder in the project's folder or in one above it,** such as your home folder. Nothing is saved in the
  projects below it. The message names that folder: repair it, or move it elsewhere. If it belongs to another user of your Mac, Git
  doesn't let Piton read it: move your project out of that folder, or ask them to move theirs.
- **A worktree kept in or beside its bare repository, when it's named like a folder in the repository,** such as the worktree `docs`
  when your files have a folder `docs/`. Nothing is saved there. Add the line from the message to the bare repository's
  `info/exclude` (`/docs/.piton/*.local.*` for local settings, `/docs/.piton/.local` for work files), or give the worktree another name.
- **A sparse checkout, in two cases.** Nothing is saved when it leaves out a `.gitignore` with a line that brings these files back (one
  that starts with `!`), or when it leaves out a file from the same folder and one of the two names has letters that aren't English.
  Run `git sparse-checkout disable`. In the first case, also add the line from the message to that `.gitignore`.
  The same goes for a file you told Git to skip (`git update-index --skip-worktree`): the message says how to bring back that one.
- **Work files, when your `.gitignore` ignores everything but some kinds of files** (`*`, `!*/`, `!*.rs`). They aren't saved, since a work
  file of an allowed kind would get into Git. Add the line from the message, which ignores the whole folder.

**If you keep a Git repository somewhere else that covers the folder your project is in,** such as your dotfiles with
`git --git-dir=… --work-tree=…`, add `**/.piton/.local` and `**/.piton/*.local.*` to that repository's own exclude file (`info/exclude`
in its Git folder). Piton doesn't look for such a repository.

**Time limit for the agent's commands.** A bash command of the agent's that runs for 10 minutes is stopped with everything it
started, so one that never ends can't hold its session. Set another limit for every project in the global `config.toml` (or in
Settings › Pi › Bash Tool), or for one project in its `.piton/config.toml`; the nearest wins:

```toml
[tools.bash]
timeout = "10m"                  # or "never"
```

- The agent can give a command its own limit, longer or shorter, and that one counts. When the default limit stops a
  command, the agent is told which limit it was and how to run a longer one.
- It holds for commands run from codemode scripts too, and not for your own `!` commands, which you stop yourself.
- Time a command waits for your approval doesn't count: before it starts, before it runs again after a sandbox block, or
  while Piton holds its connection and asks you about the host.
- It holds in sessions Piton runs. A pi you start yourself keeps pi's own bash, with no default limit.

Creating a worker copies your checkout as it is, on any branch and with uncommitted work, and never changes it. In the
copy, Piton fetches the worker's base branch, checks it out at the remote's commit, deletes the other local branches,
and runs `git clean -fd`; ignored files such as build caches stay. The base is the branch the work starts from: for a
worker made for a workflow item (`--item-id`), Piton finds it in the workflow's records, so an Epic's Task under an
umbrella branch starts there; otherwise it's the default branch. `piton worker create` prints the base and why.

Deleting a worker leaves your checkout as it is. Shipping updates it: once a workflow's pull request merged, Piton
brings the branch it merged into up to the remote in your checkout. It
fast-forwards it when you're on it and clean, moves it when you're on another branch, and creates it when you
don't have it. Uncommitted changes on it, or local commits the remote lacks, leave it as it is, and the session says
so. Only your default branch and the branches Piton's workflow records name as a base are updated; a pull request you
merge yourself on GitHub updates nothing. The
checkout and fast-forward run in the sandbox a session in that checkout gets, with your hooks on, and without your Git
login: a hook that signs in to a remote itself fails there. Of your shell's variables, hooks there get only common ones
that hold no login (`PATH`, `LANG`, `CI`, `HUSKY`); what the project's own mise files set is there as usual. Moving or creating a branch you don't have checked out changes no files.

Piton itself fetches with the login your own Git uses: your SSH agent and keys, or your credential helper (the keychain,
`gh`). It does so outside the sandbox, from a repository of its own in its state folder, so the checkout doesn't
need the login, and the keychain can stay closed to agents. Which logins it can use, and what to do about the others, is
in [Git logins Piton can use](#git-logins-piton-can-use). Besides:

- **Only your global and system Git settings sign in,** `includeIf` for the project's folder included. `core.sshCommand`,
  `credential.*`, and `http.*` in the checkout's own `.git/config` don't.
- **The address is your checkout's own `origin`.** Piton remembers it, and a submodule's or Git LFS's address, the first
  time it sees the project. Later it refuses another one, also when you changed it yourself: an agent's command you
  approved could have. The message shows the old and the new address, and the file to remove when they're yours. A changed
  or new submodule address matters only once Piton would fetch that submodule.
  The first look counts as yours, so check the addresses before you open a project in Piton for the first time, and after
  you add a remote or move the project to another folder:
  `git remote -v`, and the submodules' and Git LFS's where you use them
  (`git config --local --get-regexp 'submodule.*url|lfs.*url'`).
- **Submodules** use the address you initialized them with. When a checkout needs a new commit of a submodule inside
  another, Piton has no address it can trust, and says so. In your checkout, look at where each submodule is fetched from:
  `git submodule foreach --recursive --quiet 'echo "$displaypath $(git remote get-url origin)"'`. Correct a wrong one with
  `git remote set-url origin <address>` in that submodule. When it stays wrong, an `insteadOf` setting rewrites it:
  `git config --show-origin --get-regexp '^url[.]'` there shows where, and it has to go. Once all are right, run
  `git fetch --recurse-submodules=yes` in your checkout, and try again. One that isn't there yet needs `git submodule update --init --recursive` first.
- **Git LFS** files are downloaded the same way. When the project's `.lfsconfig` names another address, confirm it once
  with `git config lfs.url <address>` in your checkout, and remove the file the message names: it has the addresses
  Piton remembered before.

Each project's history is in Piton's state folder a second time; you can delete `git/` there at any time while Piton isn't
running, but then it remembers the addresses anew. When fetching fails, creating a worker
fails naming that; after shipping, your checkout stays as it is and the session says why. The same happens when the
connection keeps failing: Piton drops one that sends nothing for 30 seconds and tries up to three times in all.

Protected files the sandbox can't write need your approval: a new worker's `.pi/` (or fnox files) that would differ
from yours, since pi loads them there, and a source update that changes `.piton/` or `.pi/`. Piton asks before
changing anything, naming the files. Approved, Piton writes exactly those files from the upstream commit itself, and
the rest, with your hooks, still runs in the sandbox, so a hook can't change any other protected file. Declined,
nothing is created, or your checkout stays as it is. For your checkout, the session that shipped asks; for a new worker,
the apps ask, and `piton worker create` refuses (`protected_files_update`) and prints the flag that answers it
(`--approve-protected-files <sha>`). To answer once for all of them, set
`update_protected_files` in `[workers.permissions]`: `"allow"` writes the files without asking; `"deny"` refuses
creating a worker and leaves your checkout as it is after shipping.

**Your own files in `.piton/`** are the work files in `.piton/.local/` and your local settings, `.piton/*.local.*`. When Piton
updates your checkout, the commits that come in don't change them. Your hooks run then too, and can write work files, as in any
session there. They can't write local settings.

- **Recommended:** keep `.piton` and `.piton/.local` ordinary folders, and let Git ignore `.piton/.local/` and `.piton/*.local.*`.
  Project setup checks that Git ignores the folder, and adds the line for local settings once you have some. It doesn't check whether
  the folder is a link.
- **When the remote brings a file with such a name,** or one in the place of `.piton` or `.piton/.local`, Piton leaves your checkout as it is, whatever
  `update_protected_files` says. The session names the first such file. Piton updates again once the remote's
  version no longer differs from yours in any of these names. So if they aren't meant to be in Git, remove them on the remote.
- **To update by hand instead,** first move `.piton/.local` and every `.piton/*.local.*` file out of the checkout. Then run the command the
  session shows. After the update, run `git -C <your checkout> check-ignore <path>` for each file, with its path in the checkout.
  Bring a file back only if that prints the path and nothing is at that path. Otherwise a commit could take it: keep it outside.
- **When your project keeps such a file in Git on purpose,** the same happens each time the remote changes it. Keep nothing private in it.
  Other updates go on.
- **While `.piton/.local` is a link,** Piton doesn't fast-forward your checkout. Make it an ordinary folder, or update by hand as above.
- **Piton looks only at these names in the checkout's own `.piton/`.** Keep other private files out of the checkout, such as one that a local
  settings file links to. For a project inside this one, or a name in letters that only some disks take for the same,
  keep a copy of the private files elsewhere. For another Git repository that covers the project's folder, see
  "Limits with work files and local settings" above.

Outside the sandbox, Piton's own Git runs the filters your settings name, such as Git LFS, and no filter only the
repository's `.git/config` names (except Git LFS's own). A touched file under one, such as git-crypt's, can show as
changed until you run `git status` there. In a partial clone, Piton's reads download nothing by themselves: when a diff
is missing, run `git diff origin/<base>` in the checkout.

Creating workers and updating your checkout run one at a time for each repository, whoever asks: a second one there waits
for the first. A deletion waits for neither. A deleted worker's folder is moved to `<repo>.workers/.deleted/` first and its
files removed from there, which can take half a minute; `piton worker delete` returns once it's moved. Until the files
are gone, no new worker gets that name. What can't be removed is listed by `piton worker ls` with why;
`piton worker delete` on the same path tries again, and so does the daemon when it next starts.

### Git logins Piton can use

Piton signs in to your remotes itself, and uses only logins it knows. Anything else is refused with a message that says
which setting it is, where it is, and what to do.

**Recommended.** In a new worker's checkout and a source update, the project's code (hooks, filters, mise) runs in the sandbox,
and Piton closes these logins to it:

- **Over HTTPS:** keep the login in the macOS keychain, with Git's `osxkeychain` or with `gh auth login`.
- **Over SSH:** keep the key in an SSH agent, or as a file in `~/.ssh`. Piton closes the agent `$SSH_AUTH_SOCK` names, and the
  one your `ssh` uses for the project. Don't open `~/.ssh`, or the socket of another agent, in your `[sandbox]` settings.

Git's and `gh`'s usual login files are closed there too, and so are the files of the login Piton uses for the project.

**Not protected by Piton:**

- **Login files anywhere else,** such as a key in `~/keys`, also when your settings name them for another project. By default,
  the sandbox can read most of your home folder. Move them to one of the places above, or close them with a `"deny"` entry.
- **A login written into your Git settings,** or into a command there. Use a credential helper, which keeps it elsewhere.

This is about what Piton runs in a checkout itself. In a session, agents can't read the keychain or the keys in `~/.ssh` by
default. They can read login files kept elsewhere, unless you close them, and they can use a loaded SSH agent, for example to
push: see [Sandbox](#sandbox).

**These work:**

- **Over HTTPS:** the macOS keychain (`osxkeychain`), GitHub's `gh` after `gh auth login`, and Git's own `store` and
  `cache`. Settings for one server or one path, and several accounts on a server, work as in Git. So does a client
  certificate (`http.sslCert`, `http.sslKey`).
- **Over SSH:** a key in an SSH agent, macOS's or another, and a key file without a passphrase.
- **Your `~/.ssh/config`,** with `Include`, `Host`, and `Match`, as macOS's or Homebrew's `ssh` reads it. `ProxyJump`, the way
  to a server over another SSH host, works too.
- **`core.sshCommand`** as `ssh` with the usual options, such as `ssh -i ~/.ssh/work`.

**These are meant to work, and weren't tried:**

- **1Password and Secretive.** Both are SSH agents. When the agent asks for Touch ID, somebody has to be at the Mac
  within 30 seconds.
- **Hardware keys** whose agent signs.

**Refused, and what to do instead:**

- **Another credential helper.** Git Credential Manager, the helpers of password managers, GitLab's `glab`, and scripts
  of your own: Piton can't tell what they do with a login. Use the keychain (`git config --global credential.helper
  osxkeychain`) or GitHub's own tool (`gh auth setup-git`). Git's `store` and `cache` work too.
- **A helper that answers agents too.** Piton asks the helper inside the sandbox too, and refuses it when it gives a
  login there. Use the keychain, which is closed to agents, or close the file the helper reads with a `"deny"` entry in
  `[sandbox.filesystem]`.
- **A login in a Git setting.** `http.extraHeader`, `http.cookieFile`, and a proxy with a password. Take it out, and let
  a credential helper keep the login. A proxy has to work without one.
- **A login in the remote's address.** Such as `https://me:token@example.com/app.git`. Take it out with `git remote
  set-url origin <address>`, and let a credential helper keep it. Piton may then ask you to confirm the changed address.
- **Another kind of address.** `codecommit::`, `gcrypt::`, `git://`, and any other for which Git runs another program.
  Use `https://`, `http://`, `ssh://` (or `git@host:path`), or a folder on this Mac, with `git remote set-url origin
  <address>`. Piton then asks you to confirm the changed address.
- **A transfer program for Git LFS.** `lfs.customtransfer` and `lfs.standaloneTransferAgent`. Remove the setting for
  this project's server, so Git LFS downloads by itself.
- **`ProxyCommand`.** Often a company's own way in, such as Cloudflare Access or AWS Session Manager. Use `ProxyJump`
  when the way is through another SSH host. Otherwise use HTTPS, if the server offers it.
- **`Match exec`.** Only where the rest of its conditions fits the server. Every other `Match` works. Use a condition
  that runs nothing, such as `Match host` or `Match tagged`.
- **A hardware key without an agent.** `PKCS11Provider` and `SecurityKeyProvider`. Add the key to an agent, which then
  signs with it.
- **Another `ssh` setting.** One that runs a program, or that Piton hasn't heard of. In a section for other servers it
  doesn't matter. Remove it, or leave this server out of its section: `Host * !<server>` applies to all others.
- **`ssh` settings Piton can't read.** An `Include` with a variable, a line `ssh` wouldn't take, or a file that others
  may write. Write `Include` with a plain path, and check the file with `ssh -G <server>`. Only you may be able to
  change it.
- **Another `ssh` command.** A script in `core.sshCommand` or `GIT_SSH_COMMAND`, or an unusual option there. Use `ssh`
  with `-i`, `-F`, `-p`, `-l`, `-4`, `-6`, or `-o`, and put the rest into `~/.ssh/config`.
- **Another `ssh` program.** Such as one from Nix. Have `/usr/bin/ssh` or Homebrew's come first in your `PATH`.
- **Settings or programs agents can change.** Your Git or `ssh` settings, or a program you sign in with, in a folder
  this project's agents work in. Close the file to them with a `"read"` entry in `[sandbox.filesystem]`. For a program,
  close the folder it's in that way, and the folder of each link to it, or install it where agents can't write.
- **A version manager's stand-in.** A `git`, `git-lfs`, or `gh` that's a shim or a script, such as mise's or asdf's. Have
  the program itself come first in your `PATH`, such as Homebrew's, and not a shim or a script for it.
- **A server that asks a question.** A one-time code, for example. A connection you opened yourself and share
  (`ControlMaster`) isn't used. Use HTTPS with a credential helper, if the server offers it, or a key it accepts alone.
- **No login that works by itself.** The server said no, or nothing on your Mac had a login for it. Check it with `git
  ls-remote` in a new terminal. A key with a passphrase, or on a hardware key, has to be in your SSH agent (`ssh-add`),
  and the server in `~/.ssh/known_hosts`. Over HTTPS, a credential helper has to have the login: one in a variable such
  as `GH_TOKEN` isn't used. Only your own Git settings count for this, not the checkout's `.git/config`.

Until then, Piton makes no new worker for this project, and doesn't update your checkout after a merge. Sessions that
run already go on, and so does your own Git.

## pi.nvim

```lua
process = {
    kind = "attached",
    cmd = { "piton", "attach" },
    terminate = { "piton", "stop", "--session", "${{SESSION_ID}}" },
}
```

`piton attach` joins a running session of the checkout the tab is in (the one that changed last, when several run there)
and relays pi RPC; it launches nothing. Start sessions in the apps or with `piton start`. It exits 0 on detach, 3 when
there's nothing to join (the session's pi ended, or the checkout has no running session), 1 when the connection was
lost. `:PiContinue` / `:PiResume` move the tab to another of the checkout's sessions, resuming it first when it
isn't running. See "Attaching from pi.nvim" in [design](design.md).

## Configuration

Optional, in the global configuration folder `$XDG_CONFIG_HOME/piton/` (default `~/.config/piton/`; `--config-home`
for tests). Inside a session, `piton` uses the session's (it asks the daemon). Every key has the default shown.

- **`config.host.toml`** (and `config.host.local.toml`, not committed): how the daemon runs on this host and this
  host's preferences. Only this file can stop the daemon from starting; a typo in it does.
- **`config.client.toml`:** the apps' preferences, grouped (`[appearance]`, `[workspace]`, and `[keyboard]` for the keymap), each for every device or per
  device (below); the host serves each client the values for its device.
- **`config.toml`** (and `config.local.toml`): the defaults every project inherits, the chain's farthest level. The
  daemon reads `[sessions.defaults]` and `[models.profiles]` when starting a session, and `[sandbox]` and `[workers]` for launches.

Unknown keys are refused. The daemon watches the files: a change applies to the next session at once, and the apps
show `logging.file`, `daemon.login_shell`, and `[integrations]` changes as waiting for a restart (`piton service install`). An invalid edit keeps
that file's last good values and the apps say why. The apps change the keys below (not `[development]` or `pi.package`), keeping
your comments and order, writing through a symlink into a dotfiles repository, and moving a key to the `.local` file
when you check Local. A list they write goes one item per line once it has two items, and its items keep their
comments. The whole layout, including repository and parent-folder levels and where each key may be set,
is in "Configuration and state" in [design.md](design.md); `piton config check` validates a workspace's configuration
(`[tracker]` and `[forge]` included) and the host and client files, naming each error's line and key, lists the files
it reads, and warns about a path under another user's home or a secret in a file Git tracks; `piton config set KEY
VALUE [--global | --scope host|client] [--local]` changes one key the same way the apps do; `piton config validate
TABLE VALUE` checks one table's JSON value (`piton config validate forge '{"provider": "none"}'`) without a file.

An MCP server's `"auth": { "provider": "<name>" }` sends that provider's stored credential to the server's URL.
Set it only in `~/.config/piton/mcp.json` or `~/.config/piton/mcp.local.json`. Piton rejects it in parent-folder
and repository MCP files, including their `.local` variants.

`config.host.toml`:

```toml
[projects]
folders = []              # where the apps may browse and start sessions; none until you list some,
                          # e.g. ["~/Projects"]; piton attach and the CLI aren't limited
favorites = []            # projects the apps' new-session picker offers first, e.g. ["~/Projects/app"];
                          # the picker's ⌘K adds and removes them here. The apps list both by name, not in this order

[daemon]
keep_awake = true         # hold the Mac awake while sessions are live; toggled from the apps
                          # (put it in config.host.local.toml to keep toggles out of a dotfiles diff)
login_shell = true        # base environment from `$SHELL -l`; the integrations' commands are found through its PATH

[backups]
# folder = "/Volumes/Backup"  # gets a copy of Piton's own data every day, in `piton-backups`; it has to exist.
                          # Unset: Piton's own folder, ~/.local/state/piton ("Backups", below)

[logging]
default_level = "info"    # host logging level ("info" or "debug"); `piton logging` and the Mac app switch it
                          # until it expires or the daemon restarts
file = "~/.local/state/piton/logs/daemon/current.log" # five files, 2 MiB each

[approvals]
timeout = "10m"           # an approval (a call your permission rules ask about, a file review, a blocked command, a held connection, a protected write, delete, or
                          # rename, several files to save, a lift, a worker operation) waits this long for your answer, counted from when it's shown; then the
                          # action doesn't happen. "never" waits until it's answered, dismissed, or the run ends

[pi]
command = ["pi"]          # and arguments for its every run: sessions, and one-off runs such as writing a title
args = []                 # added only for sessions, after `--mode rpc`
# package = "~/Projects/piton/pi"  # the pi package; unset: the copy bundled with Piton (below)

[pi.stop]
terminate_after = "15s"   # after closing stdin, before SIGTERM
kill_after = "3s"         # after SIGTERM, before SIGKILL

[tools.bash]
memory_percent = 50       # how much of the Mac's memory one command (the agent's or your own `!` command) and everything
                          # it starts may use together; over it, the command is stopped and its result says so

[sessions]
flag_order = ["needs_decision", "needs_review", "monitoring", "on_hold"]  # the order you're offered your flags in

[sessions.flags]          # your flags, over the default ones ("Flags" below): add, change, or false to remove
blocked = { name = "Blocked", color = "red" }  # red, orange, yellow, green, blue, purple, gray

[sessions.status_labels]  # the words sessions show for how they're doing ("Status" below); a key left out keeps Piton's
working = "Busy"
ready = "Your turn"

[workspace.runs.verbs]    # a run's verbs, picked at random per run (below)
built_in = true           # pick from Piton's own too; false: only from yours
custom = []               # [active, done], e.g. [["Brewing coffee", "Brewed coffee"]]

[workspace.widgets.context.zones]  # the Context widget's bar, in percent: yellow from warning, red from danger
warning = 80              # defaults tuned for 1M-token windows (pi compacts at about 98%)
danger = 90

[workspace.widgets.limits.zones]   # the 5-hour and weekly limits bars
warning = 70
danger = 90

[integrations.mise]       # `mise env -C <workspace>` for every launch, trust for workers
enabled = true            # unset: used when installed, off otherwise
command = ["mise"]        # found through the login shell's PATH

[integrations.fnox]       # experimental: every launch behind fnox's credential proxy (below)
enabled = true
command = ["fnox"]        # e.g. ["fnox", "-P", "agent"] for a profile

[integrations.tailscale]  # remote access: while it's used, the apps are served on this Mac's tailnet addresses
enabled = true
command = ["tailscale"]
port = 7357
heartbeat = "10s"         # ping each app this often; drop it after three unanswered pings
retry = "10s"             # while Tailscale isn't up, try again this often

[notifications.push]
enabled = false           # true: push to your devices when a session needs you (below); it also takes a relay
relay = "https://relay.example.com"     # the address push notifications are sent to

[mcp_server]              # Piton's MCP server outside a Piton session (below)
allow_configuration_changes = false  # true: it may change settings that don't decide what an agent may do

[development]
socket = "~/.local/state/piton/piton.sock"  # debug builds only, for tests: release builds ignore it (the sandbox
                                            # closes the socket's folder, and the Mac app uses this default)
notification_hold = "125s"  # debug builds only, for tests: how long a notification waits while you're at its session
session_analysis = true   # development installs only (development.md)
```

**Run verbs** (`[workspace.runs.verbs]`, as pi.nvim's): the daemon picks one pair when a run starts, so every device shows the same.
While the run works, the conversation shows the active verb with a spinner ("Cooking spaghetti…"); when it ends, a line
with the done verb and how long it took ("Cooked in 1m 3s"; "8h 27m", never "507m 8s"), or "Aborted" or "Failed". Every
run gets its line: one under a second reads in milliseconds ("Cooked in 450ms"), and one with no time to measure "in no
time". The defaults are pi.nvim's (at `17684b4`) without "Opening
kournikova.jpg" and "Agently replacing you": rm -rf'ing /, Cooking spaghetti, Burning tokens, Shaving yaks, Racking up debt, Mining bitcoins,
Stacking overflow, Deploying on Friday (picked only on Fridays, this Mac's time), Jiggling wiggling, Rewriting in Rust,
Git blaming, Tail-recursing, Making no mistakes, Making your codebase great again, Dangerously skipping permissions.
With no pairs at all (`built_in = false` and none of your own), a run is "Working" and
"Completed". A change applies to the next run. The lines exist only for runs the daemon saw: pi doesn't record runs, so a
conversation opened after pi or the daemon restarted has none for its earlier runs.

Durations are a whole number and one unit: `ms`, `s`, `m`, or `h` (`"500ms"`, `"10s"`, `"10m"`, `"1h"`). Only
`approvals.timeout` also takes `"never"`, as `tools.bash.timeout` in `config.toml` does; zero isn't a duration.

`config.client.toml`:

```toml
[appearance]
theme = "neon"            # a file in themes/; unset: the built-in "piton"
mode = "system"           # system, light, dark
dark_palette = { default = "night", ipad = "midnight" }  # unset: the theme's default; light_palette likewise

[appearance.tokens]       # your overrides for every theme: anything but colors
"font.body.family" = "Inter"
"font.mono.family" = { default = "Iosevka", mobile = "Fira Code", ipad = "Berkeley Mono" }

[appearance.overrides.neon.tokens]            # one theme's
"font.body.size" = 15
[appearance.overrides.neon.palettes.night]    # one theme's palette: colors
"color.accent.fg" = "#7AE7FF"
# Settings > Appearance lists every token of the theme in use by readable name, and a change writes these overrides.

[workspace.session_list]
cards = { default = "normal", iphone = "compact" }  # normal, compact: how much a session list card shows; unset: normal

[workspace.conversation]
max_width = { default = 860, mac = 960 }  # points, 480 to 2400: the widest the conversation and prompt box get; unset: 860

[workspace.explorer]
diff_layout = { default = "auto", ipad = "inline" }  # how a diff opens: auto (side by side when the window is wide enough),
                                                     # side_by_side, inline; unset: auto; on iPhone always inline

[workspace.widgets.shown] # the session's widgets, in order: a name, or a table with its name and options;
                          # unset: all six, none extended
default = [{ name = "work", extended = true }, "diff", "context", "limits", "environment"]
mac     = [{ name = "work", extended = true }, { name = "diff", extended = true }, "context", "limits", "environment"]
iphone  = ["work", "limits"]

[[keyboard.shortcuts]]                    # no context: anywhere in the window
bindings = {
    "option+command+p" = "app.open_command_palette",     # instead of its default, ⌘P
    "command+n" = "app.start_session",                   # its default, listed to keep it,
    "control+command+n" = "app.start_session",           # beside another key
    "command+j" = false,                                 # does nothing
}

[[keyboard.shortcuts]]
device = "ipad"                           # mac, mobile, iphone, ipad; absent: every device
bindings = {
    "shift+command+n" = "app.start_session",             # the iPad's only key for it
}

[[keyboard.shortcuts]]
context = ["session_list"]                # while focus is in the session list (on the Mac: no prompt box shown)
bindings = {
    x = "app.stop_session",
}

[[keyboard.shortcuts]]
context = ["conversation"]                # in the conversation these keys run these actions; elsewhere, their own
bindings = {
    "command+j n" = "app.start_session",
    "command+j s" = "app.stop_session",
}
```

`[workspace.widgets] shown` lists the session's widgets (`work`, `apps`, `diff`, `context`, `limits`, `environment`) in display order.
`apps` is [your project's apps](#your-projects-apps) the session runs, not Piton's own.
Each entry is a widget's name, or a table with its `name` and options: `extended = true` starts it extended (every
widget but `limits` and `apps`, which have one form). Per device only at the setting level: a device's list says which widgets it
shows, in what order, and each one's options. An unknown or repeated name, or an option the widget doesn't take, fails
the file. Settings > Workspace writes the whole list of the section in effect there, a widget with no option set as
its name.

The Limits widget shows only the windows reported for the current provider and account. For example, a weekly-only
`openai-codex` report shows just Weekly. With ChatGPT sign-in on `openai`, [the response we checked](pi-findings.md#chatgpt-subscription-windows-pi-1100)
had no subscription windows, so the widget stays hidden. Check [ChatGPT usage](https://chatgpt.com/settings/usage) instead.

Each `[[keyboard.shortcuts]]` block has an optional `context` (absent: the window), an
optional `device`, and `bindings` from a key sequence to an action, or `false` to make the sequence do nothing there; any
other key (`override` included) fails the file. The contexts nest: `session_list`, `conversation` with `prompt` inside it and `new_session_prompt`
inside that, `find` beside `prompt` (while the find bar is open or a search result's words are marked, wherever the focus is: its bindings win over the prompt box's) with `find_bar` inside it (while the bar's field has the focus), and `question` beside `prompt` (while the question a session asks has the keys) with `question_rows` inside it (while none of its text fields is typed in), `diagram` (an open diagram), `explorer` (an open file or diff), `changes` (the open files of a question's change), `review_panel` (while the Review Panel shows: beside the conversation, the conversation's and the prompt box's bindings win over its own) with `focused_review_panel` inside it (while the keys are the panel's: it covers the window, its mockup or its comments have the focus, or a comment is chosen or written), `search` (the search of every session, with its conversation's bindings inside it), `picker` with each picker's own inside it: `session_picker` (⌘T), `project_picker`,
`tracker_picker`, `worker_picker`, `command_palette`, and `session_action_picker` (⌘K), and `floating_panel` (while the floating panel is in front;
its bindings win over the window's and its conversation's). A `context` may name the path (`["picker",
"project_picker"]`), outermost first.

**The keys you give an action are all it has in that context.** They replace its defaults there, so to keep a default
beside your key, list both. This is per context (Stop Session on `x` in `session_list` still has ⇧⌘⌫ in the window), per
kind of row in the pickers whose rows come in kinds, and per device: keys in a `mac` block replace the defaults on the
Mac only, and your own keys for every device there too (`iphone` and `ipad` over `mobile` over no `device`). A key a device
can't use replaces nothing on it. An action you don't bind keeps its defaults, less any key you give another action or
turn off. `false` is only for a key that should do nothing: it goes neither to a menu nor to the focused field. A
default you replaced does go on to them, so it needs no `false`.

On the Mac you may bind any key. A shortcut macOS or another app holds (⌘Tab, Spotlight, Mission Control, a
launcher's hotkey) never reaches the app, so Settings can't record it and a binding on it doesn't fire; turn it off in
System Settings › Keyboard › Keyboard Shortcuts (or the other app) to free the key. A key a standard command has (⌘C
Copy, ⌘W Close, ⌘M Minimize, …) is yours to take: Settings warns which command it takes over, and removing your
binding gives the key back. On iPhone and iPad ⌘Space, ⌘Tab, ⌘H, the screenshot keys, and the text-editing keys (⌘Z,
⇧⌘Z, ⌘X, ⌘C, ⌘V, ⌘A) stay the system's.

An action is named `<context>.<verb>_<object>`: the context it runs in, then what it does. It can be bound in its
context or one inside it, never elsewhere: the file fails on `project_picker.toggle_folder` in a `tracker_picker` block,
saying where the action runs. The configuration schema (`piton mcp`) describes each one. The actions and their
defaults:

- **`app.` (anywhere in the window):** `start_session` (⌘N), `start_session_from_tracker` (⌃N),
  `start_session_in_current_project` (⇧⌘N), `start_session_from_tracker_in_current_project` (⌃⇧N),
  `rename_session` (⌃⌘R), `mark_session_unread` (no key: the session or chat in front closes), `flag_session` (⌃F: flags the session or chat in front, or edits its flag), `flag_session_as.<key>` (no key: the same with that flag chosen, `app.flag_session_as.on_hold`), `clear_session_flag` (no key), `stop_session` (⇧⌘⌫), `restart_session` (no key: the live session or chat in front starts its pi again on the same conversation, reading extensions, settings, and environment again; asks first when that would cut a run, close a question, or drop queued messages), `compact_context` (no key: the live session or chat in front summarizes its conversation now, while it's idle), `clear_context` (the Assistant's or a project's chat that has a session; asks first),
  `edit_chat_memory` (the chat's in front), `open_floating_chat` (⌘J: the chat nearest to what's in the window, floating), `open_assistant` (⇧⌘A: the Assistant, floating),
  `open_project_chat` (⇧⌘P: the project chat of what's on screen, floating), `open_workstream_chat` (no key: the chat of
  the Epic or parent Task holding what's on screen, floating), `refresh_credentials`, `open_files` (⌘E: the explorer on
  the shown session's checkout), `open_changes` (⌘D: the same on its unstaged and staged changes),
  `toggle_review_panel` (⌘R: the Review Panel on the newest mockup the shown session's agent made, or on what it showed when a window too narrow put it away; or closed),
  `open_command_palette` (⌘P),
  `switch_session` (⌘T: with the floating panel open, it switches what the panel shows), `search_sessions` (⇧⌘F: the messages of every session and chat, running or not, in every
  project, in a view over the window), `filter_sidebar` (⌥⌘F: the field over the session list, see "Filtering the sidebar"), `clear_sidebar_filter` (no key), `find_in_session` (⌘F: text in the conversation in front, all of it), `find_next` (⌘G) and `find_previous`
  (⇧⌘G, but in a prompt box, where it opens the gates unless matches are marked), `show_session_actions` (⌘K: the actions of the session or chat in front, as its menu lists
  them), `select_next_session`, `select_previous_session`, `scroll_sidebar_up` and
  `scroll_sidebar_down` (15 of the conversation's lines, ⌃⌥⌘↑ and ⌃⌥⌘↓), and on the Mac and the iPad `focus_left`, `focus_right`,
  `focus_up`, and `focus_down` ([below](#moving-the-focus)). What's in front is what the floating panel
  shows while it's open, else what the window shows.
- **`floating_panel.`:** `open_in_window` (⌃↩: what the panel shows, in the window instead, with what's written in its prompt box).
- **`picker.` (every picker):** `show_actions` (⌘K), `show_menu` (⇧⌘K), and the new-session flow's `change_project`
  (⌘O).
- **`session_picker.`:** `show_session` (↩: in the window, or in the floating panel while it's open) and
  `open_floating` (⌘↩: in the floating panel, over what's in the window).
- **`project_picker.`:** a project row's `choose_project` (↩: the project, then where the trigger goes),
  `open_prompt_in_new_worker` (⌘↩), `open_prompt_in_source` (⌥↩), `pick_tracker_issue` (⌃↩),
  `open_prompt_in_existing_worker` (⌥⌘↩), `toggle_favorite`, and `select_parent_folder` (←, in the folder tree); a
  folder row's `toggle_folder` (↩), `open_folder` (→), and `close_folder` (←); both kinds' `copy_absolute_path`,
  `copy_home_relative_path`, and `copy_folder_name`.
- **`tracker_picker.`:** a new item's `start_item_session` (↩) and `edit_item_prompt` (⌘↩); a started item's (a worker
  is for it) `switch_to_item_session` (↩) and `open_prompt_in_item_worker` (⌘↩); both kinds' `open_item_page`,
  `copy_item_link`, `open_item_board_page`, and `copy_item_board_link`; the page's `open_prompt_in_new_worker`, and
  `select_next_tab` (⇥ or →) and `select_previous_tab` (⇧⇥ or ←) while the tabs are visible.
- **`worker_picker.`:** `open_prompt` (↩).
- **`command_palette.`:** `run_command` (↩).
- **`session_action_picker.`:** `run_action` (↩).
- **`search.`:** `open_result` (↩: the selected result in its session, in the window). `app.scroll_sidebar_up` and
  `app.scroll_sidebar_down` scroll the results there, with the keys they have in the window, or others you give them in this
  context. `app.find_next`, `app.find_previous`, and the `conversation.` actions but `stop_agent` work on the
  conversation shown; no other action does.
- **`find.`:** `close` (Esc: closes the find bar, or clears a search result's marks). In the bar's field (`find_bar`) ↩ is
  `app.find_previous` and ⇧↩ `app.find_next`: a conversation opens at its end, so ↩ goes up.
- **`conversation.` (so from its prompt box too):** `scroll_lines_up` and `scroll_lines_down` (15 lines, ⌥⌘↑ and
  ⌥⌘↓), `scroll_line_up` and `scroll_line_down` (⇧⌥⌘↑ and ⇧⌥⌘↓), `scroll_to_first_response` and
  `scroll_to_last_response` (the latest turn's, ⌥⌘← and ⌥⌘→), `scroll_to_bottom` (⌥⌘B), `toggle_message` (⇧⌘D: opens
  the lowest long message of yours on screen with its code, or folds them when nothing is folded), `quote_selection` (⌘.:
  puts the text selected in the conversation in its prompt box as a Markdown quote), `stop_agent` (⌃C: stops the agent while it
  works, and leaves the session running and the prompt box as it is; holding the key down does nothing), and `answer_question`
  (⇥: moves the keys to the question the session asks).
- **`question.`:** `select_next_row` and `select_previous_row` (↓ and ↑), `select_next_field` and `select_previous_field`
  (⇥ and ⇧⇥: out of a text of several lines too), `send` (⌘↩: sends a form from any of its fields), `refuse` (⌃C: Deny, Skip, or Dismiss, from anywhere in it), `go_back` (Esc: back a step),
  `flip_switch` (R: a switch, such as Sandbox or Host, from any row), `toggle_details` (D, or ⇧⌘D, which works in a text too: unfolds the lists), and
  `scroll_up` and `scroll_down` (⇧↑ and ⇧↓, or Page Up and Page Down). In a question's text, what sends and what breaks
  the line are the prompt box's shortcuts (`prompt.send_or_steer` and `prompt.insert_newline`); in a form with a field that
  opens a list, the first goes to the next field instead.
- **`question_rows.`:** `choose` (↩: sends a form, or chooses the selected answer; in a form with a field that opens a list,
  it opens, ticks, or flips the selected field, and only `question.send` sends), `toggle` (Space: ticks a box, flips a switch,
  opens a list), `step_in` and `step_out` (→ and ←: into a row's list and back, or a switch's options), and `choose_1` to
  `choose_9` (1 to 9: the answer with that number).
- **`prompt.`:** `open_gates` (⇧⌘G: the gates control's switches), `open_models` (⇧⌘M: the model control's
  overview), `change_model` and `change_thinking` (no key: the
  model control straight in Main's model or thinking list), `attach_images` (⇧⌘U), `select_images` (⇧⌘I),
  `open_paste` (⇧⌘E: shows the long pasted text closest to the caret, to read it or put it in the box as text),
  `send_or_steer` (↩: sends, steering while the agent works), `send_or_follow_up` (⌥↩: sends, as a follow-up while it
  works), `insert_newline` (⇧↩), `toggle_full_window` (⇧⌘↩: opens the box over the whole window for a long draft, or puts it back; Esc and ⌘W
  put it back too), `edit_last_queued` (↑: in an empty box, opens the queued message closest to it), and `cancel_edit` (Esc: while
  a queued message is open in the box, leaves it as it was). A new session's prompt inherits them; live sessions and
  retries have only these.
- **`new_session_prompt.`:** `change_checkout` (⇧⌘C) and `change_runtime` (⇧⌘R).
- **`diagram.` (an open diagram):** `close` (Esc: back to the session), `toggle_view` (⇥: its drawing or its source), and
  `copy` (its source).
- **`explorer.` (an open file or diff):** `close` (Esc: back to the session), `toggle_view` (⇥: the file or its diff),
  `toggle_diff_layout` (⇧⇥: a diff inline or side by side, on the Mac and the iPad), `show_more_context` (+, with ⇧ or
  without: the `equal` key) and `show_less_context` (-: 5 unchanged lines more or fewer around each change, never fewer
  than the 3 a diff opens with), `scroll_lines_up` and `scroll_lines_down` (15 lines, ⌃↑ and ⌃↓, which macOS keeps for
  Mission Control unless that's turned off, or ⌥⌘↑ and ⌥⌘↓), and `copy` (the file's text; a diff copies only what's
  selected).
- **`changes.` (the whole diffs a question opened):** `close` (Esc: back to the question), `scroll_lines_up` and
  `scroll_lines_down` (15 lines, ↑ and ↓, and the explorer's keys), and `copy` (the changes).
- **`review_panel.` (the mockups a session's agent showed):** `select_next_variant` and `select_previous_variant` (⌃⌘→ and
  ⌃⌘←), `select_newer_revision` and `select_older_revision` (⌃⌘↑ and ⌃⌘↓), `select_next_mockup` and
  `select_previous_mockup` (⌃⌘] and ⌃⌘[), the size it's shown at with `show_panel_size`, `show_wide_size` (1440 × 900),
  `show_tablet_size` (820 × 1180), and `show_mobile_size` (390 × 844) (⌃⌘1 to ⌃⌘4), `toggle_focus` (⌃⌘↩: the keyboard into
  the mockup, or back), and on the Mac and the iPad `toggle_full_window` (⌃↩, or the floating panel's while that's open over it), `widen`, and `narrow` (⌃⌘= and ⌃⌘-: 80
  points, which the conversation beside it gives or takes). `comment` (⌃⌘C) turns comment mode on or off, where the arrows choose a part of the mockup, ↩ writes about it, and Esc
  goes back a step; `send_comments` (⌘↩, bound in `focused_review_panel`, so not in the prompt box) sends every unsent comment on the mockup, `select_next_comment` and
  `select_previous_comment` (⌃⌘. and ⌃⌘,) go through them, and `toggle_comments` (⌃⌘L) folds their list. When the agent asks for a
  variant, `pick_variant` (⌃⌘P) picks the shown one and `skip_pick` (no key) picks none. `close` (Esc, and ⌘W) works while the panel covers the window: back beside the conversation, or closed where it
  doesn't fit there. While the mockup has the focus, what's typed is its own, and Esc leaves it unless the page has a use for it (a dialog to close).
- In a diagram, an open file, and changes, ⌘W closes too and can't be rebound. On the Mac ⌘C is `copy` unless text is selected, which it copies as usual;
  it's the Edit menu's, not a binding, so bind `copy` to another key to add one.

#### Moving the focus

On the Mac, and an iPad with a keyboard, ⌃⇧ with an arrow moves the keyboard focus to the nearest area that way: the sidebar, the
prompt box, the widgets, and the Review Panel's mockup and comments. With nothing there, it stays. ⌃⇧⌘ with an arrow does the same:
macOS keeps ⌃⇧ with an arrow for itself while its Mission Control and Spaces shortcuts are on (System Settings > Keyboard >
Keyboard Shortcuts > Mission Control). In a text field these keys move the focus instead of selecting to the line's start or end,
which ⇧⌘← and ⇧⌘→ still do.

What has the focus is outlined; the prompt box shows its caret.

- **Sidebar:** the outline starts on the open session. ↑ and ↓ move it, and open nothing; ↩ opens the outlined session.
  → expands the pile of shipped sessions it's in, and ← collapses it.
- **Widgets:** the outline starts on the first. ↑ and ↓ move it; Space or ↩ expands or collapses the outlined one. With the Review Panel
  open they're hidden, and the key for right goes to the mockup. On an iPad the key slides them in, and going back puts them away.
- **Comments:** ↑ and ↓ go through them, and ↩ opens an unsent one.

Esc goes back to the prompt box, and on the Mac so does typing in the sidebar or the widgets. The conversation never takes the focus: its
keys work from the prompt box. In a stopped session, which has none, ↑ and ↓ scroll it a line.

The actions are the window's (`app.`), so a key of yours for something else in `conversation` or `prompt` wins there. To give the focus
other keys, bind all four, since yours replace both defaults:

```toml
[[keyboard.shortcuts]]
bindings = {
    "control+option+h" = "app.focus_left",
    "control+option+j" = "app.focus_down",
    "control+option+k" = "app.focus_up",
    "control+option+l" = "app.focus_right",
}
```

#### Row kinds and keys

In `project_picker` and `tracker_picker`, whose rows come in kinds
(`project` and `folder`; `new` and `started`), a binding may instead be a table from kind to an action or `false`, so
one key runs each kind's own action:
`return = { project = "project_picker.choose_project", folder = "project_picker.toggle_folder" }`. A kind
left out keeps what other blocks give it; a plain name binds every kind its action has, and `false` every kind. The
file fails on a table of kinds anywhere else or a kind its context doesn't have. A chord is modifiers (`control`, `option`, `shift`, `command`, any order) and one key
named by its US-layout position (`k`, `f5`, `left_bracket`, `delete`, `down`), joined by `+`; a sequence is chords
separated by spaces. The deepest context wins, then the more specific device, then the later block, per key and kind.
Where a field takes typing (the window, the conversation, a prompt box, a picker), a key without ⌘, ⌃, or ⌥ that
types, edits, or closes isn't bound; ↩ and ⇥ are, and an arrow only for an action that gives it back when it can't
run (the folder and tab actions, the prompt box's `prompt.edit_last_queued`). An unknown name,
a chord that doesn't parse, or one sequence bound twice in a block fails the file.

A key bound in a context over another action's key outside it (⌘J attaching images in `prompt`, opening the floating
chat everywhere else), or over a sequence that starts the same way, is how contexts work: Settings > Keyboard notes it on both actions and asks nothing. A conflict
is two actions on one key in one context and device level (the later block wins), or a sequence that starts another
in that context (the later one is kept, the other isn't bound). Settings shows conflicts on the keys, under the winning
action with Swap (the other action gets the default this key replaced) and Replace (the other action loses the key; with
no other key of yours, its defaults come back),
and under its Conflicts filter. Recording a key another action has in that context offers the same in the recorder's bubble (closing it without choosing changes nothing). Either
way the result is written out, so a block needs no marker.

Settings > Keyboard writes the fewest lines that give an action its keys: one for a changed default; the default and the
new key when you add one; none when it's back to its defaults; `false` only for a default you delete without another key,
or one that starts the same way as a key you record with Replace (⌘N and `command+n x`). It drops a `false` its action no longer needs. All
edits land in one write. A binding that's already right stays in its block, and what's new goes in the last block with
that context and the device scope it's editing (All Devices: no `device`; this device: `mac`, `iphone`, or `ipad`),
appended when there's none. A binding that goes takes the comment you wrote on it, and a block whose last binding goes is removed too, unless it has a comment of its own. With All Devices, a key that comes from one device's block is changed there, and the keys
other devices have stay; adding a key adds it for every device. It
writes `bindings` one per line, as above (a TOML 1.1 multi-line inline table), and lays out a one-line
`bindings = { … }` that way the first time it changes it. A `[keyboard.shortcuts.bindings]` sub-table stays a sub-table; `docs/design.md`
("Keyboard and actions") has the defaults and the rules.

A client setting is one value for every device, or a table of device sections: `default` (every device), `mac`,
`mobile` (iPhone and iPad), `iphone`, `ipad`. The most specific section that applies wins: a Mac reads `mac`, then
`default`; an iPhone `iphone`, then `mobile`, then `default`; an iPad likewise with `ipad`. With no section for a
device, the app's default applies. Unset, the fonts are the theme's. A font override may also be a list of families
in order of preference, as in a theme; Settings > Appearance shows its first and writes one family when you pick. The file
keeps only the family's name: each device has its own copy of the font (installed on the Mac, imported on iPhone and
iPad), and Settings > Appearance says when this device lacks it. Settings > Appearance also sets the text size
(`"font.body.size"`, 10 to 24 pt), which most sizes and spacing follow. Each row's scope icon moves its value to
another device section; choosing a section also removes the narrower sections that would hide it on that device.

### Themes

A theme is the apps' whole look as design tokens: `~/.config/piton/themes/<id>.toml`, named by its file. It sets any
tokens and holds palettes, its light and dark colors; only palettes set colors, so light and dark change only colors:

```toml
name = "Neon"
extends = "piton"              # optional; every theme ends at the built-in "piton"

[tokens]                       # fonts, sizes, spacing, shapes
"font.mono.family" = ["Berkeley Mono", "system-mono"]   # in order of preference; system, system-mono: the device's
"font.body.size" = { default = 15, iphone = 17 }         # most sizes and spacing follow it
"conversation.message.text.size" = "{font.body.size} * 1.1"  # one kind of text alone; see below
"shape.corner" = "chamfer"    # round (all four, the built-in) or chamfer (two corners cut at 45°)
"corner.chamfer.l" = 10        # a panel's cut; .m an overlay's, .s a control's; corner.round.* the radii

[palettes.night]
name = "Night"
appearance = "dark"
tokens = { "color.surface.base" = "#05060A", "color.accent.fg" = "#FF2BD6" }

[defaults]                     # the palette each appearance uses unless you pick one
dark = "night"
```

A token a theme skips comes from the theme it extends, ending at the tokens' defaults: the built-in theme, whose
palettes are `light` (the light default), `graphite` (the dark default), and `midnight`. A theme with palettes of one appearance only uses them in both;
without palettes of its own it uses Piton's. Values are literals (`"#RRGGBB"`, `"#RRGGBBAA"`, numbers in points,
family lists, weights `regular`, `medium`, `semibold`, `bold`, and a keyword token's names, such as
`shape.corner`'s `chamfer` and `round`), references (`"{font.body.size}"`), or expressions:
`"{font.body.size} * 0.75"`, `"{color.ink} @ 0.58"` (alpha), `"lighten({color.surface.base}, 6%)"`, `darken`,
`"mix({color.accent.fg}, {color.surface.base}, 25%)"`, and for lengths and numbers `+`, `-`, `max(a, b)`, `min(a, b)`
(a length never goes below zero): `row.radius` is `"max({corner.m} - {row.inset}, {corner.m} * 0.5)"`, concentric with
its overlay when the gap allows. Palettes and the theme don't reference each other.

Text sizes start at `font.body.size`: the text styles (`font.headline.size`, `font.callout.size`, and the rest) derive
from it and are shared by every screen, so setting one changes every text drawn in it. Six kinds of text also have
a size of their own, derived from the base, so each can change alone (built in, at the base of 16; where the Mac's
differs, the built-in theme sets it a point smaller, in its `mac` section):

- `font.label.size` (10): small uppercase labels, everywhere (project headers, a card's place and state, widget titles, a
  message's sender and time, `TOOL CALLS`), and the badges and small buttons beside them;
- `session-list.card.title.size` (16; Mac 15): a session's name on its card in the session list;
- `session.widget.text.size` (15; Mac 14): the session's widgets (row and meter labels; their values, figures,
  and notes keep their proportion to it, in whole points);
- `conversation.message.text.size` (16): a message's text, its inline code, headings, and tables;
- `conversation.code.text.size` (13): code blocks in messages and a tool call's diff; a tool's input and output keep their
  proportion to it;
- `menu.row.text.size` (13): a menu's entries (a select's options, a picker's ⌘K actions, the model control's
  choices); their second lines keep their proportion to it;
- `settings.text.size` (16): Settings' rows and section list; descriptions, values, section headers, and a page's
  title keep their proportion to it.

The icons beside each follow it. Spacing stays on `font.body.size`. Set one as a number, or as an expression on the
base (`"{font.body.size} * 1.1"`) to keep following it.

Each corner style has its own sizes: `corner.round.{s,m,l}` (radii; 5, 5, 5 built in) and `corner.chamfer.{s,m,l}`
(cuts; 6, 8, 9), for controls, overlays, and panels. A theme or an override sets either set, and switching
`shape.corner` switches which applies. `corner.{s,m,l}` are the sizes in effect: they follow `shape.corner`, so
reference them (`{corner.m}`) for a value that follows the style, as `row.radius` does. Nothing sets them; a theme
or an override that does is refused, naming the two tokens to set instead. The tokens, their types, and
defaults are in `cli/src/config/model/theme/tokens.rs`. The daemon watches `themes/` and resolves the theme for each
device; an unknown token, a value of the wrong type, a color outside a palette, a cycle, or an unknown theme or palette
is reported in Settings and the apps keep the last good theme.

The daemon also checks the resolved palettes' contrast (`theme/contrast.rs`): text 4.5:1 on every surface (WCAG), the
accent 3:1, status colors 3:1 (their color is shared by text, icons, and borders), text on a fill 4.5:1, a field's
resting outline 1.75:1 and its focus ring 3:1. The built-in palettes keep every pair (a test); a theme of yours that
doesn't gets a warning in Settings > Appearance, naming each pair, and is used anyway.

A pi gets `PITON_AGENT_SOCKET`, `PITON_AGENT_TOKEN`, and `PITON_BIN` after the workspace's mise environment. What
else a session needs to know (its runtime, kept grants, protected files, global tier, workspace) `piton` and the pi
package ask the daemon for (`facts`, see "The channel to the daemon" in `docs/design.md`).

For a sandboxed launch, `mise env` runs inside the launch's sandbox, so whatever a workspace's mise configuration runs
(`exec()` templates, `_.source` scripts) is contained. A configuration that reads a secret manager while `mise env`
runs (`exec(op read …)`) fails there and the launch is refused with mise's error; keep secrets out of the mise
environment and use the credential proxy (below).

Everything in pi's environment is visible to the agent and every command it runs. `[tools.permissions]` rules steer the
agent; in sandboxed sessions they aren't the boundary, the sandbox is.

The pi package ships base rules (`pi/rules/`: `coherent-design`, `domain-modeling`, `claims`, and others), loaded
before your own. `[rules]` turns one off by name, in any `config.toml` or `config.local.toml` at any level:

```toml
[rules]
claims = false            # an absent name is on
```

Each name merges on its own, the nearest level winning, so a repository can turn back on a rule you turned off
globally (`piton config set rules.claims true --local`). A name that matches no base rule is reported by `/rules` and
the rules widget; it fails nothing. A file of the same name at the top of your rules folder (`agents/rules/claims.md`)
replaces the base rule under the same switch; `pi/extensions/rules/README.md` has the details.

### The pi package and workflows

Every pi the daemon launches gets Piton's pi package on its command line, not through pi's own `packages` setting:
`--extension <package>` for the general extensions and skills, and `--extension <package>/workflows` for the Epic
and Task workflows when the project uses them. Remove the package from pi's `packages` setting (`settings.json` in
pi's agent directory), or a session loads it twice; Piton never writes pi's settings.

- **Where the package is:** `[pi] package` in `config.host.toml`, else the copy bundled with Piton
  (`Piton.app/Contents/Resources/pi/`, beside the bundled `piton`). A development install sets `[pi] package` to its
  checkout's `pi/`. A launch is refused when neither exists, or the folder lacks `extensions/`, `skills/`, or the
  same under `workflows/`: a session without the package would run without the permissions extension. `piton setup
  check` reports it under prerequisites.
- **Whether a project uses workflows:** `[workflows] enabled`, in any `config.toml` or `config.local.toml` at any
  level; the nearest value wins, and unset is on. Set it globally for your default, and in a project to override it:

  ```toml
  [workflows]
  enabled = false           # no workflow commands, skills, tools, rule, or Project Policies
  merge_queue = false       # agents that ship into the same branch don't take turns
  ```

  It doesn't depend on `[tracker]` or `[forge]`: with workflows on and neither set, `/project-setup` is how a project
  gets them. An invalid value loads the workflows and the session reports the error. `piton config check` prints
  `workflows: on`, `workflows: on, merge queue off`, or `workflows: off (<file>)`, and `piton config resolve` has it as the `workflows` part. A change
  applies to the next session; a running one drops the workflow rule and Project Policies on its next run but keeps
  the workflow tools until it restarts. The Assistant never loads them.
- **The merge queue:** agents that ship Tasks and Epics into the same branch take turns, one line per target branch. The
  one with the turn takes the branch's new commits in, runs the checks they affect, and merges; the others run nothing,
  end their run, and are woken when it's their turn. The turn passes on when its agent merges, ends its run without
  merging, or stops, and when an offered turn isn't taken within 10 minutes. A question or permission prompt you haven't
  answered keeps it, so the others wait for you. The line survives a restart of the daemon. `[workflows] merge_queue =
  false`, at any level, turns it off (the nearest value wins, and unset is on); it applies at once. Merges made outside
  the queue, such as on GitHub, make the agent with the turn check again.
- **Project Policies:** `POLICIES.md` in any `.piton/` level, and `POLICIES.local.md` beside it for your own, never
  committed; every one is combined, farthest first.

### Tracker issues in the apps

With workflows on and a `[tracker]`, the apps' creation route lists the project's open issues (and Linear Projects)
that none of its workers is for yet, in two tabs (by Priority, and most recent) and a search, read by the daemon with
the credential your sessions use there: the variable the tracker's MCP server names in its
`Authorization: Bearer ${VAR}` header.

- **Behind fnox:** add a `[[proxy.rules]]` secret rule for the tracker's API host, not only its MCP host. The daemon
  runs `fnox get` for the secret of the rule that fills `VAR` for that host:

  ```toml
  [[proxy.rules]]
  secret = "GITHUB_PERSONAL_ACCESS_TOKEN"
  domain = "api.github.com"      # Linear: "api.linear.app"
  header = "authorization"
  ```

  A variable fnox fills only for other hosts, or from a lease, holds a placeholder: the list fails and names the rule
  to add.
- **Without fnox:** `VAR` must be in the environment a session gets in the project (your login shell's, or the
  project's mise environment). A missing variable fails with its name.

The daemon itself connects to the tracker's API (`api.github.com`, `api.linear.app`, or your [own server](#the-forge-and-github-enterprise)): a network filter such as
Little Snitch must allow `piton` to reach it, or each request fails after the connection is reset. The daemon's log names each
request's steps with their times (`tracker priority list in <project>: 10 items in …ms (config …, workers …, credential …,
tracker …)`).

#### Piton keeps its tokens in memory

Piton reads a tracker's or forge's token once and keeps it in its memory, so your password manager isn't asked for each
request. It's never written to a file, the database, or the log, and no agent can ask Piton for it.

**What we recommend:** keep the token in a password manager or the keychain, read through your own fnox configuration
([Credential proxy](#credential-proxy-fnox-experimental)), and run agents in the [sandbox](#sandbox). Then agents only ever have a
placeholder.

**What Piton does:**

- **It uses a token only for what it was read for:** the same project, the same repository in its folder, the same server and
  repository there, and the same variable. Each request still checks your settings, your answers, and fnox's files. When one of
  them changed, the token is read again, or not used at all.
- **It forgets a token** after 8 hours without use, when the service says it isn't valid, when you run Refresh Credentials, when
  you answer about trust, another server, or a tracker's connection, when your global settings change, and when Piton stops.
- **When a service refuses a token Piton kept,** it reads it once more from where it comes from and tries again. So a token you
  replaced in your password manager, the keychain, or the project's mise files works by itself once the old one is no longer
  valid. When the project's other token failed in the same request, the next request does that instead.

Two cases need you:

- **A token in your login shell's files for github.com or Linear:** restart Piton.
- **fnox's own daemon gives Piton the old token,** such as right after Piton started, and the request fails: run Refresh
  Credentials, and try again.

**Replace an expired token soon.** Until then, each request may ask your password manager once for the tracker's token and once
for the forge's, also with fnox's own daemon on. Two requests at the same moment can ask once more.

**After you change a token while the old one still works,** Piton goes on with the old one until you tell it:

- **In your password manager or the keychain, behind fnox:** run Refresh Credentials (command palette). It works without a running
  session too.
- **In your login shell's files:** restart Piton, which reads its environment when it starts. For a GitHub Enterprise server,
  Refresh Credentials is enough.
- **In the project's mise files,** or in a file or command that your fnox configuration only names: run Refresh Credentials.

**What Piton doesn't do:**

- **A token in your login shell or a project's mise environment isn't hidden from agents:** each session gets that environment.
  Use fnox when agents shouldn't have it.
- **An agent that runs on the host, without the sandbox,** can do what you can. Use the sandbox.
- **A request that's already on its way** ends, also when you take an answer back meanwhile.

### The forge and GitHub Enterprise

`[forge]` says where a project's pull requests go. It needs no tracker and no workflows, and a tracker needs no forge. Set it
in the project or a parent folder, never globally:

```toml
[forge]
provider = "github"             # or "none"
host = "ghe.example.com"        # your company's server; github.com when unset
mcp_server = "github"           # whose token Piton uses
repository = { owner = "acme", repo = "app" }
```

`[tracker]` takes the same `host`. For now, the workflows' own tools work only with github.com: with another host they
behave as if that role was off, and a session for one of its items starts without a workflow command. `/project-setup` stops and
changes nothing in such a project: edit its files yourself.

**Piton asks before it uses another server or repository.** A repository can bring any of these files along, so whichever file
names them, they're only a proposal. You're asked once, when a session starts in the project, about:

- a tracker or forge on any server but github.com;
- a forge that isn't the repository your clone's `origin` fetches from and pushes to, such as a fork's upstream. Any
  other spelling than GitHub's own (`https://github.com/you/app`, `git@github.com:you/app`, or
  `ssh://git@github.com/you/app`, with or without `.git`) is asked about too, such as an SSH alias or a login in the address.

Until you allow it, nothing is sent there and the token isn't read. An answer is for exactly what the question showed: the
server, the repository, the token's variable, and the remotes. When one of them changes, Piton asks again, also when another
repository is put in the project's folder. A project with neither a remote nor a commit can't be told from another, so commit
something first. *Not now* decides nothing.

```sh
piton agreements status [<path>] [--json]  # what the project's files propose, each with its ID
piton agreements allow <id> [<path>]       # exactly what has this ID; refused when it changed since
piton agreements deny <id> [<path>]        # don't use it, and don't ask again
piton agreements reset [<path>]            # forget the project's answers
```

**The token for another server is your own.** Piton takes it from your login shell (`$SHELL -l`, started in your home folder), or
from the fnox configuration that applies in your home folder, with a `[[proxy.rules]]` secret rule for the server's API host.
A token that only the project's mise or fnox files provide isn't used: such a file could make the name stand for another
secret. The variable's name is the MCP server's: the one in its `Authorization: Bearer ${VAR}` header, or for a server started
by a command, the one its `env.GITHUB_PERSONAL_ACCESS_TOKEN = "${VAR}"` names.

With `login_shell = false` in `config.host.toml`, Piton doesn't start your login shell, so a token that only your shell's files
export isn't found. The simplest way out is to turn `login_shell` on again and restart Piton. With it off, your own fnox needs a
rule for the server, and Piton looks for fnox, and fnox for the programs it starts (such as 1Password's `op`), only in
`/usr/local/bin` and the system's folders. Homebrew's on Apple silicon isn't one of them. For fnox itself a full path works too:
`command = ["/opt/homebrew/bin/fnox"]` in `[integrations.fnox]`.

**Versions.** By GitHub's published schemas, a board needs GitHub Enterprise Server 3.20, or 3.21 when Priority is an issue
field. It hasn't been tried against a real server. The server's certificate must be from an authority your Mac's `piton`
accepts.

**Limits with GitHub Enterprise:**

- **The workflows don't work with it yet.** `/task`, `/epic`, and `/pr` can't read or change its issues, boards, and pull
  requests. Piton still lists and finds its items, and starts a session for one with its title as the prompt. Tell the agent there
  what to do, and give it the server's own MCP server or `gh` for the rest.
- **`/project-setup` stops** in a project with a role on such a server, and changes nothing. Write the tables into the project's
  files yourself, as above.
- **A board link of an owner who was renamed isn't found.** Piton doesn't follow the server's redirect, since your token is only
  for the address it was given. Put the new name into the project's settings.
- **The question covers only what Piton itself does.** An agent's own `git push` and its MCP calls use the session's logins and
  aren't asked about here. The sandbox's network rules decide which servers a sandboxed session reaches.

**Limits with remotes:**

- **A remote written in another way than GitHub's own three is asked about, though it may be the same repository:** an SSH alias, a
  user name in an `https` address, a port, capitals in `github.com`, or a slash at the end. Allow it once, or write it GitHub's
  way: `git remote set-url origin git@github.com:you/app.git`. Changing how it's written later asks again.
- **Some remotes are refused instead of asked about,** and the forge isn't used: one with a password Piton can't leave out of the
  question, such as in `ssh://me:password@…` or with a `%` in it, and one that Git hands to another program, such as
  `codecommit://…` or `ext::…`. Keep the password in Git's credential helper, and give `origin` a plain address. The other
  one can be a second remote.
- **A clone without an `origin` is refused when Git would still go somewhere for that name,** by an old file in `.git/remotes` or
  `.git/branches`, a rewritten name, or a folder called `origin`. Add the remote with `git remote add origin <address>`.

`piton agreements status` says which of these it is.

### How work lands

```toml
[shipping]
lands_by = "pull-request"   # local-merge, commits-on-target, or push-only
```

Unset, it's a pull request in a project with a `[forge]`, else a local merge. In your global `config.toml` it applies to every
project. A parent folder's file or the project's `config.local.toml` proposes it, and Piton asks as above. The repository's
committed `config.toml` can't hold it, nor a `config.local.toml` that came with it in Git. `pull-request` needs a `[forge]`.

Nothing acts on it yet: agents ship as their workflow says. `piton agreements status` shows what applies.

### Connecting a project to its tracker

`[tracker]` says where the project's tracker is: a GitHub repository with its board, or a Linear team. It can be in the project's
committed `config.toml`. That alone shares nothing: you connect the project, and say two things.

- **What comes in?** Everything, what's assigned to you, or only the issues you pick. When everything comes in, other people's
  issues wait in the inbox until you accept or decline them, or go straight to Backlog.
- **Are new items shared?** If not, an item stays in Piton until you share it.

**Nothing is read from the tracker or sent to it yet.** Connecting keeps your answers for when that's built. The apps' lists and
the workflows work as before, connected or not.

**Recommended:**

- **Keep the project in Git,** with `[tracker]` in its committed `config.toml` and your answers in its `config.local.toml`, where
  connecting saves them. Piton makes sure Git ignores that file.
- **Run your agents in the sandbox.** They can't connect the project or change your answers there. An agent outside the sandbox can
  do what you can, this included.
- **Choose by whose tracker it is:**

| Whose tracker | Comes in | New items |
| --- | --- | --- |
| Yours, or shared with a friend | everything | shared |
| A team's | assigned to you | private |
| Someone else's | what you pick | private |

Piton asks when a session starts in a project that has a tracker and isn't connected, or whose connection is paused. New items
start as private there, whatever your settings say. *Don't connect* is kept for what the question showed: Piton asks again only when
the tracker, its board, the token's variable, or your clone's `origin` is another one by then. When the project was connected to that
tracker, the connection ends. *Not now* decides nothing. On the command line:

```sh
piton tracker status [<path>] [--json]    # the tracker, whether the project is connected to it, and your answers
piton tracker connect [<path>]            # shows the tracker, asks, and connects once you confirm
piton tracker disconnect [<path>]         # ends the connection, or says no to being asked
```

A script gives the answers and the ID that `status` shows: `piton tracker connect --id <id> --bring-in everything --others backlog
--new-items private` (`--others` is `inbox` when left out). The ID is of everything `status` shows, so when the tracker or your
settings changed since, it's refused.

Your answers are saved in the project's `config.local.toml`, unless your files say the same already:

```toml
[sync]
bring_in = "everything"        # assigned-to-me, or picked (when unset)
share_new_items = true         # false when unset
others_issues = "backlog"      # inbox when unset; only with everything
```

**Only your own files answer this.** That's your global `config.toml`, for every project you connect, a folder's above the
project that's in no Git repository, and the project's `config.local.toml`. In any other file `[sync]` is ignored, also when you
trust the repository: its committed `config.toml`, a `config.local.toml` that came with it in Git or is a link, and a folder above
the project that's in a Git repository. `piton config check` and `piton tracker status` name such a file, and `piton config set`
refuses to write it there. When `config.local.toml` was in Git once and is yours, take it out of Git and run
`piton trust reset --local-files`. That holds for the repository that's there: when another one comes to its folder, `[sync]` in
that file is ignored until you say it there too.

**A connection is for exactly what you were shown:** the server, the repository and its board or the team, the token's variable,
where your clone's `origin` leads, and your answers. When any of these changes, for example by a pull, the connection pauses:
nothing may come in or go out until you connect again. Changing it back goes on. Your own change of `[sync]` pauses it too, so
change your answers with `piton tracker connect`. An earlier, wider answer doesn't come back by itself.

**Switching and disconnecting keep your items.** Connecting another tracker ends the connection to the first. The links between
your items and its issues are kept, and used again when you connect it again. Once items can wait
for issues, which comes later, one that waits for an issue of a tracker that isn't connected goes on waiting and says so: connect
that tracker again, add the issue again when the tracker you use now is on the same server, go on without it, or remove it.

**What can't be connected:**

- **A Linear team by its name or key,** since either can come to mean another team. Put the team's ID into `team`: in Linear, open
  the team, press ⌘K, and choose *Copy model UUID*. `/project-setup` writes the name, so change it after that.
- **A tracker whose token's variable Piton can't tell,** because its MCP server isn't set up in `mcp.json`.
- **A project with neither a remote nor a commit,** or with a remote Piton can't show you ([above](#the-forge-and-github-enterprise)).

On GitHub Enterprise, Piton asks about the server too, as above. Connecting doesn't answer that, nor the other way around.

### Integrations

Piton runs mise, fnox, and tailscale when they're there and works without them. Each has an `[integrations.<name>]`
table:

- **Unset `enabled`:** used when its command is installed, off otherwise. A Mac with neither works with both off:
  pi gets the login shell's environment, and only this Mac connects.
- **`enabled = false`:** off.
- **`enabled = true`:** used, and an error when it isn't installed: piton never runs it, the apps' Settings show a
  warning on the setting, and each operation that needs it fails with an error naming the setting (a launch or a
  worker for mise; every launch for fnox; remote access for tailscale).

Remote access has no switch of its own: the apps are served on the tailnet exactly while Tailscale is used.

The daemon decides each integration's state when it starts, so changes apply after a restart. `piton setup check`
requires only pi and lists the integrations with their state.

### Notifications

Piton tells you when a session finishes, asks something, fails, or can't start, or when a worker wasn't deleted (what is
told when is in docs/design.md, "Notifications").

- **On your Mac,** the Piton app shows notifications itself while it's open, with nothing to set up. Nothing leaves your
  Mac, or the connection to the Mac Piton runs on. macOS asks for permission once; to silence them, use its settings.
- **Push notifications** reach your iPhone, iPad, and Macs, also while Piton is closed there. They're off by default,
  since their text passes through a relay and Apple. Turn them on in Settings › General › Notifications, or with
  `[notifications.push] enabled = true`, and give a relay's address. Each device then asks for permission the next time
  Piton is open there. Every device gets them the same way, and your Mac shows only these. Turning them off keeps the
  address.
- **While you have the session open,** a notification waits 2 minutes. When you used that device meanwhile, you saw it, and
  nothing is sent. Otherwise it goes to all your devices. A question you leave unanswered is always sent, 2 minutes after
  it was asked or, when you were still there then, after you left.
- **What you can do from one:** Yes or Go to Chat when something needs your approval, Reply when a run finished, and Go to Chat
  for any other question. Yes allows what was asked, once where that's offered: for a change or a save it writes
  the files the notification names. It never saves a rule or a sandbox entry. To deny, go to the chat, where you can say why. When the question times out or is answered elsewhere, its notification goes, and a late Yes
  does nothing.
- **An Epic's or a parent Task's chat** notifies you when all its work is finished, when it needs you, and when its agent has
  important news. While it only handles its Tasks' messages, it's marked unread and notifies no device.
- **Unread sessions** have a red bell in the session list, with push off too: one finished, asked something,
  failed, or couldn't start, and you haven't opened or answered it since. The session picker (⌘T) lists them first.
  **Mark as Unread** (a session's or chat's menu, ⌘K, a swipe from its leading edge on touch, or a shortcut you bind to
  `app.mark_session_unread`) puts the bell back, to keep a session for later. It closes the session on that device, and
  notifies none.
- **The number on Piton's icon** is how many sessions are unread; on an iPhone or iPad, only while push is on. On a device
  where Piton is closed it can lag behind until you open it.
- **`[notifications.push] relay`** is the one thing the daemon knows about pushing: an address every push goes to.
  The relay there (`relay/README.md`) serves one Piton's apps, has the key Apple asks for, and hands them to Apple. Changes apply
  at once.
- **On your own Mac,** for a Piton you installed from it: `mise run relay:install` once in the checkout, and the
  address `http://127.0.0.1:7360`. The relay then runs whenever you're logged in, as the daemon does. A relay anywhere else needs `https`.
- **When something isn't pushed,** the daemon's log says why: no relay is set, it can't be reached, or it refused.
- A push notification's text (titles, replies, what a dialog asks) passes through the relay and Apple.

### Flags

Flag a session or chat to come back to it, with a note about why: ⌃F, or **Flag…** in its menu or ⌘K. The panel has
your flags and the note under them: type the note if you want one, then ⌘1 to ⌘9 or a click takes a flag at once, or choose one with
↑ and ↓ and press ↩. ⇧↩ adds a line. The flag stays until you clear it, whatever happens in the session, and it's the same on
all your devices. The agent never sees it. To change or clear it (⌘⌫), open the panel again; over the prompt box, click the
note to edit it in place, or × to clear.

The flag and its note's first line show on the session's card and in Switch Session (⌘T), which lists stopped sessions
too while they're flagged, and searches their notes and flags' names. The card's tooltip and the open session
have the whole note.

**Your flags.** You start with Needs Decision (orange), Needs Review (purple), Monitoring (blue: done and in use, but you're
watching it), and On Hold (gray). Change them, remove them, or add your own in Settings › Sessions › Flags, or in `config.host.toml`, which has only
what differs:

```toml
[sessions.flags]
blocked = { name = "Blocked by Someone", short = "Blocked", color = "red", priority = "low" }  # added
on_hold = { name = "Paused", color = "yellow" }  # changed
monitoring = false                              # removed
```

- Drag them in Settings to change their order, which ⌘1 to ⌘9 follow, or list their keys: `flag_order = ["needs_review",
  "blocked"]` in `[sessions]`. The ones you don't list come after: the default ones, then yours in the file's order.
- `priority` is where ⌘T lists the sessions with the flag. The unread ones are always first; then `high`, then `normal`
  among the sessions without a flag, and `low` at the end. Needs Decision and Needs Review are `high`, On Hold is `low`, and
  a flag that doesn't say is `normal`. The session list keeps its order.
- `short` is optional: what cards and ⌘T call the flag, up to 16 characters.
- The colors are `red`, `orange`, `yellow`, `green`, `blue`, `purple`, and `gray`, as your theme draws them (Settings ›
  Appearance › Component Colors changes each).
- `on_hold` is the flag's key: up to 48 lowercase letters, digits, `_`, and `-`. Sessions and shortcuts keep it, so a new name
  or color shows everywhere at once. Settings makes the key from the name you type.
- When you remove a flag that sessions have, Settings asks what they get instead: another flag, none, or their note alone
  under a gray flag. Removed in the file, they keep the note.
- Each can have a shortcut, in Settings › Keyboard or as `"command+1" = "app.flag_session_as.on_hold"`.

**A flagged session doesn't disappear unnoticed.** Stopped, it stays in the list instead of folding away. Before its worker is
deleted you're told what you flagged, also when an agent deletes it and `delete_worker = "allow"` would answer; `piton worker
delete` refuses without `--force`. Archived, it's in the project's History with its flag.

### Filtering the sidebar

Type in the field over the session list (⌥⌘F) to keep only what matches: titles, projects, workers, issue numbers, flags and their
notes, and the names of Epics. What was said in conversations is Search Sessions (⇧⌘F).

**Filters.** Type the name of one, such as `proj`, and a dialog lists its values with how many sessions each would show; `proj bil`
narrows them. A value's own name works too: `need` opens Agent on Needs input. For all the filters, press ⌥⌘F again in the field,
or the funnel.

| Filter | Values |
| --- | --- |
| Project | your projects |
| Agent (`status` finds it too) | Needs input, Failed, Working, Idle, Stopped: what the agent is doing, whatever the card says |
| Stage | Planning, Implementing, Blocked, Ready, Shipped |
| Flag | any, one of yours, or none |
| Unread | Unread, Read |
| Draft | with or without unsent text in the prompt box |
| Last Activity | today, the 7 days before, older |

Several values of one filter show more; several filters show less. In the dialog:

- ⇥ checks or unchecks the row and goes to the next. ⇧⇥ right after takes that back; elsewhere it unchecks the row and goes up.
- ↩ selects the row and closes. Once you checked something, it only closes.
- Esc goes back to all the filters, and from there closes. ⌘W closes at once. What you checked stays.
- When typing opened it, the last row looks for what you typed instead, for a title that starts with a filter's or a value's name.

With no dialog open, ↑, ↓, and ↩ go through the sessions left and open one. Esc clears the text, then the filters, then goes back to the
prompt box. ⌫ or ⌥⌫ before any text removes the last value, and ⌘⌫ clears the filters with the text.

**While a filter is on,** a line under the field says how many sessions show, and how many of the hidden ones are unread or need you. Next
and Previous Session go through those shown. An Epic stays, dimmed, over a matching session of it. The session you're in keeps its place
when it stops matching, with a dashed outline, until you open another. Your filters are remembered on each device; the text isn't.

### Status

A session's card, an Epic's row, ⌘T, and the Work widget say how it's doing in a word: where its work stands, else what its agent is
doing. The dot beside it says by its color whether the agent runs, needs you, or is idle (gray).

| Key | Word | When |
| --- | --- | --- |
| `starting` | Starting | a new session for an issue, until its workflow starts |
| `planning` | Planning | until the agent starts building |
| `implementing` | Implementing | implementation, reviews, fixes, conflicts |
| `blocked` | Blocked | the agent stopped, and other work has to finish first |
| `ready` | Ready | the result is reviewed and reported |
| `shipped` | Shipped | merged, or an Epic completed |
| `canceled` | Canceled | the work was given up |
| `working` | Working | the agent runs on Ready or Shipped work, or on no workflow |
| `idle` | Idle | the agent waits for your next message |
| `needs_input` | Needs input | the agent asks you something |
| `stopping` | Stopping | the session is being stopped |
| `stopped` | Stopped | no agent runs |

Change the words in Settings › Sessions › Status Labels, or under `[sessions.status_labels]` in `config.host.toml`: up to 20
characters each, on every device at once. Agents, logs, and your tracker keep their own.

**Blocked work.** When an agent records that its Task or Epic needs other work first, or finds that on your tracker, the card
says Blocked while the agent is stopped, and the Work widget names what it waits for. Once the last of it ships or is canceled,
Piton tells the agent, which goes on, or tells you when the work waits for you. Work in Piton is known at once; what's finished
elsewhere, or merged on GitHub by hand, is noticed within about five minutes. Tell the agent to continue anyway, and the card
says so no more until something new blocks the work.

**In the Work widget,** the first row says the same word as the session's card, and opens the issue on your tracker. Under it are
what blocks the work and what it blocks, an Epic's Tasks, and the items the session took up before. Each says where that work
stands. A click opens its session in Piton when it has one, and the ↗ beside it the tracker; without a session the whole row opens
the tracker.

**On your tracker.** Piton keeps where each Task and Epic stands, also with no tracker, and writes the matching Status to GitHub or
Linear itself: In Progress; In Review while the pull request of Ready work is open; Done once it shipped; Canceled. It uses the
token your tracker's MCP server authorizes with, which needs to be allowed to change items (on GitHub, Projects). Work you
haven't started keeps the Status you give it. When you set Done or Canceled on the tracker, the work is finished in Piton too;
any other move stays until Piton has another Status to write, such as In Review when the pull request opens. A Status that
couldn't be written shows as a warning in the Work widget, with why, and Piton tries again.

### Models

The apps and `piton start` use the same new-session defaults. Set them in the global `config.toml`, then
override just the keys that differ in a parent folder or project. Without configuration you get a new worker
and the sandbox. An explicit checkout or runtime wins: `--source` or `--new-worker`, `--host` or `--sandbox`.
A worker path selects that worker unless you explicitly choose another checkout. The same applies to `--draft`.

```toml
[sessions.defaults]
checkout = "new_worker"   # or "source"
runtime = "sandbox"       # or "host" in your own files
models = "openai"

[models.profiles.openai]
main = "openai-codex/gpt-6.3-astra:high"
reviewer = "@main"
titles = "openai-codex/gpt-6-luna:off"

[models.profiles.mixed]
main = "claude-code/opus:high"
reviewer = "openai-codex/gpt-6.3-astra:xhigh"
titles = "claude-code/haiku:off"
```

These choose a new session's models. After that, a session keeps the model and thinking level it runs with, as you
last set them, through stops, daemon restarts, and new conversations. A chat can follow the defaults instead (below). If that model becomes unavailable (its provider
is logged out, for example), the session stays on it and its next prompt fails with pi's error. Pick another model
for the session to continue.

### Gates

Gates are the workflow's approval points: `plan` (a Task's plan approval), `submit` (commit, push, pull request), and
`ship` (merge, Done, cleanup). Each is `true` (the agent waits for you there) or `false` (it goes on without asking). Unset
ones keep today's behavior: a plan waits only when its issue carries the plan gate label, and submitting and shipping
wait for you.

```toml
[sessions.defaults.gates]
plan = false
submit = false
ship = true   # show me the PR, then I'll say "ship it"
```

Each gate inherits on its own, the global file overridden by the project's. A repository's committed `false`
counts only once you trust the repository. The new-session flow starts from these defaults and you can change them
there, in a session's prompt box, or in a chat's: a chat keeps its own until you change them. In a prompt box they're
one control naming the gates that ask you ("Gates: Plan & Submit", "Gates: All", "Gates: None"; on an iPhone, how
many ask); it opens a switch per gate (⇧⌘G), and a gate that goes on without asking shows a warning symbol beside its
switch. The agent never changes its own. An issue labelled for plan approval still waits whatever `plan` says.

In an Epic's or a parent Task's chat, `ship` decides what happens once all its Tasks are closed: the agent asks you
whether to complete it, or completes it on its own, merging its umbrella branch when it has one. `ship = false` in the
defaults doesn't reach these chats: turn Ship off in the chat itself, or say so when you ask an agent to start the Epic.
Its Tasks have gates of their own.

For example, put just `[sessions.defaults]` and `checkout = "source"` in your dotfiles project's
`.piton/config.local.toml` to keep using the global runtime and profile. To choose models without naming a
profile, **instead of** `models = "openai"` write:

```toml
[sessions.defaults.models]
main = "openai-codex/gpt-6.3-astra:high"
reviewer = "@main:xhigh"
```

The nearest `models` replaces the whole selection. Profile definitions merge by name, not by role. Each role is
optional. Main and fixed reviewer choices take `provider/id` and an optional `:thinking` level. If a provider name or model ID contains `/`,
Piton matches the longest enabled provider name. Picking a model in the app selects that exact provider and model.
If Pi loads another provider during startup and the name now means something different, Piton stops before
sending the first prompt. Pick the exact model and retry.
Main and titles default to pi's own selection. Titles also accepts a bare pi model pattern; qualify it to avoid another provider's
first match. Settings › Sessions edits the global defaults and profiles: Models takes a profile or models of its own, and
Model Profiles names, changes, and removes them, each in its own file. A profile the global defaults name can't be renamed
or removed while no other global file defines it, since new sessions would fail to start. A project's files that name it
aren't checked. A model whose id has a colon (`openrouter/x:free`) is saved with a level, because the file reads what
follows the last colon as one. An omitted reviewer or `@main` follows the session's **current** model and thinking at each review.
`reviewer` takes one name, or a list with one name (`reviewer = ["@main:high"]`), which means the same. Reviews run one
reviewer for now, so a longer list is an error in that file, as a misspelled level is: Piton says so and doesn't quietly
use the first. Changing the profile in Settings writes the name without the list.
`@main:high` pins only the level. A fixed reviewer without a level uses pi's default. A review tool's explicit
model wins for that call. A reviewer can use standard providers and enabled extension providers, including
Claude Code. Piton uses the same lookup as titles to find the file that registered the selected provider.
Only that provider extension joins the reviewer's read-only tooling. The file must register the provider
on its own at startup. If it is missing or multiple files register the provider, choose another reviewer
or fix the extension settings and reload pi. If the provider would send the review to a different address
after sign-in, Piton stops the review. Piton does not write pi's settings.

The prompt box has one model control, labeled with Main's model and level. It opens an overview: a row per agent
(Main, Reviewer) with its model and its thinking level, then your profiles. Choose a model or level to open its list;
picking one returns to the overview, so you can change Reviewer's model and then its level in one go. ↑↓ move between
rows, ←→ between a row's model and level, ↩ opens a list, picks in it, or applies a profile (and closes). In a list,
type to search models, ⌘↩ picks and closes, and ← or Esc goes back. Esc on the overview, ⌘W, or a click outside
closes it. In a chat, a Default row comes before the profiles. A profile applies all of its choices, to a new prompt or a running session alike (a running session keeps
its title, and a profile naming a model that session can't use is shown but can't be chosen); the highlighted one
shows what it sets for each agent.

A chat's prompt box has the control too, before its first message as well. A chat follows `[sessions.defaults] models`
until you choose something else: the overview's Default row is then checked, and names the model the default is now. When you change the default, the chat takes it (models, thinking level, and
reviewer) at its next new conversation or when its session resumes, never in the middle of a conversation; until then
the row says it's still to come. A parent's chat keeps one conversation, so it takes the change when it resumes. What the
default leaves unset is pi's own default, as for a new session. Choosing a model, a level, a reviewer, or a profile
makes the whole choice the chat's own, with the other parts as they were shown: every session it runs (after a new
conversation, a stop, or a restart) uses it, whatever the default becomes. Choose Default to follow again, from the next
turn. A parent's chat that an agent started for you follows the default unless you named a profile, model, or thinking
level, and a Task's session that becomes its parent's chat keeps its models as the chat's own.

Drafts keep their choices; changing defaults doesn't retarget them or change an existing session that isn't a chat's. A live reviewer edit applies next review, not during a report correction.
If title generation fails, the overview has a Titles row: change the saved title model there before retrying.

A repository's committed `config.toml` can set checkout or sandbox, never host. Its model selections and profiles
are grants subject to repository trust. Only your own files may default to host: the global ones, a folder's above the
project, or a `config.local.toml` that Git doesn't have ([whose a file is](#repository-trust)). In a `config.local.toml`
that's a link, or in a project without Git, Piton refuses host, models, profiles and trust reconfirmation.

A title run loads only the extension that provides its model, so an extension provider (`claude-code` from
pi-claude-code) works and nothing else of yours loads. It runs where the project's sessions run: the same runtime,
environment, credential proxy, and sandbox, and the project trust you decided. Nobody is asked about a host the
sandbox's network doesn't allow: the run's connection is refused and logged. A title that fails or doesn't finish
within 30 s (launch, provider lookup, and the model's answer together) is an error the app shows; there's no
fallback title. Finding the model's extension loads all of yours once (a few seconds), then is cached until pi's
settings, `models.json`, packages, or extensions change: a first title takes about 10 s, later ones about 4.

### Chats

Chats are standing conversations the daemon keeps: one for the app, one per project, and one per Epic or parent
Task (see "Chats" in [design.md](design.md)). The Assistant runs sandboxed in Piton's own folder,
`$XDG_DATA_HOME/piton/chat` (`~/.local/share/piton/chat` by default); a project's, sandboxed in the project's source
checkout; a parent's, in the parent's worker (made from its item when there's none), in the project's default
runtime. Their pi sessions never appear in the session list or a project's history: the apps show each chat as one
conversation. The apps have the Assistant beside New Session, over the sidebar, which lists every favorite project with its chat (even with nothing
running), every project with sessions with its chat, and each Epic's or parent Task's chat at the head of its group; ⌘T lists every chat. A project you choose
for New Session that Piton has never worked in opens its chat first.

**A chat belongs to its project,** with its conversation, its memory, and its searchable history, and not to the folder:

- **Recommended:** keep each project in a folder of its own.
- **When you put another project's repository into the folder,** that project has chats of its own, also for an Epic of the
  same name. The first project's stay listed under it, and you can read them, but they don't start or resume, and say why. Put the
  first repository back, and its chats go on where they were.
- **What Piton doesn't separate:** two repositories it can't compare, such as a shallow clone or one without commits. It takes
  them for one project ("When you move or replace a project", under "Repository trust"), so the chat goes on with its memory and
  history. Give such a repository a folder of its own. Clearing the chat's context isn't enough: its memory stays, and so
  does what its agent can search.
- **A chat that's running when you replace the folder's repository** keeps running, as every session does. Stop it first.
  Until its own repository is back, all gates its project's settings decide ask you, and its agent can't save to its memory
  or search its history.

`[chats]` sets how each kind runs, per key, nearest file first; the Assistant reads the global `config.toml`, the
others their project's chain. Settings › Chats edits the global files. The values below are the defaults:

```toml
[chats.assistant]       # and [chats.project]: the same keys
idle_gap = "30m"         # a prompt after this gap starts a new session first
context_budget = "window"  # or a number of tokens: past it a settled session starts a new one, and a long run's
                         # earlier steps are summarized; "window" leaves it to pi's compaction near the model's window
carry_over = { exchanges = 2, message_length = 2000 }
timestamps = true
history_search = { enabled = true, results = 5, result_length = 400 }
memory = { budget = 1500, write_mode = "save-explicit" }   # autonomous | save-explicit | always-ask | manual

[chats.workstream]    # one session with pi's own compaction: no rotation, carry-over, or history keys
timestamps = true
memory = { budget = 1500, write_mode = "save-explicit" }
```

The Assistant's or a project's chat starts a new pi session after the idle gap, past a context budget in tokens, or when you clear
its context; with `"window"`, a long discussion keeps its conversation, and pi compacts it near the model's window; the sessions before stay searchable for the chat's agent. Each chat's essential memory is a small file in
the state folder (`chats/<id>/memory.md`), edited from the apps and by the agent as its write mode allows; past its
budget it still loads, with a warning, and the agent can only shrink it. Carry-over, timestamps, and the write mode are
the chat extension's to apply.

#### What each chat's agent does

- **The Assistant** helps with Piton: how it works and how to configure it, from Piton's MCP server (below) and its
  docs. It loads no workflows and touches no repository; it explains the workflows when you ask.
- **A project's chat** is the project's agent: it discusses what to build and whether it's worth it, files the work,
  and starts sessions for it, fire and forget: it doesn't follow or manage them. The sessions implement, not the
  agent. By default it writes nothing in the repository outside `.piton/.local/`; ask it for a small change and it
  commits that directly. This is an instruction to the agent, not a sandbox rule.
- **A thread** is any session at the project's source (Source in New Session): a focused project chat, many at once,
  for discussions with no work done. It's an ordinary session (named from its first message, renamable, one pi
  session with pi's compaction, the runtime you choose), with the project chat's role, the project chat's memory
  (one memory, shared), and the same power to start sessions, fire and forget. A session in a worker is a session.
  Threads sit under the project's chat in the sidebar, newest first; a stopped one is in the project's History.
- **An Epic's or parent Task's chat** runs its workflow: it shapes the plan with you and, once you accept the Task
  list and ask, drives it: starts the Tasks, answers their questions or brings them to you, starts what each
  finished Task unblocks, and finishes the parent.

The project's agent and threads take your own instructions, each its own files, from any `.piton/` level (the global
folder, parent folders, the repository), each with a `.local.md` file that isn't committed:

```text
PROJECT_AGENT.md          # replaces Piton's role text; the nearest level's wins (its .local.md first), never combined
APPEND_PROJECT_AGENT.md   # added after the role; every level's, farthest first
THREAD.md                 # the same, for threads
APPEND_THREAD.md
```

With `PROJECT_AGENT.md` or `THREAD.md`, one line of Piton's stays: the agent starts sessions, and they implement. A
project that works only at the source can replace the thread's role with its own. Edits apply on the next message. Names are exact, as pi's own `SYSTEM.md` and `APPEND_SYSTEM.md` are. An Epic's chat has no such
file: its workflow and your Project Policies (`POLICIES.md`, with a personal `POLICIES.local.md`) instruct it.

#### Agents start sessions

A project's chat, an Epic's or parent Task's chat, and any session (a thread, or a session in a worker such as a Task's)
start sessions you ask them for: "file this bug and start a worker for it", "start #427", "start the first two Tasks, the second with a plan gate". The agent names the work (a
tracker item, or a prompt) and the settings you mentioned (a model profile or model, thinking, gates); the rest is
the project's default, and Piton decides the worker (the item's own when it has one), the first prompt, and the base
branch, as for the apps. An Epic's item starts the Epic's own chat. Started sessions run in the background, listed
under their Epic, in the project's default runtime: the agent can't choose the host. The Assistant has no project
and starts nothing. Only an Epic's or parent Task's chat follows what it starts; the project's chat and sessions
start work and forget it: what they start has no parent to report to (it can still write to them, below). They hear only
when it couldn't start.

```toml
[sessions]
max_working = 8         # sessions working at once before an agent's start is refused

[sessions.permissions]
# ask (the default), allow, or deny; the nearest file that sets one wins
start_session = "ask"    # an agent starting a session you asked for
delete_worker = "ask"    # an agent deleting a worker; one with uncommitted or unpushed work or flagged sessions asks you even when allowed
```

On `"ask"`, the agent asks you, showing the work, where it runs, and its settings: once, for this chat or session (until
the daemon restarts), always in this project (`.piton/config.local.toml`), everywhere (the global `config.toml`), or
deny. Telling a chat to drive an Epic, it can ask for that permission up front, so you answer once and leave. A
repository's committed `"allow"` counts only once you trust the repository.

**When a start fails** (the worker can't be created, pi doesn't launch), you're notified and the session is marked
unread: at once for a session you started, or when only you can settle it (trust, protected files, a setting). A session
an agent started is that agent's first, whichever agent it is: it's told why, and may retry it once in the same
session. You're told when that fails too, or when it hasn't retried within 5 minutes. With `start_session = "deny"` it
can't retry. A session you stop while it starts tells no one.

`max_working` guards against an agent starting sessions in a loop; it isn't a limit on open work. It counts the
sessions working right now (running a turn, or being created), whoever started them, yours included. Sessions that are
idle or waiting for your answer cost nothing, however many there are. While the count is at `max_working`, an agent's
start (a Task, a prompt, or an Epic) is refused with the working sessions listed, and the agent tells you; it starts
more when some finish. Your own starts, from the apps or the CLI, are never refused.

The folder whose files set `max_working` counts on its own. With `4` in the global `config.toml` and `12` in
`~/work/.piton/config.toml`, a start in a project under `~/work` counts only the sessions working under `~/work`,
against 12; a start anywhere else counts the rest, against 4. A project's own value makes it a pool of its own. A
repository's committed value is the team's default, and its `config.local.toml` overrides it; it counts without trust,
since a cap only limits.

#### Agents message each other

Agents talk in three ways, each only through Piton's daemon:

- **Parent and child:** an Epic's or parent Task's chat is its Tasks' manager. A Task writes to it (`send_message
  to=parent`) and hears from it; the daemon reports the Tasks' events to it. Only a manager is a parent: a session
  the project's chat or a thread started has none.
- **Any agent of the same project:** when you ask, an agent writes to any other agent of its project (`send_message
  to=agent`): the project's chat, a thread, a session, or an Epic's chat. `list_agents` names them with their
  addresses (`project`, `chat:4`, `session:87`). A thread and the project's chat talk this way.
- **Across projects:** not yet; the addresses are already global, so it can come later with its own safeguards.

The same goes for the items Piton keeps, with their comments and documents: an agent gets its own project's from Piton, and no
other's. When work waits for an item of another project, its agent learns only whether that's finished, not what it is. Keep
each project in a folder of its own, and run agents in the sandbox. This is about what an agent asks Piton for: which files it
may read, also in your other projects' folders, is the sandbox's to say ("Sandbox").

An agent can also read what was said in another agent's conversation, and search it (`read_conversation`,
`search_conversation`): any agent of its project, running, stopped, or archived. It sees your messages and that agent's,
with their times, but no tool calls or their output. The other agent isn't started or told.

When you delete a session or a chat for good, the messages other agents sent it go too, also ones it hadn't read yet.

#### Agents work with your items

In every session of a project, an agent has tools for the project's items, the work Piton keeps itself (`P-12`), with or without a
tracker. They answer at once:

| Tool | What the agent does with it |
| --- | --- |
| `find_items`, `read_item` | finds items, and reads one with its comments and what blocks it |
| `create_item` | adds one to Backlog or Todo |
| `change_item` | changes its words, state, Priority, parent, labels, blockers, and place |
| `comment_on_item`, `edit_item_comment` | comments, and corrects an agent's comment |
| `set_item_stage` | says where started work stands |
| `waive_item_blockers` | goes on although something blocks it |

- **Your words stay yours.** An agent can't edit your comment. When it replaces a title or a text, it has to have read the newest one.
- **Some things need your word:** finishing a Task that was worked on here, unless its merge did, going on despite a blocker, and the
  label that makes a plan wait for you. An Epic, or a Task with subtasks, an agent can finish itself once nothing of it is on its way to a merge. The agent passes on that you said so, and a state you decided shows as yours in the item's history.
- **Agents can't** accept a list of Tasks, share an item, or delete one.
- **Your permission rules decide about these tools** as about any other. To let agents read without asking, and to be asked before
  each change:

  ```toml
  [tools.permissions]
  allow = ["find_items", "read_item"]
  ask = ["create_item", "change_item", "comment_on_item", "edit_item_comment", "set_item_stage", "waive_item_blockers"]
  ```

  To decide only what needs your word yourself, put `change_item` and `waive_item_blockers` under `ask`.

### Your project's apps

These are the apps your project makes, not Piton's own on your Mac, iPhone, and iPad.

An agent can run your project's app from its own checkout, with a seed it wrote for the change, so you can try the change
without setting anything up. The project's configuration says how, once for each app:

```toml
# .piton/config.toml
[apps.web]
prepare = "pnpm install"                    # once, before the first seed
seed = 'pnpm db:seed "$PITON_SEED"'         # before every start
start = 'pnpm dev --port "$PORT"'           # the only key an app can't go without
ports = ["PORT"]                            # variables that each get a free port
url = "http://localhost:$PORT"              # on this Mac: localhost, *.localhost, 127.0.0.1, [::1]
reload = "touch src/main.ts"                # for an app that doesn't take changed code by itself
stop = "pnpm db:drop"                       # what's left to do; Piton ends the processes itself

[apps.desktop]
start = "make run"                          # finishes once it launched the app
stop = "make quit"                          # needed then: Piton can't end what macOS launched
app = "build/Desktop.app"                   # what Open opens while the app runs on the host
needs_host = true                           # it can't work in the sandbox: a start asks you
once_per = "mac"                            # one at a time on this Mac; unset: one per checkout
timeout = "20m"                             # for each step; unset: 10m
```

A Mac app needs no commands: name its Xcode project and scheme, and Piton builds it, opens it, and shows each change as the
agent saves it.

```toml
[apps.mac]
xcode = { project = "Desktop.xcodeproj", scheme = "Desktop" }   # or an .xcworkspace
seed = 'scripts/seed.sh "$PITON_SEED"'                          # the other keys work as above
```

- **`xcode`** stands in for `start`, `ready`, `reload`, `url`, and `app`. It also takes `configuration` (unset: `Debug`) and
  `arguments`, more arguments for `xcodebuild` (`["-allowProvisioningUpdates"]`). Your project's code and settings don't
  change: what Piton needs is on the build's command line, and it builds into `.build/piton-apps/` in the checkout, which
  Git ignores by itself.
- **A saved change shows in under a second** when it's in the body of a SwiftUI view that's on screen, or in what that view
  calls of its own. The app keeps its state.
- **Any other change is built, and the app opened again,** once saving pauses: a new file or property, AppKit code, a view
  that isn't on screen. Code that doesn't compile leaves the app as it was. The Apps widget says which happened and why.
- **It doesn't take your focus.** The app opens behind the one you're in, and opens again in front only when it was in front.
- **It always runs on the host,** so a start asks you (below). Quitting the app does what Stop does.
- **Images, other resources, and the project itself** aren't followed: the agent's `reload_app` builds them.
- **An app with the App Sandbox** works, but each change is built: the App Sandbox keeps hot reload out. When such an app
  ends, Piton can't tell whether you quit it or it crashed, so it shows as failed and says so.
- **For an app that supports only macOS 26 or later,** an API newer than its oldest macOS isn't reported here: your project's
  own builds do that.
- It needs Xcode, not only its command line tools. Hot reload uses private parts of SwiftUI: when an update of macOS or Xcode
  changes them, every change is built instead.

The keys that describe an app:

- **`ready`** says how Piton tells that the app is ready: `"url"` (its `url` answers; the default when there is one),
  `"exit"` (`start` finished, and what it launched keeps running; the default otherwise, and it needs `stop`), or
  `{ output = "Listening" }` (`start` printed the text).
- **`reset`** puts the running app back to its seed. Without it, Piton stops the app, seeds, and starts it again.
- **Every command** runs at the checkout's top folder in the shell pi uses, with the session's environment and:
  - `PITON_SEED`: the seed file's path, when the agent gave one. It's a file of the checkout or of the project's
    `.piton/.local/`.
  - `PITON_APP`: a name unique to each run of the app, such as `web_3fa9c1d2`, for a database of its own.
  - the variables of `ports`.
- **Levels** merge per key, so your `config.local.toml` can change one key of a committed app. It's read from the project's
  own checkout, never from a worker's copy: an agent changes it only with your approval, and a branch that changes it is
  tried once it's merged.

**What you do.** Ask an agent to run the app. The session's Apps widget shows each app it runs with its state and address, and
Open, Reset to Seed, and Stop; the same actions are in the session's menu and ⌘K. Open is only on the Mac that runs Piton,
where the app is. One that failed shows why.

**The sandbox and the host.** An app runs in its session's sandbox. A dev server listens on TCP, which the `standard` profile
allows (`allow_tcp_listening`). One that needs the host, or that the agent asks to run there, asks you first:

- **Allow once**, **Always allow**, or **Deny**. Always is kept for this repository, this app, and exactly the settings you
  were shown: when one changes, you're asked again. No configuration file can allow it.
- **It goes with your trust in the repository.** What counts as the same repository is the same as
  [for trust](#repository-trust): work in it doesn't ask again, and a fresh clone in its folder does. `piton trust reset` and
  `piton trust deny` end it, and so does trusting another copy of the project in its folder. An app that runs by it is stopped
  then. One you allowed once goes on.
- **Only once:** in a repository you don't trust, and in a worker Piton didn't make, you can allow an app once at a time. To
  always allow it, trust the repository, or make the worker with Piton.
- **It's trust in the project's agents.** The app's commands are protected, but what they call (your scripts, the app
  itself) is code in the agent's checkout, which it can change. Always allow lets it run that on the host without asking. So
  use it for projects whose agents you'd let run commands on the host, and Allow once for the others.
- In a session on the host, its apps run on the host too, and `[tools.permissions]` rules decide whether the agent may
  start one (`start_app`), as for any tool.

**One at a time.** Each app runs once per checkout, and one with `once_per = "mac"` once for the whole project.
An agent whose start finds it taken is told who holds it, and taking another session's place asks you.

**When they end.** With their session, before its worker is deleted, and when Piton quits or restarts: `stop` gets up to
20 seconds, then the processes end. After a crash, Piton ends what was left as it starts again, and runs `stop` when the
project's folder, or the worker Piton made, still has the same repository. Otherwise only the processes end: close an app
that `start` opened yourself. A worker you made by hand goes by its place alone.

An app's output stays in memory, for its session's agent only.

To look at something itself, an agent opens [an iOS app](#ios-apps-in-a-simulator) or [a page](#web-pages-in-a-browser) of its
own. Closing that (`close_screen`) leaves the app you're trying running: only `stop_app` ends it.

### Credential proxy (fnox, experimental)

With [fnox](https://fnox.jdx.dev/guide/proxy)'s credential proxy, pi never holds your secrets: its environment has
placeholders, and fnox, outside the sandbox, puts the real values (read from 1Password or another secret store) only
into the requests its rules allow. An agent that reads `GITHUB_PERSONAL_ACCESS_TOKEN` gets `fnox_proxy_...`.

When fnox is used (`[integrations.fnox]`) and a fnox config with a `[proxy]` table applies to the workspace, every session,
sandboxed or on the host, starts as `fnox --non-interactive proxy run --no-sandbox -- <the usual command>`. fnox uses
the global `~/.config/fnox/config.toml` and its files in folders outside Git above the workspace; its files in a Git
repository only once you trust them ("fnox files in a repository", below). Where no `[proxy]` applies, launches run without it. `--no-sandbox` turns fnox's own sandbox off: Piton's applies.

A global config for a Mac whose secrets live in 1Password:

```toml
# ~/.config/fnox/config.toml
[providers.keychain]
type = "keychain"
service = "fnox"

[providers.op]
type = "1password"
token = { secret = "OP_SERVICE_ACCOUNT_TOKEN" }  # a service account (below)

[secrets]
OP_SERVICE_ACCOUNT_TOKEN = { provider = "keychain", value = "OP_SERVICE_ACCOUNT_TOKEN", env = false }
GITHUB_PERSONAL_ACCESS_TOKEN = { provider = "op", value = "op://Agent/github-token/credential", env = false }
GH_TOKEN = { provider = "op", value = "op://Agent/github-token/credential", env = false }   # the same token, for gh
CLAUDE_CODE_OAUTH_TOKEN = { provider = "op", value = "op://Agent/claude-token/credential", env = false }

[proxy]
egress = "permissive"   # fnox's default, "strict", refuses every host without a rule: pi's model provider,
                        # web fetches, installs. Use strict with `allow_domains` if you want an allowlist.
max_body_bytes = 128000000   # 128 MB, Anthropic's own limit. fnox's default, 10 MiB, fails sessions with
                             # screenshots (below).

[[proxy.rules]]
secret = "GITHUB_PERSONAL_ACCESS_TOKEN"
domain = "api.githubcopilot.com"   # the GitHub MCP server (`Authorization: Bearer ${GITHUB_PERSONAL_ACCESS_TOKEN}`)
header = "authorization"

[[proxy.rules]]
secret = "GITHUB_PERSONAL_ACCESS_TOKEN"
domain = "api.github.com"          # the workflows' GitHub API calls, with the MCP server's token
header = "authorization"

[[proxy.rules]]
secret = "GH_TOKEN"
domain = "api.github.com"          # gh
header = "authorization"

[[proxy.rules]]
secret = "CLAUDE_CODE_OAUTH_TOKEN"
domain = "api.anthropic.com"
header = "authorization"
placeholder = "sk-ant-oat01-placeholder"   # claude checks the token's shape
```

- **A service account, not the desktop app.** The 1Password app asks for approval for each new process, so a session
  the daemon starts while you're away would wait for it. A [service account](https://developer.1password.com/docs/service-accounts/)
  with access to one vault (`Agent` above) needs no prompt: store its token in the keychain once (`fnox set --global
  --provider keychain OP_SERVICE_ACCOUNT_TOKEN`, which prompts for it), and fnox reads it at each launch (4-5 s). With several 1Password
  accounts and the desktop app, set `account` on the provider, or `op` asks which one.
- **Claude subscription.** `claude setup-token` makes a long-lived token for scripts; with it in
  `CLAUDE_CODE_OAUTH_TOKEN` behind the proxy, the claude binary (and pi's claude-code models) work without reading the
  keychain. In a sandboxed session, the `pi-claude-code` preset (Sandbox, below) gives pi's `claude` what it writes.
- **`gh`.** `gh auth login` keeps its token in the keychain, which stays closed to the sandbox, so in a sandboxed
  session `gh` goes out without a token. `gh` reads `GH_TOKEN` before its own login: declared as a secret with a rule
  for `api.github.com` (above), it gives `gh` a placeholder, and fnox sends the real token. With `env = false` it
  stays out of your shell, so `gh` in a terminal keeps its own login. This needs `gh` 2.104 or later (Limits, below).
- **Move secrets out of `mise.local.toml`** and other files pi's environment comes from: a secret still set there
  reaches pi as a real value.
- **Refresh credentials after changing a secret.** fnox reads secrets when it starts a session, so a running session
  keeps the old value, and fnox's daemon (when you turn it on) keeps serving it until it's cleared. Run Refresh
  Credentials from the command palette (⌘P; no default key, `refresh_credentials` binds one): it lists the secrets the running sessions use, clears the ones you
  check (or all) from fnox's daemon, and restarts the sessions that use them. Piton's own tracker and forge tokens are read
  again too, also when no session runs. A restart keeps the conversation, and
  pi.nvim reconnects to it. When some of those sessions are in a turn or waiting for an answer, it asks first, then
  waits until all of them are idle and restarts them together; nothing restarts before, and you can cancel while it
  waits. Its progress shows on every device.
- **fnox's daemon is closed to the sandbox.** With `[daemon] enabled = true` (or `FNOX_DAEMON=on`), fnox keeps read
  secrets in a per-user daemon that answers any process running as you. A sandboxed session behind fnox can't reach
  it: the folders it listens in (`FNOX_DAEMON_SOCKET_DIR`, `$XDG_RUNTIME_DIR/fnox`, the per-user temp folder's
  `fnox-<uid>`, `/tmp/fnox-<uid>`, as Piton's environment sets them) and any file named like its socket
  (`<hex>-fnoxd.sock`) are closed, and no `[sandbox]` entry, approved command, or `grant = "all"` opens them. A
  `$TMPDIR` socket entry still reaches everything else there.
- **fnox files in a repository need your trust.** They say where your secrets go, and name programs that fnox runs outside
  the sandbox. So before a session starts with them, Piton asks, and shows:
  - each rule as `NAME goes to host`;
  - the providers, leases, and plugins the files define, and the secrets they use (never a value: `…` stands for one);
  - each file, and each one they name by path, such as a plugin or a lease's script, with the start of its SHA-256.

  This is a question of its own, whatever you said about the project ("Repository trust"). It covers every fnox file in the
  checkout, an untracked `fnox.local.toml` too, those of repositories above it or that a file links to,
  and what one of them imports from anywhere. The answer is
  for the project's repository and these contents: when one of the files changes, or another repository is in the project's
  folder, the next start asks again, and a worker Piton made with the same files shares the answer. While you haven't said yes, fnox runs in the folder above the outermost repository, where it
  finds your own files only; pi still starts in the workspace. When one of your own files links into a repository or
  imports a file there, your files can't be used without it, and starts are refused until you trust it or take it out.
  The files they name are read-only in the sandbox like fnox's own, whatever you answered, with the links that lead to them. Any
  other file a program uses, such as one it starts in turn or finds after `cd tools`, isn't checked, and an agent can
  change it: the question says so for each command and plugin. A file that a command itself writes counts too, so
  such a command makes the next start ask again. Trust only what you've read. A trusted file that a pull changes while a session runs may be read by that
  session's fnox; the next start asks. A folder that isn't in Git counts as yours, also one you downloaded. Where no
  `[proxy]` applies, fnox isn't used and nothing is asked. `piton trust status|allow|deny|reset --fnox [<path>]` answers
  ahead.
- **Project fnox files are protected.** `fnox.toml`, `.fnox.toml`, `.config/fnox.toml`, their `.local` and profile
  forms (`fnox.<profile>.toml`), at any depth in the checkout: an agent proposes changes and you approve each, as for
  `.pi/`. Every other file fnox loads for a launch (`fnox config-files`: the global config, imports) is read-only in
  that launch's sandbox, at its real path through any symlink, and the folders on its path can't be renamed or
  replaced. A global config linked into a dotfiles repository is closed in sessions in that repository, which still
  start. An agent proposes changes to these files too (written at the real path once you approve), but no command
  approval opens them, and their folders are never writable.
- **What happens when something's wrong.** fnox enabled but not installed: no session starts. A broken fnox config:
  the launch is refused with fnox's error; one in a repository is asked about first, with that error. A secret fnox can't read (1Password unreachable, a wrong token, a missing
  item): the session starts, and requests that need that secret are refused. The apps show a warning after the
  conversation ("fnox couldn't read these secrets when this session started: NAME (reason)"), and pi.nvim a
  notification and a status entry ("fnox: N secrets unavailable"). fnox retries a missing secret on the next request
  that needs it; the warning clears when the session restarts.
- **When the secret store hangs.** 1Password's `op` can wait for an answer forever, and fnox's daemon reads one secret
  at a time, so one hung read would hold up every session. A session stays starting until fnox has read its secrets.
  After 20 s Piton starts it again without fnox's daemon (`fnox --no-daemon`), and later sessions skip the daemon too
  until it answers. If the store doesn't answer that way either, the session fails about 50 s after it began waiting,
  naming the secrets, and Retry starts it again. An approval 1Password's desktop app asks for has the same limits.
  Piton leaves fnox's daemon running when it restarts, so the secrets it keeps are there for the next start.
- fnox itself runs with the daemon's environment (the login shell's), never the workspace's: a repository's
  `mise.toml` can't pick fnox's profile or config, or the `HOME` it finds its config in. pi still gets the
  workspace's environment, with fnox's placeholders and proxy settings on top, except `FNOX_*` variables, which come
  only from the daemon's environment.

> [!WARNING]
> **Keep the keychain closed to the sandbox.** fnox runs inside the sandbox like any program, and macOS lets it read
> the keychain items it created without asking. If the sandbox can read your keychain, an agent can run `fnox get` and
> read every secret your service account can. Piton refuses a sandboxed launch behind fnox when the sandbox can read
> the keychain. So does the source update of a worker's creation, which runs your hooks in that sandbox (a deletion
> leaves the source as it is, with a warning): remove
> `~/Library/Keychains` (and any folder containing it, like `~/Library`) from `"read"` and `"write"` entries in your
> configuration (the global `config.toml` or a `config.local.toml`; `piton config check` lists the files), and the
> `pi-claude-code` preset's `login = "keychain"`; the refusal names what opened it. With the Claude token behind the
> proxy, the sandbox doesn't need it. An agent's Git over HTTPS
> authenticates through the keychain, so with it closed, it fetches over SSH. Piton's own fetches aren't affected.

> [!WARNING]
> **Raise fnox's request size cap.** fnox holds every request to a host with a rule in memory and refuses one larger
> than `max_body_bytes` under `[proxy]`: 10 MiB by default. A model request carries the whole conversation, and each
> screenshot in it adds about 200 KB while counting as only 1-2k tokens, so a session with a few dozen images fails
> with `413: request body is larger than the 10 MiB limit` long before pi compacts it, and every later request fails
> the same way. Set `max_body_bytes` to your provider's own limit (`128000000`, 128 MB, for Anthropic's Messages
> API), as in the config above. Sessions started before the change keep the old cap until they restart.

Limits:

- Credentials pi manages itself (`auth.json`: `/login` providers; `mcp-auth.json`: MCP OAuth) aren't covered. Commands
  can't read them (Sandbox, below), but pi's process can.
- A program that ignores the proxy variables or fnox's certificate sends the placeholder, and its request fails. Go
  programs on macOS read `SSL_CERT_FILE` only from Go 1.27: those built with Go 1.26 or older check certificates
  only against the system trust store, so they refuse fnox's ("certificate is not trusted"). `gh` 2.104 and later
  are built with Go 1.27; `go version -m "$(command -v gh)"` shows the Go version of a binary. fnox's certificate
  file includes the system's root certificates, so hosts fnox doesn't intercept still verify. Give an older tool its
  token another way, or run it on the host.
- Git over HTTPS doesn't work behind fnox: Git signs in with `Authorization: Basic base64(user:token)`, and fnox 1.48
  can't find a placeholder inside base64 (a proposal to add it, jdx/fnox#1151, was closed without merging). GitHub
  refuses the token as `Bearer`. With fnox on, use SSH remotes.
- fnox's daemon socket is closed by the folders Piton's environment gives fnox and by its file name. A daemon whose
  socket fnox names differently (a future version) or puts in a folder only another environment picks isn't covered
  by the folder rule; the name rule covers fnox 1.50's `<hex>-fnoxd.sock` anywhere.
- Refresh Credentials restarts only sessions, and has Piton read its own tokens again. A process that resolved a secret itself, outside a session (`fnox exec`
  in a terminal, an MCP server running on its own), keeps its value. MCP servers pi starts restart with the session.
- A turn pi or an extension starts on its own in the instant between Refresh Credentials seeing every session idle
  and stopping it is lost; prompts you send meanwhile are refused ("send again in a moment"), not lost.

### Sandbox

A sandboxed pi works with no configuration. The sandbox is built in layers:

1. **The base**, the floor every launch gets (below). Everything that can be closed is closed.
2. **A profile and presets:** `strict`, `standard` (the default), or `yolo`, and the toolchain presets you turn on:
   built-in entries of the maps below.
3. **Your entries** in `[sandbox]`, in any `config.toml` of the chain: one map per resource.

The nearest file's value wins per entry, and the most specific matching entry decides, so any entry can close what a
profile or a broader entry opens (`"*" = "deny"` closes `standard`'s network). The host runtime runs without a sandbox.

**Two layers, separate.** `[tools.permissions]` rules decide whether the agent may make a call (run it, ask first, or refuse)
before it runs; the sandbox decides what a running process may touch. Neither changes the other. The whole pi process
is sandboxed (pi, its extensions, MCP servers, `mise env`), so a permission rule like `read(*.env)` stops pi's `read`
tool, not `cat .env` in bash, and turning it into a sandbox rule would block pi and your tools too. A path no process
may touch is a `"deny"` in `[sandbox.filesystem]`. Secrets don't belong in plain files at all: keep them in a secret
manager behind fnox's credential proxy (below), with the sandbox keeping its credential folders closed.

The base, the same idea as Claude Code's, Codex's, and Gemini CLI's:

- **Reads:** everything, except credentials and private data: SSH and GPG keys, cloud and registry credentials
  (`~/.aws`, `~/.config/gcloud`, `~/.kube`, `~/.docker`, `~/.npmrc`, `~/.netrc`, ...), keychains and password
  managers, browser profiles, Mail and Messages, shell history and rc files. The list is nono's deny groups, vendored.
- **Writes:** the workspace, the source's `.piton/.local`, temp folders, and pi's runtime state in its agent directory
  (sessions, logins, model catalogs, MCP auth and logs, and the locks pi takes even to read its settings and project
  trust). Not user caches: host tools reuse what's in them without checking, so a writable cache would let a
  sandboxed agent run code on the host. Not pi's settings, project trust, MCP servers, extensions, managed
  binaries, or packages, which host sessions load: pi changing a setting, trusting a project, adding an MCP server,
  or installing or updating a pi package from a sandboxed session fails, so do those in a host session. The agent
  can propose a change to those files with its edit or write tool (below). A session folder moved out of the agent
  directory (`sessionDir`, `PI_CODING_AGENT_SESSION_DIR`) needs a `"write"` entry.
- **Always closed:** protected files (`.piton/`, `.pi/`, except the lock pi takes to read `.pi/settings.json`), every
  configuration level, pi's agent directory except its runtime state, the files fnox loads, what their symlinks point
  to (a dotfiles repository), and the folders on the way to each, so none can be moved aside and replaced. The project's
  folder, its source, and the folders above them stay in place the same way: files in the project are created, moved,
  and removed freely, but the folder itself can't be moved, deleted, or touched. So `touch .` fails there, and unpacking
  straight into it with a tool that also sets the folder's own time (`rsync -a x/ .`, `cp -Rp x/. .`, `tar` with a `./`
  entry) writes the files and then reports an error; `rsync -r`, `cp -R`, or a subfolder avoid it. Also the
  daemon's state folder (except `logs/` for reading and `agent.sock`), the daemon's control socket, the state
  folder of a development daemon running beside it, and every folder called `piton-backups`, wherever it is
  ("Backups", below).
- **Closed to commands:** pi's credentials in its agent directory, `auth.json` (provider logins) and `mcp-auth.json`
  (MCP OAuth tokens), for reading and writing, in every sandbox a command runs in: bash calls, `!` commands, runs
  from pi's process, the environment tools at launch (`mise env`), and Git on a source checkout. pi's own process
  keeps them; no approval reopens them for a command. Only a command you run on the host reaches them.
- **Proposed changes:** every configuration file you edit by hand (the protected files above, outside the checkout
  too: the global tier, `.piton/` and `.agents/` in parent folders, pi's agent directory, fnox's files, and a linked
  file at its real path) can be changed by the agent with its `edit` or `write` tool, which sends the change to the
  daemon. You get the diff in pi.nvim or the apps, and the daemon writes it only if you approve. The prompt says when
  the file can loosen the sandbox (the global `config.toml`, a `config.local.toml`), runs code in every session (pi's
  extensions, packages, settings, and trust; MCP server lists; `config.host.toml`), or decides where secrets go
  (fnox). No command approval opens these files, and the daemon's state, its control socket, and credentials are
  never proposable. A level folder that doesn't exist yet isn't proposable: create it first.
- **Several files at once:** Piton's own extensions can ask you to save several files with one answer, protected ones and
  others in the checkout. The question shows every file's whole diff; Save writes them all, and Deny none. If a file changed
  while you decided, nothing is written. In pi.nvim the diffs are text in one dialog, and can't be edited there.
- **Git:** hooks and configuration (`.git/hooks/`, `.git/config`, `.git/config.worktree`, `.git/commondir`, in any
  repository of the checkout), and replacing the checkout's `.git`, since Git on the host runs what they name. Commits,
  branches, fetches, pushes, worktrees, and updating initialized submodules work. What writes a repository's
  configuration or hooks fails in the sandbox: run `husky install`, `git config --local`, `git remote add`,
  `git submodule update --init`, and `git clone` or `git init` into the checkout on the host (or clone outside the
  checkout); `git push -u` pushes but can't record tracking. A linked worktree whose repository can't be found doesn't
  start in the sandbox until it's repaired (`git worktree repair`). Known limit, as in Claude Code: an agent can create a
  `.git` file or symlink in a subfolder pointing at a repository it built elsewhere, whose settings Git uses when run
  in that folder; check a folder an agent created before running Git there. Hooks still run in the sandbox; only
  writing these files is closed. `allow_git_control_files = true` (below) lifts it.
- **Unix sockets:** closed, except DNS (`mDNSResponder`) and `agent.sock`, the channel to the daemon (each process
  there has a token of its own, which the daemon accepts only from that process: a bash call can't send pi's
  requests): no process may connect to a socket (a
  running Neovim, Docker, the SSH and gpg agents) or create one, unless a `[sandbox.network.unix_socket_connections]`
  or `[sandbox.network.unix_socket_bindings]` entry (below) opens it.
- **Network:** filtered. A process reaches only DNS, the port entries, and Piton's gate (below), which decides named
  hosts. pi's own hosts pass without asking: the model providers built into pi and the hosts it signs in through,
  `baseUrl`s in its `models.json`, and the remote MCP servers in your own MCP files. You're asked about any other host
  while the connection waits. `standard` and `yolo` allow `"*"`, which keeps the network open.
- **TCP listening:** closed, on every address, loopback included: a dev server or a test daemon can't listen.
  `allow_tcp_listening = true` (below) opens it, on every address: the sandbox can't limit listening to this Mac
  (macOS's sandbox has no filter for it; Claude Code's `allowLocalBinding` and Codex's `allow_local_binding` open every
  address too), so a listener is reachable from your LAN and tailnet, and a filtered network doesn't stop its replies.
  UDP stays open (closing it would refuse DNS replies). `standard`, `yolo`, and the `pi-claude-code` preset open it.
- **Mach services:** only a built-in list (logging, user and group names, fonts, TLS checks, proxy settings, DNS
  configuration, preferences, Launch Services lookups; `piton sandbox why --service NAME` names any one). Any app's
  service is a way to drive that app, which runs outside the sandbox: with Hammerspoon's `ipc` module loaded, `hs -c`
  runs shell commands on the host. A `[sandbox.macos.services]` entry (below) opens one; `standard` opens every
  service. The keychain's services stay closed unless a filesystem `"read"` opens the keychain.
- **Launching apps:** closed. `open` (a file, an app, a link) and `osascript` scripting another app fail, as in
  Claude Code: what macOS starts runs outside the sandbox, a script the agent wrote included.
  `allow_launching_apps = true` (below) opens them; an approved command (below) runs with them open.

The format:

```toml
[sandbox]
profile = "standard"                   # strict | standard | yolo; the nearest file that sets it wins
presets = ["rust", "pi-claude-code"]   # mise, rust, node, swift: toolchain caches and state;
                                       # pi-claude-code: what pi's Claude Code needs (below)
allow_tcp_listening = true             # listening on TCP, on every address
allow_git_control_files = false        # agents may write Git's hooks and configuration (below)
allow_launching_apps = false           # launching apps and Apple Events (below)

[sandbox.filesystem]                   # a path: "read", "write", or "deny"
"~/Library/Developer/Xcode/DerivedData" = "write"
"~/secrets" = "deny"

[sandbox.network.connections]          # a host, host:port, localhost:PORT, localhost:*, *:PORT, or *: "allow" or "deny"
"*" = "deny"                           # closes standard's open network
"github.com" = "allow"

[sandbox.network.unix_socket_connections]   # a socket, or a folder of them: "allow" or "deny"
"$SSH_AUTH_SOCK" = "allow"

[sandbox.network.unix_socket_bindings]      # where processes may create sockets: "allow" or "deny"
"~/project/run" = "allow"

[sandbox.macos.services]               # a Mach service, a prefix ("com.example.*"), or "*": "allow" or "deny"
"com.example.agent" = "allow"
```

- **Paths** are absolute, `~/…`, or `$VAR/…` from the daemon's login-shell environment (never the workspace's). An
  entry covers the path and everything below it. There are no wildcards.
- **Values:** `"read"` is readable (and runnable), not writable; `"write"` is readable and writable; `"deny"` closes
  reading, writing, connecting, and creating sockets. The other tables open or close their one operation.
- **Merging:** the profile and presets first, then the global files, parent folders, and the repository; within a
  level `config.toml`, then `config.local.toml`. The nearer value wins per entry. Then the most specific matching
  entry decides: a longer path over a shorter one, across the filesystem and socket tables (a socket `"allow"` inside
  a filesystem `"deny"` opens that one socket); for connections, a host over `localhost` over `*`, a longer domain
  over a shorter, a port over any port; for services, a name over a longer prefix over a shorter one over `*`. When
  two entries tie, a deny wins.
- **Three states:** an entry that opens something opens it; something no entry opens is closed and asked about (the
  block question, below); a `"deny"` (or a `"read"` path something writes to, or a `false` switch) is closed and only
  logged, never asked about. The question saves only the entry that opens; a deny you write by hand.
- **Switches:** the nearest file's `allow_*` wins. A `false` you write wins over the profile and the presets too:
  `allow_tcp_listening = false` closes listening even with `pi-claude-code`, whose relay then can't run.
- **`piton config set`** takes the same dotted keys, a path quoted:
  `piton config set --global 'sandbox.filesystem."~/.cache/tool"' write`.
- **macOS:** `[sandbox.macos]` holds what only macOS has. The rest is meant to carry over to a Linux daemon later.

The profiles, as entries, each holding the one before it:

```toml
# strict: nothing

# standard (the default): Git over SSH through your SSH agent (keys used, never read), the network, creating
# Unix sockets anywhere and listening on TCP (test and dev servers, IPC), and every Mach service but the keychain's
allow_tcp_listening = true
[sandbox.filesystem]
"~/.ssh/config" = "read"
"~/.ssh/known_hosts" = "read"          # and every public key (*.pub) under ~/.ssh, found at launch
[sandbox.network.connections]
"*" = "allow"
[sandbox.network.unix_socket_connections]
"$SSH_AUTH_SOCK" = "allow"
[sandbox.network.unix_socket_bindings]
"/" = "allow"
[sandbox.macos.services]
"*" = "allow"

# yolo: standard, plus every Unix socket (except the ones in credential folders), Git's control files, and launching
# apps: close to the host runtime
allow_git_control_files = true
allow_launching_apps = true
[sandbox.network.unix_socket_connections]
"/" = "allow"
```

A profile entry whose variable isn't set (no `$SSH_AUTH_SOCK`) is left out. Any entry can close one: `"*" = "deny"` in
`[sandbox.network.connections]` gives `standard` a filtered network, `"/" = "deny"` in a socket table closes yolo's
sockets. Toolchain presets are in no profile: host builds reuse what the sandbox writes there, so turn on the ones you
build with.

Connections: ports and `*` are enforced by the sandbox itself; a named host only by Piton's gate, since the macOS
sandbox sees addresses, never names, and only programs that use the proxy variables reach the gate.

| Entry | Matches |
| --- | --- |
| `localhost:PORT` | a port on this Mac |
| `localhost:*` | every port on this Mac: every local service (databases, dev servers) too |
| `*:PORT` | a port on any host |
| `*` | any host, any port |
| `github.com`, `github.com:22`, `*.npmjs.org`, `10.0.0.5` | a named host or address, any port or one |

When `"*"` is allowed, the network stays open and no gate runs, unless an entry needs the gate: a named host denied
(`"evil.com" = "deny"`), or allowed under a port deny (`"*:22" = "deny"` with `"github.com:22" = "allow"`). Then
direct connections close except to this Mac and the port entries, and everything else goes through the gate, which
passes every host but the denied ones without asking. Programs that ignore the proxy variables (most database
clients, Java) then need a port entry (`"*:5432" = "allow"`); Git over SSH goes through Piton's `ssh` wrapper. Denying
only ports keeps the network open. No entry reopens the daemon's state and control socket.

`silence` keeps blocks with no path or host (a Mach service lookup, a TCP listen) from showing a notice. Each entry is
a table; `process` is optional and matches the blocked process's name exactly:

```toml
silence = [
  { process = "claude", target = "com.apple.SecurityServer" }, # a Mach service, by name
  { process = "node", target = "tcp-listen" },                 # node's TCP listens, on any port
]
```

A path or a host takes a `"deny"` in its table instead. Presets add `silence` entries of their own; `piton sandbox
show` lists them all with their source. The apps' settings don't list `silence`: edit it in the file.

### iOS apps in a Simulator

An agent can open an iOS app in a Simulator, look at it, use it, and read its output, with tools of Piton's own (`open_ios_app`,
`view_screen`, and the others). Your tool permissions apply to them as to any tool.

- **What it needs:** Xcode with an iOS Simulator. Without one, the agent is told what's missing.
- **A Simulator of its own:** each session has one, apart from yours and from other sessions'. It shuts down when the agent's run
  ends and is deleted with the session. It takes about 1 GB in the temporary folder meanwhile.
- **The sandbox:** nothing is asked in `standard` and `yolo`. `strict` closes the Simulator's service; to open it, add
  `"com.apple.CoreSimulator.*" = "allow"` to `[sandbox.macos.services]`. That entry hasn't been tried under `strict`, which may need
  more.
- **What the app may reach:** macOS runs a Simulator's apps outside the session's sandbox. Piton gives each app it opens one of its
  own: it can't read your home folder, other volumes, or temporary files, write outside its Simulator, connect to other programs'
  sockets, or launch Mac apps. It has the network only when the session may connect
  anywhere, and listens on TCP only when the session may.
- **A limit:** a command that uses Apple's `simctl` itself can start an app without that sandbox, with your access to files. To close
  that, set `"com.apple.CoreSimulator.*" = "deny"` in `[sandbox.macos.services]`, which also turns these tools off.

### Web pages in a browser

An agent can open a web page, look at it, use it, and read its console and network errors, with tools of Piton's own (`open_page`,
`view_screen`, and the others), with no Piton window open. A rule for `open_page` matches the address or the file's path, as
`fetch`'s does: `ask = ["open_page(https://*)"]`. It covers what the agent opens, not where the page goes from there.

- **The browser** is Chrome Headless Shell, which the daemon downloads when a page is first opened (about 106 MB, 206 MB on disk). The
  tool call shows how far it is, or why it failed; the next page tries again.
- **Updates:** a page is untrusted code, so Piton follows Chrome's stable releases. It looks for a new one at most once a day, when a page
  is opened, downloads it in the background, and uses it for the next browser once it has started on this Mac. One that fails is tried again a day
  later. Versions no
  longer used are deleted. A firewall that asks about each new program, such as Little Snitch, asks again for each version.
- **A profile of the session's own:** empty at first, without your logins. What its pages store lasts for the session. For work that
  needs your own logins, use an external browser tool.
- **What a page may reach:** the files and network a command of that session may, never pi's logins. In a filtered network, you're asked
  about its hosts as for a command, and this Mac's ports follow your `localhost` entries. A certificate that isn't trusted is
  accepted only from a server on this Mac, wherever a page came from.
- **Chromium's own sandbox is off in a sandboxed session,** since macOS doesn't nest them. A page that breaks out of Chromium could then
  do what a command of that session can. In a host session it's on.
- **What it doesn't do:** a page's questions (`confirm()`) are dismissed and downloads canceled, which the agent is told. A size is only
  the window's: a phone's touch, sharpness, and browser name aren't imitated.

### The network gate

When the network is filtered (`"*"` not allowed, or a named-host entry the sandbox can't enforce, above), each session
gets a gate: a proxy on 127.0.0.1 that the sandbox's processes reach through the proxy variables Piton sets
(`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and their lowercase forms, and `NODE_USE_ENV_PROXY=1` for Node's built-in
`fetch`). It tunnels any port, not only HTTPS, and decides each connection in this order:

1. a named-host entry (`github.com`, `*.npmjs.org`) that matches, allowed or denied (a bash call's own
   `[[sandbox.commands]]` grant included);
2. pi's own hosts: the providers built into the installed pi and their sign-in hosts, `baseUrl`s in the agent
   directory's `models.json`, and remote MCP servers' `url`s in your own MCP files (the global tier's `mcp.json` and
   `mcp.local.json`, and every level's `mcp.local.json`; never a repository's committed `.piton/mcp.json`, which
   travels with the repository). pi's model catalog cache (`models-store.json`) is never trusted: the sandbox can
   write it. Files are read again when they change. A `baseUrl` on this Mac (Ollama's `http://localhost:11434`)
   isn't the gate's: allow it as `"localhost:11434"`;
3. hosts you allowed for this session;
4. a generic entry that matches (`*`, `*:PORT`, `localhost:…`): `"*" = "deny"` refuses without asking, but never cuts
   pi off from its own hosts;
5. otherwise you're asked, in the apps and pi.nvim, while the connection waits: **Allow for this session**, **Always
   allow** in this project or everywhere (saves `"host:port" = "allow"` in `[sandbox.network.connections]` of the
   project's `config.local.toml` or the global `config.toml`; applies at once, no restart), or **Deny** (refused this
   time; see [Denying](#denying)). Deny saves nothing: a host you never want is a `"deny"` you write. No answer
   within `approvals.timeout` refuses it.

A refused connection gets `403` with the reason, which curl and most clients print, and a failed bash call lists it
(`network-outbound host:port (refused by the network gate)`). When you denied it, or didn't answer in time, the command's
result says so with your reason, whether it failed or not. A connection no command made (an MCP server's, an extension's)
has no such result: your reason goes to the agent as a message from you, while it's working.

- Before dialing an allowed name, the gate resolves it and won't connect to loopback, link-local, multicast, cloud
  metadata, or this Mac's own addresses (LAN, tailnet): an allowed domain can't be pointed at local services. An IP
  entry (`"127.0.0.1:3000" = "allow"`) is a choice and exempt.
- Each sandbox (pi's, each bash call's) has its own proxy credential: a process can't use another call's grant, and
  another session can't use this session's gate. A process that can read another process's environment (same user)
  can still take its credential while that call runs.
- SSH goes through the gate too: an `ssh` first on the sandbox's `PATH` (a link to `piton` in the daemon's state
  folder) runs the real `ssh` with the gate as its `ProxyCommand`, so Git over SSH, `scp`, and `rsync` reach listed
  hosts. It overrides a `ProxyCommand` or `ProxyJump` in `~/.ssh/config`. The SSH agent is still a
  `[sandbox.network.unix_socket_connections]` entry.
- With fnox's credential proxy on, the gate forwards every allowed connection through fnox, so fnox still adds
  secrets and only sees what the gate allowed; programs know only the gate.
- Programs that ignore the proxy variables (most database clients, Java, tools with their own SSH code) are refused
  even for an allowed host: they need a port entry (`"*:5432" = "allow"`) or an approved rerun (which opens the
  network). SOCKS and
  Java support: [#359](https://github.com/alex35mil/Piton/issues/359),
  [#360](https://github.com/alex35mil/Piton/issues/360).
- The gate matches the host as the program names it: an IP entry doesn't cover a connection by name, or the reverse.
- UDP and QUIC are refused, except DNS through macOS's resolver; clients fall back to TCP. Listening on TCP isn't
  restricted yet ([#361](https://github.com/alex35mil/Piton/issues/361)).

Hosts a typical `strict` setup allows besides pi's own: package registries (`registry.npmjs.org`, `*.npmjs.org`,
`pypi.org`, `files.pythonhosted.org`, `crates.io`, `static.crates.io`, `index.crates.io`), forges (`github.com`,
`*.githubusercontent.com`, `api.github.com`, `github.com:22` for Git over SSH), and the hosts your MCP servers that
run locally call. `piton sandbox why --connect host:port` says what decides one; `piton sandbox show` lists pi's hosts
(`pi_hosts`).

Sockets inside a credential folder (`~/.ssh`, `~/.gnupg`, `~/.docker`, 1Password's folders, and the rest of the
built-in list) open only when an entry names a path at or inside that folder, and then only for connecting: nothing
there becomes readable. A broader entry (yolo's `/`, `~`) leaves them closed. For example:

```toml
[sandbox.network.unix_socket_connections]
"~/.docker/run/docker.sock" = "allow"   # Docker Desktop
"~/.gnupg/S.gpg-agent" = "allow"        # gpg-agent: signing commits
"~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock" = "allow"   # 1Password's SSH agent
```

standard's `$SSH_AUTH_SOCK` opens 1Password's agent the same way when it points there.

A socket an entry allows, and each folder on its way, can't be written, renamed, or replaced by the sandbox, so no
other socket can be moved there (the macOS SSH agent's socket is under `/private/tmp`, which the sandbox writes). An
entry naming a folder the sandbox writes (`$TMPDIR`) still reaches every socket in it, Neovim's and any moved or linked
there: name the socket itself when you can.

Every Docker socket (Docker Desktop's, OrbStack's `~/.orbstack/run/docker.sock`, `/var/run/docker.sock`) gives whoever
connects control of this Mac: allowing one lets the agent run anything as you.

Sockets a command creates and connects to itself in temp (this repository's socket test groups start a daemon there)
are blocked too: the command meets the question below, or takes a per-command grant:

```toml
[[sandbox.commands]]
match = "bash(mise run cli:test:sockets)"
runtime = "sandbox"
grant = { network = { unix_socket_connections = { "$TMPDIR" = "allow" } } }
```

Socket bindings and TCP listening are separate because a Unix socket is checked by its path and a TCP listen isn't:
creating a socket in a folder makes a new server and reaches nothing that's there, while TCP listening can only be open
on every address or closed. Neither lets a process connect to what's already listening; that's the connection tables.

A repository's committed `config.toml` travels with the repository, so what it grants applies only once you trust the
repository ("Repository trust", below); its restrictions always apply. A committed `"write"` never reopens a
credential folder or a path your own files deny, trusted or not; `piton sandbox show` lists each one it left out.

`allow_git_control_files = true` lets agents write Git's hooks and configuration, so `husky install`, `git remote add`,
and `git submodule update --init` work in the sandbox, and the next Git command on the host may run an agent's code.
Hooks run in the sandbox either way.

`allow_launching_apps = true` lets processes launch apps and send Apple Events: `open` of a file, app, or link,
`osascript` scripting another app, and an app opening a browser for a sign-in. What macOS starts runs outside the
sandbox, so an agent can run a script it wrote on the host (`open x.command`).

A preset is its name, or a table with its name and options (`{ name = "pi-claude-code", login = "keychain" }`); a
nearer file's options win one by one. Settings lists a row per preset and file, each option a select that writes only
that file's entry (Not Set leaves it to the other file or the default). No
preset lets the sandbox write what the host runs or trusts (installed tools, `~/.cargo/bin`, rustup's toolchains,
mise's trusted configs, the Swift macros you trust). The `mise` preset writes mise's cache, its install bookkeeping, and
its task history; `mise install` itself is asked about when the sandbox blocks it (below), or granted per command. The
`node` preset writes the package managers' caches, not what your own shell runs again later: packages `npx` and `pnpm dlx`
install, pnpm's global commands, and the pnpm corepack downloads. Commands that write those are asked about. Agents
share pnpm's store with you, so one could tamper with a package your next install uses. Run `pnpm install` in a project
once yourself first, and again when its pinned pnpm changes: agents can't create pnpm's store or download pnpm through
corepack. A project on pnpm's global virtual store asks on install.

A preset also decides the bookkeeping its tools write on every run, so a call that fails for its own reasons isn't asked
about over it. Most of it is opened. What isn't safe to open stays blocked and silenced: SwiftPM's `security` folder and
the link to it (`swift`), and for `node`, pnpm's record of verified lockfiles, its state folder, and tsx's connection to
its parent process, without which `tsx watch` misses changes to imported files.

Git over SSH in `standard`: ssh reads `~/.ssh/config`, `known_hosts`, and the public keys, and asks your SSH agent to
sign, never reading a private key. Every key loaded in the agent works for every host, not just the Git host. To
narrow it, give Git a separate agent holding only that host's keys (`IdentityAgent` in `~/.ssh/config`, then that
socket in `[sandbox.network.unix_socket_connections]` instead), or use a deploy key per repository. With
`IdentitiesOnly yes`, ssh picks the agent's key through the public key beside the configured `IdentityFile`
(`<file>.pub`). The first-run failures: a key not loaded in the agent (run `ssh-add` on the host; the key file stays
unreadable), and a host missing from `known_hosts` (connect once from a terminal). `strict` opens none of this: allow
the agent's socket and `"read"` the files.

A recommended global configuration for a developer Mac (the `standard` profile covers Git over SSH):

```toml
[sandbox]
presets = ["mise", "rust", "node"]
```

And per project, in its `.piton/config.toml`, what its builds need, e.g. `presets = ["swift"]`.

#### pi's Claude Code

The pi-claude-code extension runs the `claude` CLI for every Claude turn. `claude` writes its state in its config
folder and its logs in `~/Library/Caches/claude-cli-nodejs`, and signs in. Don't grant it the folder the interactive
Claude Code uses (`~/.claude`, or `$CLAUDE_CONFIG_DIR`): that one loads hooks, plugins, and MCP servers, so an agent
that writes there runs code on the host the next time you start Claude Code. Give pi's `claude` a folder of its own,
signed in with a token:

1. Set `PI_CLAUDE_CODE_CONFIG_DIR` to a new folder (e.g. `~/.config/pi/claude`) in your shell or global mise
   configuration. The extension passes it to `claude` as `CLAUDE_CONFIG_DIR`.
2. Run `claude setup-token` and put the token in `CLAUDE_CODE_OAUTH_TOKEN` behind fnox (above), or in pi's
   environment. A token wins over a saved login.
3. In the global `config.toml` or a `config.local.toml`:

   ```toml
   [sandbox]
   presets = ["pi-claude-code"]
   ```

4. Keep the keychain and the interactive folder out of `"read"` and `"write"` entries in `[sandbox.filesystem]`.

The preset makes writable that folder and its lock beside it (`<folder>.lock`), the log cache, and connecting to any
port on this Mac (`localhost:*`; the extension's relay listens on a random one, and it reaches Anthropic from pi's
process). It also opens TCP listening (`allow_tcp_listening`), for that relay: on every address, as the sandbox can't
open only this Mac's. Your own `allow_tcp_listening = false` closes it anyway, and the relay can't run. The folder is read like pi's agent directory: from your shell's environment, a file the agent can't write,
or, when the workspace's own `mise.toml` sets it, only inside the checkout.

It also gives pi's `claude` a socket folder of its own. Every `claude` serves a messaging socket at
`<folder>/cc-socks/<pid>.sock` (`<folder>` is `$XDG_RUNTIME_DIR`, else `$CLAUDE_CODE_TMPDIR`, else `/tmp`) and first
probes a stale one with its pid. The extension ends `claude` with SIGKILL, which leaves every socket behind
([pi-claude-code#50](https://github.com/earendil-works/pi-claude-code/issues/50)), so the shared `/tmp/cc-socks` fills
up and the probe meets the sandbox. When you set neither variable, each session gets a fresh private folder
(`$TMPDIR/piton-cc-<daemon>-<random>`, or under `/private/tmp` when `$TMPDIR` is too deep for the socket path), set
as `CLAUDE_CODE_TMPDIR` in pi's environment and removed when the session ends; the daemon removes its own leftovers
when it starts. When you set one, that folder is used, accepted like `PI_CLAUDE_CODE_CONFIG_DIR` and never `/tmp`,
`$TMPDIR`, a write root, your home folder, or a folder directly in it; otherwise the session starts with a warning.
The folder is open for writing and creating sockets, never for connecting (the agent can create entries there too,
so a connect grant would reach any socket hard-linked in); `claude`'s probes of its own stale sockets there are
silenced.

With the token login, the preset also silences `claude`'s startup lookup of a stored login in the keychain (its own,
and the `security` it runs): `claude` signs in with the token. A keychain lookup by `security` from anything else in
the session is silenced too, since the blocked process can't be told apart; the tool reports its own error.

`login = "keychain"` (`presets = [{ name = "pi-claude-code", login = "keychain" }]`) signs in with a
`claude auth login` saved in the keychain instead: the sandbox can then read the keychain. Run `claude auth login`
with `CLAUDE_CONFIG_DIR` set to the same folder; each folder has its own keychain entry. Refused while fnox applies,
since the sandbox could then run `fnox get`.

The session still starts, with a warning after the conversation (and a pi.nvim notification), when the folder isn't
set, is the interactive Claude Code's, would open what the sandbox closes (your home, a configuration level, a
credential, pi's agent directory), or was set by a file a sandboxed session can write and leads out of the checkout;
and when the token login finds no `CLAUDE_CODE_OAUTH_TOKEN` in pi's environment or fnox's proxy rules. `claude`'s
writes to a folder the preset didn't open are blocked and asked about like any other. `piton sandbox show` prints the
same warnings.

`piton sandbox why PATH [--write | --connect | --unix-bind | --listen | --service] [--workspace DIR]` says whether a
sandboxed pi there may read, write, connect to, or create a socket at PATH, listen on TCP (`--listen 127.0.0.1:3000`;
every address is decided alike), or look up the Mach service PATH names, and which rule decides: built in, or the
entry that decides (`sandbox.filesystem."~/x"`, from a profile, a preset, or the file that sets it). `--connect
host:port` checks a network destination: the entry or pi's own host that decides it, or that the gate would ask.
`piton sandbox show` prints the profile (and the file that chose it), the network's mode (`open` or `filtered`), the
`silence` entries with their source (yours and the presets'), every rule with where it came from, TCP listening, the
committed entries it left out (`ignored`, each with why), the repository's grants left out because you haven't trusted
them (`untrusted`), pi's trusted hosts (`pi_hosts`), and the models pi
discovered (`pi_discovered_models`, never trusted).

A grant doesn't follow a symlink a sandboxed agent could have made: the path itself, or a link inside the project's
checkout or another grant. When a granted folder (say `~/Library/Developer/Xcode/DerivedData`, or pi's `sessions/`) is a
link to somewhere else, grant the real path; `piton sandbox show` warns about each grant it doesn't follow, and the
daemon logs it. Opening a sandboxed session through a symlink inside a checkout that leads out of it is refused: open
the real folder.

`PI_CODING_AGENT_DIR` set by a file a sandboxed session can write (the workspace's `mise.toml`, anything in the
checkout or a granted folder) must point inside the checkout; otherwise the launch is refused, naming the file. Set a
shared agent directory in your shell, your global mise configuration, or a `mise.toml` above the project that no
sandboxed session can write.

#### When the sandbox blocks something

In a sandboxed session, the daemon runs every bash command and `!` command, each in its own sandbox with the same rules
as pi's. When a command fails and Piton saw the sandbox block something an approval would lift, you're asked right
away in the apps or pi.nvim, without waiting for the agent. That covers every kind of block: a file or socket, a
preferences write (`defaults write`), a blocked `open` or `osascript`. Two can't be seen: `launchctl submit` (and `at`),
and setuid programs (`ps`, `top`, `sudo`); macOS logs those without Piton's tag. Piton waits
at most 50 ms after the failure for the kernel's record. A block it didn't see in time, or didn't see at all, is left to
the agent, which can ask to run the command again, hinting where (the sandbox or the host). Either way the agent's
result lists the blocks Piton recorded.

A session shows one question at a time and says how many wait behind it; none is refused because another is showing.
What something waits for comes first: approvals (a call your permission rules ask about, a file review, a blocked command,
a connection, a protected file, several files to save, a worker, a session to start), then what the agent or an extension asks (a choice, a
prompt, a sign-in), then blocked processes,
which nothing waits for. The oldest goes first in each. An approval takes the place of one of the others when it's showing, and that one
comes back once you've answered.

The agent can ask you to choose or fill something in, with its `ask` tool: one choice, several, a text, or a few settings
already filled in. Its run waits for as long as you take. Skip it, and the agent goes on without your answer; stop the run,
and the question goes too. Your answer approves nothing: commands, files, and the workflow's gates keep their own questions.

Some blocks aren't asked about, only listed for the agent: credential reads (ssh opens your private keys on every SSH
Git command and recovers), what the floor protects (signals to other processes and `sysctl` writes included: only a
host run passes them), and silenced paths. When a preset you haven't turned on opens everything that was blocked, the
question names it. A few refusals programs always hit and recover from (`open`'s CPU-type
`sysctl` write) are only logged. After you deny a question about a command, the agent can't ask again for the same
command in that turn.

##### Denying

One rule for every approval, in the apps and pi.nvim:

- **With a reason** (in the apps, **Deny with a reason…**), what was asked doesn't happen, the agent gets the reason, and it goes on. Notes on a file review are
  a reason too.
- **Without one** (**Deny**), the run stops, as when you abort it. In pi.nvim, leave the reason empty, or dismiss the question.
- **With no run going on,** a denial only refuses what was asked.
- **No answer in time isn't a denial:** it doesn't happen, the agent is told that nobody answered, and it goes on. pi.nvim
  closes the question when its time is up.

**Not now**, for a blocked process, denies nothing and stops nothing.

##### A blocked command

The question opens in the sandbox when Piton asks, and on the agent's hint when the agent asks. You choose where it runs
again, then answer:

- **In the sandbox:** everything open except the floor: protected files, configuration, pi's agent
  directory and its credentials, Piton's state, your own `"deny"` and `"read"` entries and `false` switches, and
  credentials while fnox is on. Every other Mach service and launching apps are open too, so an approved `open` opens.
- **On the host:** no sandbox at all, as you. For commands no sandbox can run: anything that starts a sandbox of its
  own (`piton sandbox-exec`, `sh cli/tests/probe/protected.sh`), `log`, and tools that must write the floor. It
  gets the session's environment, the workspace's `mise env` included, so it runs whatever the agent wrote into the
  files it runs and into the files that set its environment (`mise.toml` can set `PATH` or `BASH_ENV`). The question
  lists those variables, by file (folded in the apps).

Then: **Allow once**; **Allow for this session**, which runs it and then runs exactly this command there without failing
or asking until the session ends, saving nothing; **Deny** (it stays failed; see [Denying](#denying));
or **Always allow** for a pattern you can edit (the command and its subcommand to start with), in this project or
everywhere, which saves a per-command entry for that runtime and runs it. The question shows the exact entry and its
file. The whole command runs again, so its side effects repeat. The agent's result says where it ran. When Piton asked, the
rerun's output and exit are the agent's result; after a denial, it gets the failed run's.

The apps show every question with one card: where it runs is a switch, **Always allow…** opens a step
that shows what it saves, **Deny** stops the run, and **Deny with a reason…** opens a step whose text goes to the agent, which goes on
([Denying](#denying)). The card takes the keys as it appears, unless you've written something in the prompt box (then ⇥ moves
them there). Its first answer is selected, and Enter chooses it; it takes no answer in its first 0.4 seconds. pi.nvim shows pi's dialogs: the first option, **Choose an answer below**, decides nothing and shows the
question again, so Enter alone never answers; **Switch to: Host** (or **Sandbox**) shows it for the other side; and
**Always allow in this project…** asks for the pattern next. **Deny** asks why.

No answer within `approvals.timeout` (10 minutes by default): it doesn't run. The agent can ask, never approve.
`osascript` is never offered, and neither is `open` of a file or app the sandbox could have written, as a path or a
`file:` URL. `open` of a web link says it opens in the browser; another URL scheme names the app macOS hands it to,
and is refused when no app handles it or the app is one the sandbox could have written. A blocked Mach service of a
process that isn't a command (an MCP server, an extension) is asked about with `"<name>" = "allow"` in
`[sandbox.macos.services]`.

An extension or workflow tool can ask to run a program outside the session's sandbox too: with a few `[sandbox]`
entries added ("Run this in a wider sandbox?", which names them), or on the host. The question says an extension asks, and
the answers are the same. **Always** saves a per-command entry whose `grant` is the entries it asked for (or
`runtime = "host"`), and runs that exact command without asking for the rest of the session. A request that would
reopen what your own entries close (a `false` switch, a path at or inside your `"deny"`, or a write inside your
`"read"`) is refused without asking. The workflow deletes a branch after shipping in its own sandbox, without asking;
only when `.git/config` has settings for that branch (an upstream, say) does it ask to remove them this way, with Git's
control files open. Saving `bash(git config --local --remove-section branch.*)` in the sandbox stops the question;
declining leaves the settings, and the branch is deleted either way.

Per-command entries, in any `config.toml` or `config.local.toml` (a repository's committed one only once you trust it).
`runtime` is required: `"sandbox"` with a `grant`, or `"host"` without one.

```toml
[[sandbox.commands]]
match = "bash(husky install *)"
runtime = "sandbox"
grant = "all"                               # everything except the floor (what "always" in the sandbox saves)

[[sandbox.commands]]
match = "bash(git push *)"
runtime = "sandbox"
grant = { network = { unix_socket_connections = { "$SSH_AUTH_SOCK" = "allow" } } }
                                            # narrowed by hand: [sandbox]'s maps, switches, and presets

[[sandbox.commands]]
match = "bash(sh cli/tests/probe/protected.sh)"
runtime = "host"                            # no sandbox (what "always" on the host saves)
```

A saved host entry runs its command on the host without asking, so whatever the agent writes into a file that command
runs (a script, a Makefile, a package script, a `mise` task) or into a file that sets its environment runs on the host
too, and no question shows the variables first. Claude Code's docs say the same about `excludedCommands`. Prefer a
sandbox entry, narrowed if you can, and save a host entry only for a command whose files the agent can't change.

The agent can ask for more than the sandbox gives before trying, but a command you already granted, here or for this
session, runs by that grant instead of asking you. You're asked only once it failed that way.

A matching command runs where its entry says from the start, matched as `[tools.permissions]` rules match (every part
of a compound command must match the same entry; a command that writes a file with `>` gets none). Your
`[tools.permissions]` rules still decide first whether it runs at all.

One exception: the matching command keeps its entry when it's piped into safe filters, so
`mise run pi:test:sockets 2>&1 | rg 'fail'` runs with the `mise run pi:test:sockets` entry. The whole call runs
widened, so a filter counts only when it can't use that: `head`, `tail`, `wc`, `sort`, `uniq`, `cut`, `tr`, `grep`, or
`rg`, reading only the pipe (no file or folder operand, `grep -r`, `rg --files`, or input redirect), with literal
arguments (no `$x`, `$(…)`, or glob) and only common options for that filter: an option that runs a program or opens a
file (`rg --pre`, `grep -f`, `sort -o`) is refused, as is any option not on its list. Output may go to another
descriptor or `/dev/null` (`2>&1`, `2>/dev/null`). The filters must come after the command in its pipe:
`rg x | <command>`, `<command> && rg x`, and `<command> | sh` get no entry. `awk`, `sed`, `jq`, and `xargs` aren't
filters.

When something other than a command is blocked (an MCP server, an extension, pi), you're asked once per process and
path, in its turn. These questions never time out: nothing waits on your answer. On macOS, pi's running sandbox is widened on your answer, with no restart: the daemon
writes a small addon for this to `<state>/native/lift.node` when it starts, and pi loads it from there.

- **Allow until the end of this turn:** open now, closed when the agent hands the turn back to you (pi's
  `agent_settled`: retries and queued follow-ups stay inside the turn). The same block
  in a later run is asked about again.
- **Allow for this session:** open until the session ends; nothing saved.

While a path is open, the agent's write and edit tools can change it too; the question says so. Bash commands can't:
each runs in a sandbox of its own.
These two answers are offered only for pi's own process: a background job a bash call left running can't be widened
while it runs.

- **Always allow in this project / everywhere:** saves the entry that lifts it and opens it now; the session's later bash
  calls get it too, and new sessions read it. The entry: `"<path>" = "write"` in
  `[sandbox.filesystem]` for a file or folder it writes (what it writes inside isn't blocked again),
  `"<path>" = "allow"` in `[sandbox.network.unix_socket_connections]` for a socket it connects to (in a credential
  folder too, for that socket only) or in `[sandbox.network.unix_socket_bindings]` for one it creates,
  `allow_tcp_listening = true` for a TCP listen (pi's OAuth sign-in callback, an MCP server's). "Everywhere" saves
  the folder above a path's per-project part (Claude Code's `~/Library/Caches/claude-cli-nodejs/<project>` saves
  `claude-cli-nodejs`), so it helps every project. An entry is offered only when it actually lifts the block. Git's
  control files and the keychain have no entry to save, so they get only the first two answers.

A path named after the blocked process itself (its pid is a whole number in a component: Claude Code's
`cc-socks/64421.sock`, Neovim's `nvim.64421.0`) is never offered as that path, since the entry would never match
again. The question offers the folder above it when that folder isn't temp (`/tmp`, `$TMPDIR`, and what's below them,
where other processes keep their sockets), the home folder or a folder directly in it, and listing it lifts the block;
otherwise it's a notice naming that folder.
- **Not now** (or dismissing it): it stays blocked; it's asked again later.

There's no Deny: like Codex's prompt, a question never saves a denial. A block you never want is an entry you write,
and a block decided by your own entry (a `"deny"`, a `"read"` path something writes to, a `false` switch) is only
logged, never asked about or shown.

Some blocks are never asked about, only shown as a warning in the session, once per process and path. Each warning
ends with the entry that turns it into one you decided (a `"deny"` of the folder, `allow_git_control_files = false`
for Git's files, a `silence` entry for a Mach service or a listen), so you can quiet the ones you consider noise one at
a time:

- **A credential read** (`~/.ssh`, `~/.aws`, and the rest of the built-in list). These are nearly always probes a
  program recovers from. A `"read"` entry would lift one, but it exposes the credential to every sandboxed process, so
  the warning names it only as a last resort for a program that fails without it. The `"deny"` it names to quiet the
  warning closes that folder to commands you approve too. ssh, for example, opens each private
  key to read its public half before signing through your SSH agent, so every SSH Git command shows one. To keep ssh
  from opening private keys at all, point `IdentityFile` at the `.pub` file in `~/.ssh/config`, with
  `IdentitiesOnly yes`; ssh then signs through the agent (which must hold the key: `ssh-add -l`).
- **The keychain** (its services, and `~/Library/Keychains`), when pi's sandbox can't be widened while it runs. With
  fnox off, the warning names `"~/Library/Keychains" = "read"`; in pi's own process its services are asked about
  instead. With fnox on it says the keychain stays closed: the credentials of fnox's secret sources live there, and a
  sandbox that can read it isn't started. For `claude`, it names the `pi-claude-code` preset with a setup token.
- **Git's hooks and configuration** (`.git/hooks/`, `.git/config`), when pi's sandbox can't be widened while it runs
  (otherwise pi's own write is asked about): what Git skipped (`git push -u` sets an upstream; `git branch -D` drops a
  branch's section; a hook isn't installed). Git carries on. The workflow's own branch deletions don't hit this: they
  delete only the ref, and remove a branch's settings through the daemon with Git's control files open.
- What the floor blocks, and what nothing can lift.

A command the agent runs keeps the rerun question for every block, credentials and Git's files included.

Known limits:

- Commands the daemon runs don't go through fnox's credential proxy.
- In `standard` and `yolo` the network is open: anything the agent can read can leave the machine, and services
  listening on localhost TCP are reachable. `strict` closes both. In any profile, pi's own provider hosts are
  reachable by anything in pi's process, so an agent could send data to one with a key it supplies (as with Claude
  Code's API host).
- pi's own credentials are readable in pi's process: the whole process is sandboxed, and pi needs them. Commands
  can't read `auth.json` or `mcp-auth.json` (above), but the read tool and MCP servers run in pi's process, so the
  sandbox can't close the files for them. A `[tools.permissions]` deny such as `read(*auth.json)` covers the read
  tool. Provider keys in pi's environment reach every command too; they can be placeholders instead, with the
  credential proxy (above).
- macOS only.

### Repository trust

**Where to keep projects you trust.** In a folder of your own that no agent may write, such as `~/Projects`. A session may
write its own project, temporary folders, and the folders you open with `[sandbox.filesystem]`. So don't keep other trusted
projects in a temporary folder or in a folder you opened for writing. If you have one there, move it out and answer the
question at its new place.

A repository's committed `.piton/config.toml` is written by whoever commits to it. Its **restrictions always apply**:
`"deny"` entries, `false` switches, `silence`, and tool-permission `ask`, `deny`, and `default_mode = "ask"`/`"deny"`.
Its **grants apply only once you trust the repository**: `"read"`, `"write"`, and `"allow"` entries, `true` switches,
presets, `profile`, `[[sandbox.commands]]`, model selections and profiles, and tool-permission `allow`, `default_mode = "allow"`, and
`skill_grants = true`. Your own files are never gated.

**Whose a file is.** The global files are your own. For the others Piton looks at where they came from:

- **A folder above the project** (its `.piton/` and `.agents/skills`) is your own when it's in no Git repository. When it is
  in one, such as a dotfiles repository, a repository around a submodule, or one its settings link to, Piton can't tell, and
  asks you once per folder. If you trust the folder, its settings count as your own in every project below it. Until then,
  or if you don't, only its restrictions, rules, policies, and role files apply. A Git repository in your home folder itself
  doesn't count.
- **A project's `config.local.toml` and `mcp.local.json`** are your own unless Git has them, or had them in any commit it
  still knows, or they link into a repository. Then they count as the repository's committed files: the project's trust
  question names them, and they can't set the host, `trust.reconfirm`, or your branch username. Piton remembers that it saw
  one in Git, so removing it from Git later changes nothing. If the file is yours after all, take it out of Git and run
  `piton trust reset --local-files`: that holds for the repository that's there. Piton doesn't write settings or saved approvals to such a file, and says so.

A running session keeps what its launch decided. When a pull brings a local file, the session stops following its grants.

The same decision tells pi whether to load the repository's own files: its `.pi/` extensions, settings, skills,
prompts, themes, and MCP servers, `.agents/skills`, and the servers in `.piton/mcp.json`. Piton passes pi
`--approve` or `--no-approve` on every launch, so pi never asks itself and `~/.pi/agent/trust.json` doesn't matter in
Piton's sessions.

**When you're asked.** Before the first session in a repository that has grants or such files: the apps show the
question when you start a session, and `piton start` in the terminal
(or, with no terminal, it fails and names `piton trust allow`). pi.nvim can't ask: a resume it asks for (`:PiResume`)
fails with the same message. The question lists every grant and what pi would load; the answer is kept for the grants it
showed, per project, so the workers Piton made share it. Folders above the project that need an answer are asked about first. Until you answer, nothing launches; if you don't trust it, sessions
start with its restrictions only.

**Which repository an answer is for.** The one you were asked about, not whatever is in its folder later:

- **Work in it** doesn't ask again: commits, branches, a rewritten history, or moving it away and back on the same disk. One
  exception: after a long time without Piton, Git may have cleaned up the log entry that Piton knows the repository by (by
  default after 90 days, or 30 when rewritten history left its commit behind). Then it asks once more.
- **Another repository in its folder** is asked about, and the question says so. That includes a fresh clone, a copy, and one
  restored from a backup. Put the first one back and your answer for it holds again. Only an answer
  for another copy of the same project, such as a fresh clone, replaces it.
- **The repository in another folder** is asked about there.
- **Files for pi that come to a project that had nothing to ask you about,** while a session starts, end that start, and the
  next try asks you. If you already said yes or no there, your answer goes on.
- **An answer counts only for what you saw.** When the repository or its grants changed while the question was open, it isn't
  recorded, and you're asked again.
- **A folder above** is asked about again when the repositories its settings are in, or link to, aren't the ones you answered
  for, all of them together. Only your newest answer about a folder is kept.
- **A worker Piton didn't make** (a clone in `<repo>.workers` whose Git settings name the project as its source) doesn't
  share the answer: it gets the restrictions only, and its sessions say so. Make it with Piton to have the rest. `piton trust` takes no answer there: give
  it in the project's own checkout.
- **Another checkout in the place of a worker Piton made** (a backup you restored, or a clone you made there again) isn't
  used: its sessions don't start, and say so. Delete it, and make the worker again with Piton.
- **A session belongs to its project:** while an unrelated repository is in the project's folder, its sessions don't start
  there. A fresh clone of the same repository goes on with them once you've answered.

**When you move or replace a project:**

- **To move it to another folder,** let Piton do it ([Moving a project](#moving-a-project)), or tell it afterwards. Until then it's a new project there,
  and the earlier sessions stay with the old folder. Move it back on the same disk, and the sessions and your answer are
  there again. From another disk, Piton asks once more.
- **With a link left in the old place,** Piton also follows the link, when it recognizes the repository. That needs at least
  one commit made or cloned there. Move only the project that way, without its `<repo>.workers`, and its workers' sessions
  don't start. Telling Piton is better: once you've started sessions at the new place through the link, they belong to a
  project of their own, and the move is refused.
- **Cloned again, or restored from a backup, in the same folder:** it stays the same project when both have a first commit
  in common. Piton asks you once, then its sessions go on. When the new clone's `origin` has another address than before,
  Piton also refuses to fetch from it until you confirm the address: the message names the file to remove.
- **Another repository in its folder:** Piton asks you about it. It's a project of its own when Piton can compare the two
  histories and they have nothing in common. When it can't, as with a shallow clone or a repository without commits, it
  stays the same project, with its sessions and chats. So give a different project a folder of its own. To get the first project's
  sessions back, put its repository back.

**Prompts you haven't sent** belong to the project you wrote them for, like its sessions, with their images:

- **Recommended:** give each project a folder of its own, and keep it there. To move it, see
  [Moving a project](#moving-a-project).
- **What Piton does:** it keeps the prompt and lists it under its project, on every device. It sends it only in that project. When
  the project isn't at its folder, or the prompt's worker is gone, Piton says why and keeps the prompt. Without a connection,
  the app keeps what you write on the device and hands it over later.
- **When Piton refuses to take a prompt,** it isn't kept on the device. That happens when it's too long, or when it's a new one and its
  project isn't in your project folders any more. The prompt's box says why when it next saves. Keep the project in your project folders, or copy the text
  before you close the prompt.
- **What Piton doesn't do:** it doesn't move a prompt to another project. To use the text there, copy it into a new prompt.
- **Before you update from a Piton that kept prompts by folder:** send or clear the prompts you haven't sent, on each device,
  while it's connected. Later, Piton goes by the folder the prompt was written for. When it can't tell the project, the prompt is listed
  under one of its own, named like the folder: you can read, copy, and delete it, and it can't be sent. One for a folder outside your project
  folders stays on the device and isn't shown. Add the folder to your project folders, and it appears once the app connects again.
- **When you replace the Mac without moving Piton's state,** what a device still keeps for the old one stays on that device.
  To move the state, see `piton state`.

**What Piton doesn't do:** it doesn't check what changed in the files of a project you trust ("What trust lets in", below).
When you aren't sure about a change, look at it with Git before you start a session, or run `piton trust reset` to be asked
again.

```toml
[trust]                  # your own files only
reconfirm = "never"      # or "on-change"
```

- `"never"` (the default, as in Claude Code and Codex): a trusted repository stays trusted, whatever its grants
  become, until you change it.
- `"on-change"`: only the grants you trusted apply; when the committed file gains one, the next launch asks again and
  marks the new ones. Removing a grant or adding a restriction never asks.

```sh
piton trust status [<path>] [--json]   # trusted, declined, or not decided; the grants and pi's files
piton trust allow [<path>]             # trust the grants as they are now
piton trust deny [<path>]              # restrictions only, pi loads nothing of the project's, and no app is always
                                       # allowed on the host any more
                                       # --grants '<json list>' --repository <number>: for what you were shown
                                       # (status --json); refused, exit 4, when either changed since
piton trust reset [<path>]             # forget it, and the project's apps you always allow on the host, which stop: the
                                       # next launch asks
piton trust reset --local-files [<path>]   # the project's config.local.toml and mcp.local.json are your own, though
                                       # Git had them once; refused while it has them
piton trust status|allow|deny|reset --folder [<folder>]   # the settings of that folder, for the projects below it
piton trust status|allow|deny|reset --fnox [<path>]       # the fnox files in a repository (Credential proxy, above)
```

`piton config check` says whether the repository, and each folder above that needs it, is trusted, and lists the grants
left out with their file; `piton sandbox show` lists
them as `untrusted`.

**What trust lets in, and what it doesn't check:**

- Every committed grant: paths the sandbox may read or write, hosts and sockets it may reach, toolchain presets,
  commands that run on the host or widened (`[[sandbox.commands]]`), and tool calls the agent makes without asking.
- pi's project files: `.pi/` extensions run code in pi's process, outside any tool-permission rule; `.pi/settings.json`
  can add packages (more extensions); skills and prompts instruct the agent; MCP servers start programs.
- After you trust a repository, a pull can change its `.pi/` files and skills without a question, in either mode:
  only the grant entries are compared. In a session, an agent can't change them without your approval (they're
  protected files), but a commit you pull can.
- With `"never"`, a pull can also add grants without a question.
- Declining keeps the repository's restrictions and the rest of your configuration; context files (`AGENTS.md`) still
  load, as in pi.

#### Moving a project

Stop the project's sessions, chats, and apps, and quit a pi that you run there yourself. Then:

```sh
piton project move ~/Projects/app ~/Work/app
```

This moves the project's folder, the one with its workers (`app.workers`), and its conversations. The project can have another
name at the new place. The folder above it has to be there already, and the new one not yet.

**Did you move the folder already,** in Finder for example? Run the same command: Piton finds the project at its new place, and
brings the workers folder when that's still in the old one. Do it before you use the project there, and before you put something
else in its old place.

- **What comes along:** the project's sessions and chats with their conversations, its workers, its work items and tracker
  connection, prompts you haven't sent, its place in the merge queue, the remote address Piton remembers, what you agreed to in
  `piton agreements`, and its star as a favorite. So do the conversations you had there with pi alone.
- **What doesn't:** your trust, your answers about its fnox files, which apps may always run on the host, and that a local
  settings file is your own. Piton asks again at the new place, also when you answered there before. mise asks about its
  files again too.
- **A worker you made by hand** in `<repo>.workers` comes along too, when its Git settings name the project as its source. It gets
  no more than before: Piton still has no record of making it. Another folder in there moves with the rest, unchanged.
- **Your conversation files:** pi keeps the project's folder in each one and refuses to go on when it's gone. So Piton writes
  each file anew with the new folder, and deletes the old one once the project is at its new place. Nothing else in it changes.
- **When it fails,** everything is put back, and the message says so if a folder couldn't be. When it was cut off, by a crash for
  example, run the same command again.

**When it's refused, nothing has changed,** and the message says what to do:

- something of the project still runs, or a worker's deletion isn't over;
- something is at the new place already: Piton joins no folders and replaces none;
- another repository has the place of a worker Piton made, such as a backup you restored: put the worker back, or move that
  folder out of `<repo>.workers`;
- after you moved it yourself, what's at the new place is another repository or a new clone, or the project is also still at the
  old one, because it was copied;
- the workers folder is in both places: move what's yours into one, and remove the other;
- you already worked with it at the new place: delete those sessions and workers first. Piton doesn't join two projects;
- the new place isn't in your project folders (`projects.folders`) while the old one was. Add it there first, or the apps
  couldn't use the project.

**To another disk,** move the folder yourself, then run the command. Piton recognizes the project by Git's log of its `HEAD`, so
it needs at least one commit made or cloned there. It can't recognize the workers there: push their work and delete them before.

**Conversations you had with pi alone stay behind** when another project has been in the old folder too, or something else is
there by now: Piton can't tell whose they are.

If you move a project yourself and Piton starts before you tell it, its sessions stay. The ones that ran when Piton ended fail to
start, and say what to do: run the command, then retry them.

### State

Facts about this host, as opposed to what you decide, are in the daemon's SQLite database next to its socket
(`~/.local/state/piton/piton.db`): this host's identity (`host_id`), your trust decision per repository (above), your
sessions and drafts, the work relations the workflows record (tracker items, Tasks and Epics, pull requests, the workers
Piton made), and your chats: their chains of pi sessions and the full-text archive of the earlier ones. Each chat's
memory is a file next to it (`chats/<id>/memory.md`). It holds no
preferences. Deleting it resets this host's state; configuration is unaffected. A database newer than the binary
refuses to start; an older one is migrated after a `.v<N>.bak` copy. No command opens
one from before Piton's one-time conversion: it stays exactly as it is, and what only wanted your trust decisions or
workers from it goes on without them and says so. Nothing is created beside a `piton.db-wal` whose database was moved
away either: it can hold that one's last changes, so move it along.

The database also keeps what each run of a session used: the model and its thinking level, tokens, cost as pi reports it, and times, for the
session's agent and for its reviewers. Nothing shows it yet. It has nothing of what was said, and stays when you delete the session.

`search.db` beside it is the index Search Sessions reads: the text of your and the agents' messages in every session,
read from pi's own files. It's built in the background when the daemon starts without one, kept current as messages
arrive, and never exported. Delete it any time while the daemon is stopped: it's built again.

- `piton state export <file>` writes a copy (safe while the daemon runs).
- `piton state import <file> [--force]` replaces the database on a replacement Mac, keeping `host_id` so clients
  see the same host. Stop the daemon first. It refuses over a database that holds state, or a file that isn't
  a state database, unless forced. Over one from before the conversion it always refuses, and such an export can't be
  imported.

#### Backups

Your private items, plans, unsent prompts, and chats' memory are only in Piton's own folder. So Piton copies them once a day.

**Recommended:** leave the setting as it is, and turn on Time Machine. Piton then keeps its copies in its own folder, for when
the database is damaged or something was deleted, and Time Machine takes them to another disk with the rest of your files.

**Without Time Machine,** choose a folder on another disk that only you use and that's formatted for the Mac (APFS), in
Settings > General or in `config.host.toml`:

```toml
[backups]
folder = "/Volumes/Backup"
```

- **What Piton does:**
  - It copies its database, your items' files, chats' memory, the mockups agents showed you, and images in unsent prompts to
    `<folder>/piton-backups/<this Piton's ID>/<date>/`. Several Macs can share a folder.
  - It keeps the copies of the last seven days that have one, and one for each of the last five weeks. An old copy goes only
    after a new one is complete, so none goes while backups fail or the Mac is off.
  - When a backup fails, the session list says why, on every device, until one succeeds. Piton tries again every hour.
  - Sandboxed sessions can't read or change anything in a folder called `piton-backups`, wherever it is. That goes for an
    earlier folder too, and for sessions that already run when you choose another one.
- **What it doesn't do:**
  - **It doesn't copy pi's conversation files.** They're in pi's folder (`~/.pi/agent/sessions` unless you moved it). Back that up
    too, as Time Machine does, like your projects and your configuration. What you and the agent wrote in chats' earlier
    sessions is in Piton's database as well, for searching, and so in the copies.
  - **It doesn't make the folder you choose.** When the disk isn't connected, that day's backup fails.
  - **It doesn't encrypt the copies.** Whoever has the disk, or can open the shared or synced folder, can read them. Use an
    encrypted disk, and a synced folder only if that service may have your plans.
  - **It closes only folders with that name.** Don't rename `piton-backups`, and don't copy a backup to where agents can read.
    A session on the host can read everything you can.
  - **It doesn't clean up a folder you no longer use.** Delete `piton-backups` there yourself.

macOS may ask once, on the Mac, whether Piton may use another disk or iCloud Drive. Until you answer, there's no backup.

**To restore one,** on the Mac it was made on:

1. Send or clear the prompts you haven't sent, on each of your devices. Otherwise, one could end up in another chat later.
2. Put the copy's folder into a variable, and stop Piton. This ends every session:

   ```sh
   copy=~/.local/state/piton/piton-backups/<ID>/<date>
   piton service uninstall
   ```
3. Replace the database, move the files there are now out of the way, and bring the copy's back. Without the second step, a
   new chat could get the memory of one that's gone. A message that one of the folders isn't there is fine:

   ```sh
   piton state import "$copy/piton.db" --force
   cd ~/.local/state/piton
   before=before-restore-$(date +%s) && mkdir $before
   mv attachments chats previews work-files $before/
   cp -R "$copy"/{attachments,chats,previews,work-files} .
   piton service install
   ```
4. Delete the `before-restore-…` folder once you have what you need.

Everything Piton itself knows is then as it was that day, and what came after is gone. Conversations stay as they are. Sessions
that ran when the copy was made start again, and messages that waited then are sent. If you moved a project after that day, run
`piton project move` for it again; Piton doesn't find its earlier conversations by itself then. When the import is refused because of
a `piton.db-wal` whose database is gone, move that file out of the folder and run step 3 again.

## MCP server

`piton mcp [--workspace DIR]` serves Piton's configuration and documentation over MCP on stdin and stdout, for any MCP
client: Piton's sessions and chats, an editor, or your own tools.

**In every Piton session it's already there.** `piton config resolve` starts the MCP servers with a built-in `piton`
entry, `<piton> mcp`, where `<piton>` is the binary resolving the configuration: in a session, the daemon's own
(`PITON_BIN`), not the first `piton` on `PATH`. The pi package registers it like any other server, in trusted and
untrusted projects alike. Nothing is written to your files or pi's settings. A `piton` entry in any of your
`mcp[.local].json` files replaces it whole, and one that says only `"enabled": false` turns it off:

```json
{ "mcpServers": { "piton": { "enabled": false } } }
```

**Elsewhere** (an editor, pi outside Piton), register it as a stdio server in that client's MCP configuration:

```json
{ "mcpServers": { "piton": { "command": "piton", "args": ["mcp"] } } }
```

It needs no daemon outside a session. Inside a Piton session it reads the session's configuration (its global tier
and the repository grants its launch kept), like `piton config`.

**Tools.** Every answer comes from the same configuration code as `piton config`.

- `schema`: what keys mean, for a file family (`project`: every `config.toml` and `config.local.toml`; `host`;
  `client`) or one key. A family or a table answers with an outline: each key's type and one-line meaning, two
  levels deep (a few thousand tokens for the project family). A single key, or `detail: "full"`, answers with the
  JSON Schema, where every key has a `description`; the project family's whole schema is tens of thousands of tokens. `x-piton-levels` and `x-piton-files` say
  where a key may be set: `project` keys never go in the global tier; `local` keys only in a `config.local.toml`;
  `users-own` keys never in a repository's committed `config.toml`.
- `explain`: every file that sets a key (path, level, shared or local, and the value there), farthest first, then the
  value in effect and how the key's table merges. A repository's committed file whose grants under the key are left
  out until you trust the repository says so (`trust: left_out`, with the grants).
- `get`: one resolved part (`sandbox`, `chats`, `tracker`, …), as `piton config get`, or one key inside it.
- `check`: what `piton config check` reports: each part's errors with file and line, the files read, warnings,
  workflows on or off, and the repository's trust.
- `set`: changes keys of one file (`global`, `repository`, `host`, or `client`, and `local` for its
  `config.local.toml`), keeping comments and layout. A change a file's readers would refuse is refused. Its `outcome`
  is `approved` (in a session, with `edited_by_user` when you changed the proposed text before approving), `applied`
  (outside a session), `unchanged` (the file already holds the values), `rejected`, `refused`, or `ended`.
- `search_docs`: finds sections of this document and [logging.md](logging.md) by words, best first.

**Resources.** `piton://docs/daemon` and `piton://docs/logging` are the whole files, built into the binary.
`piton://docs/<file>/<section>` is one section, for example `piton://docs/daemon/configuration/repository-trust`.
Each lists its `size` in bytes, and a whole file's description points to its sections and `search_docs`. Clients read
them on demand: nothing goes into a system prompt.

**Writes.**

- **Inside a Piton session:** `set` asks the daemon over the session's channel (`config_set`). The daemon makes the
  file's new text itself and shows it in the usual protected-file review, so you approve or reject the diff in any
  client. `repository` is the session's own project; naming another is refused. While you decide, the server sends progress notifications, so the client doesn't time out. An approval
  waits as long as `approvals.timeout` allows. If the call ends first, the review closes and nothing is written.
- **Outside a session** (an editor, your own tools): read-only unless `config.host.toml` sets
  `[mcp_server] allow_configuration_changes = true`. Even then, `set` changes only `[chats]`, `[workflows.branches]`, `[workflows]`, `[rules]`, `[tools.web_search]`, and the
  client file. It refuses `[sandbox]`, `[tools.permissions]`, `[tools.bash]`, `[workers]`, `[trust]`, `[sessions]`, `[models]`, `[apps]`,
  `[tracker]`, `[sync]`, `[forge]`, `[shipping]`, a whole `[tools]` or `[workflows]`, and the host file, which decide what an agent may do or how the daemon runs. Change those in a Piton
  session, where you approve the diff, or edit the file yourself. A tool outside a session never widens a sandbox.

The server only reads and changes configuration. It can't start sessions or workers. Outside a session it never
contacts the daemon.

## Logging

`piton logging status`, `piton logging debug [--until-disabled]`, and `piton logging info` switch host logging through
the daemon without restarting sessions, until the switch expires or the daemon restarts. `[logging] default_level` in
`config.host.toml` is the default; debug expires after one hour unless kept on. The independent phone collector is installed with
`mise run logs:install` (host only) and removed with `piton logging uninstall`. App settings, collection, paths, and limits: [logging.md](logging.md).

## Tests

```sh
mise run cli:test                                 # every group this environment can run, then what it skipped
mise run cli:test:unit                            # unit tests + e2e that need no daemon socket
mise run cli:test:sockets                         # e2e against the debug daemon's socket (pi on the host)
mise run cli:test:host                            # e2e that run pi in the real sandbox (host only)
cd cli && node tests/probe/probe.mjs <scenario>      # pi RPC probes, see pi-findings.md
```

The groups and how a run reports what it skipped are in [development.md](development.md#test-groups).

The e2e tests use pi's faux provider through `cli/tests/fixtures/faux-extension.ts`, so they need no credentials, and
a scratch configuration, never yours. Most run pi on the host. The `cli:test:host` suites need the host:
`environment-host.mjs` (mise runs in the launch's sandbox), `worker-host.mjs` (a worker's sandboxed session, and the
source update's hooks in the source's sandbox), and four that run pi in the real sandbox, sharing
`cli/tests/e2e/sandboxed.mjs`: `blocks.mjs` (the block question, reruns, saved grants), `network.mjs` (`strict`'s
filtered network), `work-files.mjs` (a session attacks the daemon's reader of work folders), and `sandbox.mjs`, which launches pi in each profile and checks its startup (it answers, writes its
session file, loads global settings and packages and a project's `.pi/`) and what the profile grants and refuses. None
of them writes to your home folder: a write outside every grant goes to a folder of the run's own under
`/private/var/tmp`. `sandbox.mjs` reads only what isn't secret there (SSH's config, known hosts, and one public key,
output discarded). In a sandboxed session each host suite fails at once, naming `cli:test:host`, since a sandboxed
launch can't start there (sandboxes don't nest); `worker.mjs` checks a worker's sandbox through `piton sandbox show`
wherever it runs. `sh cli/tests/probe/protected.sh` checks
the applied sandbox with a shell on the host, with the same run folder. `mise run cli:nono-policy-check` compares the vendored deny groups with nono's at the `nono` version in
`Cargo.lock`; a unit test fails when the crate is bumped without re-vendoring.
