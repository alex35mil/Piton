-- The state database's schema, version 1: the first of `MIGRATIONS` (`db.rs`). Until the conversion of #1070 it's edited
-- in place; afterwards, only added migrations change it.
--
-- Times are Unix milliseconds unless a table says otherwise. "JSON `X`" is a value of the Rust type `X`.

-- A database of this design ("PITO"), whatever its version (`file.rs`).
PRAGMA application_id = 0x5049544F;

-- The host's identity.
CREATE TABLE host (id INTEGER PRIMARY KEY CHECK (id = 1), host_id TEXT NOT NULL);

-- Where things are (`projects.rs`). Their numbers are the host's, never reused; a path is a fact about a row.
--
-- The machines work can be on: the host.
CREATE TABLE machines (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    role TEXT NOT NULL CHECK (role IN ('host', 'runner')),
    name TEXT NOT NULL,
    system TEXT NOT NULL CHECK (system IN ('macos', 'linux')),
    added_at INTEGER NOT NULL,
    removed_at INTEGER
) STRICT;
CREATE UNIQUE INDEX one_host ON machines (role) WHERE role = 'host';

-- The scopes: the default one, which the user never sees.
CREATE TABLE scopes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL UNIQUE,
    removed_at INTEGER
) STRICT;

CREATE TABLE projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope INTEGER NOT NULL REFERENCES scopes (id),
    name TEXT NOT NULL,
    next_item INTEGER NOT NULL DEFAULT 1,                    -- the next P- number
    last_used_at INTEGER                                     -- when the user last started a session in it; NULL: only known
) STRICT;

-- A project's source, a worker's clone, or the Assistant's folder, on one machine. The row outlives the folder.
CREATE TABLE project_folders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER REFERENCES projects (id),                -- NULL: the Assistant's own folder
    machine INTEGER NOT NULL REFERENCES machines (id),
    kind TEXT NOT NULL CHECK (kind IN ('source', 'clone', 'assistant')),
    name TEXT NOT NULL,
    path TEXT,                                               -- NULL until it's created
    base TEXT,                                               -- a clone's base branch; NULL: Piton has no record of making it
    item TEXT,                                               -- what a clone is for: a tracker item's stable ID, until items are rows
    repository TEXT,                                         -- which one it is (`project::repository::RepositoryId`): a source's, once Piton looked, and that of a clone it made
    mark TEXT,                                               -- the newest `HEAD` log entry of a source when Piton last looked, hashed: tells it from what's copied into it, and once it's moved
    first_commits TEXT,                                      -- those a source's history begins with, separated by spaces: tells another project's repository from another clone of this one
    state TEXT NOT NULL CHECK (state IN ('planned', 'present', 'deleting', 'deleted', 'unplaced')), -- unplaced: only a path an earlier app kept, for unsent text nobody can tell the project of; no repository gets the row
    created_at INTEGER NOT NULL,
    deleted_at INTEGER,
    UNIQUE (id, project),
    CHECK ((project IS NULL) = (kind = 'assistant')),
    CHECK (kind = 'clone' OR (item IS NULL AND base IS NULL)),
    CHECK (state <> 'planned' OR path IS NULL),
    CHECK (state <> 'unplaced' OR (kind = 'source' AND repository IS NULL)),
    CHECK (state NOT IN ('present', 'deleting', 'unplaced') OR path IS NOT NULL),
    CHECK ((state = 'deleted') = (deleted_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX folder_paths ON project_folders (machine, path) WHERE state IN ('present', 'deleting');
CREATE UNIQUE INDEX one_source ON project_folders (project, machine) WHERE kind = 'source' AND state = 'present';
CREATE INDEX project_sources ON project_folders (project) WHERE kind = 'source'; -- a project's path, asked for with each chat and session; the deleted clones' rows stay
CREATE TRIGGER folder_kind_fixed BEFORE UPDATE OF kind, project, machine ON project_folders
WHEN NEW.kind <> OLD.kind OR NEW.project IS NOT OLD.project OR NEW.machine <> OLD.machine
BEGIN SELECT RAISE (ABORT, 'a folder keeps its kind, project, and machine'); END;

-- The user's work (`items.rs`, `crate::work`): Tasks, Epics, and reviews of others' pull requests, with or without a
-- tracker. A row is never removed, so no number is used again. References include the project, so work can't cross projects
-- by mistake.
CREATE TABLE items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER NOT NULL REFERENCES projects (id),
    number INTEGER NOT NULL,                                 -- P-12, permanent
    kind TEXT NOT NULL CHECK (kind IN ('task', 'epic', 'review')),
    work TEXT CHECK (work IN ('feature', 'bugfix', 'refactor', 'chore', 'research', 'audit')), -- what a Task is; NULL: not said yet
    title TEXT NOT NULL,
    text TEXT NOT NULL DEFAULT '',                           -- the request; a tracker's description
    text_written_with TEXT,                                  -- the harness and model that wrote it, for its signature: JSON `work::WrittenWith`; NULL: the user's own words
    state TEXT NOT NULL CHECK (state IN ('backlog', 'todo', 'in_progress', 'done', 'canceled')),
    priority INTEGER CHECK (priority >= 1),                  -- its place in the configured Priorities; 1 is the most urgent
    rank TEXT NOT NULL,                                      -- the order the user drags it into: `work::Rank`
    parent INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    closed_at INTEGER,
    UNIQUE (project, number),
    UNIQUE (id, project),
    FOREIGN KEY (parent, project) REFERENCES items (id, project),
    CHECK (parent IS NULL OR parent <> id),
    CHECK (kind = 'task' OR work IS NULL),
    CHECK ((state IN ('done', 'canceled')) = (closed_at IS NOT NULL))
) STRICT;
CREATE INDEX items_board ON items (project, state, rank);
CREATE INDEX items_parent ON items (parent);

CREATE TABLE comments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL REFERENCES items (id),
    author TEXT NOT NULL CHECK (author IN ('user', 'agent', 'person')),
    person TEXT,                                             -- a person's name on the tracker
    written_with TEXT,                                       -- an agent's harness and model: JSON `work::WrittenWith`
    text TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    edited_at INTEGER,
    UNIQUE (id, item),
    CHECK ((author = 'person') = (person IS NOT NULL)),
    CHECK ((author = 'agent') = (written_with IS NOT NULL))
) STRICT;
CREATE INDEX comments_item ON comments (item, created_at);

-- Which group a label is in, and how many of it an item takes, is configured (`work::ItemRules`).
CREATE TABLE labels (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    UNIQUE (project, name),
    UNIQUE (id, project)
) STRICT;
CREATE TABLE item_labels (
    item INTEGER NOT NULL,
    label INTEGER NOT NULL,
    project INTEGER NOT NULL,
    PRIMARY KEY (item, label),
    FOREIGN KEY (item, project) REFERENCES items (id, project),
    FOREIGN KEY (label, project) REFERENCES labels (id, project) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TRIGGER item_labels_fixed BEFORE UPDATE ON item_labels
BEGIN SELECT RAISE (ABORT, 'a label is added or removed, never changed into another'); END;

-- Lines of work on an item (`attempts.rs`, `work::Attempt`). A live one is planning, implementing, or ready.
CREATE TABLE attempts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL,
    project INTEGER NOT NULL,
    number INTEGER NOT NULL,                                 -- in the item, from 1
    stage TEXT NOT NULL CHECK (stage IN ('planning', 'implementing', 'ready', 'kept', 'dropped')),
    branch TEXT,                                             -- its own, or its subtasks' umbrella branch
    start TEXT,                                              -- the branch its own one starts from
    target TEXT,                                             -- the branch it ships into
    subtasks_into TEXT CHECK (subtasks_into IN ('target', 'branch')), -- where its subtasks ship: its target, or its umbrella branch; NULL: not for subtasks
    in_parts INTEGER NOT NULL DEFAULT 0 CHECK (in_parts IN (0, 1)), -- several deliveries one after another; only the user says it's done
    ready_content TEXT,                                      -- what the branch held when it was reported ready: JSON `project::shipped::ReadyContent`
    wait_over TEXT,                                          -- what ended its item's wait, until its agent is told: JSON `work::WaitEnd`
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    UNIQUE (item, number),
    UNIQUE (id, item),
    UNIQUE (id, project),
    FOREIGN KEY (item, project) REFERENCES items (id, project),
    CHECK ((stage IN ('kept', 'dropped')) = (ended_at IS NOT NULL)),
    CHECK ((stage = 'ready') = (ready_content IS NOT NULL)),
    CHECK (wait_over IS NULL OR stage IN ('planning', 'implementing')),
    -- Its own branch has a start and a target; an umbrella branch may not be made yet, and starts from the target.
    CHECK (CASE
        WHEN subtasks_into IS NULL THEN (branch IS NULL) = (start IS NULL) AND (branch IS NULL) = (target IS NULL)
        WHEN subtasks_into = 'target' THEN branch IS NULL AND start IS NULL AND target IS NOT NULL
        ELSE start IS NULL AND target IS NOT NULL
    END)
) STRICT;
CREATE UNIQUE INDEX one_kept ON attempts (item) WHERE stage = 'kept';
CREATE UNIQUE INDEX one_live_branch ON attempts (project, branch) WHERE ended_at IS NULL AND branch IS NOT NULL;
-- An item with subtasks is worked on in one attempt at a time, so its subtasks never belong to only one of several.
CREATE TRIGGER attempts_one_with_subtasks BEFORE INSERT ON attempts
WHEN EXISTS (SELECT 1 FROM attempts WHERE item = NEW.item AND ended_at IS NULL) AND EXISTS (SELECT 1 FROM items WHERE parent = NEW.item)
BEGIN SELECT RAISE (ABORT, 'several attempts at an item with subtasks'); END;
CREATE TRIGGER attempts_one_with_subtasks_reopened BEFORE UPDATE ON attempts
WHEN NEW.ended_at IS NULL AND EXISTS (SELECT 1 FROM attempts WHERE item = NEW.item AND ended_at IS NULL AND id <> NEW.id) AND EXISTS (SELECT 1 FROM items WHERE parent = NEW.item)
BEGIN SELECT RAISE (ABORT, 'several attempts at an item with subtasks'); END;
CREATE TRIGGER subtasks_one_attempt_added BEFORE INSERT ON items
WHEN (SELECT count(*) FROM attempts WHERE item = NEW.parent AND ended_at IS NULL) > 1
BEGIN SELECT RAISE (ABORT, 'several attempts at an item with subtasks'); END;
CREATE TRIGGER subtasks_one_attempt_moved BEFORE UPDATE OF parent ON items
WHEN (SELECT count(*) FROM attempts WHERE item = NEW.parent AND ended_at IS NULL) > 1
BEGIN SELECT RAISE (ABORT, 'several attempts at an item with subtasks'); END;

-- The documents and other files of an attempt's work folder (`documents.rs`, `item_files.rs`, `crate::work_files`): what the
-- daemon keeps of them. Every path is below the attempt's own folder. A removed one stays, with what it held.
CREATE TABLE documents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL,
    project INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    path TEXT NOT NULL,                                      -- plan.md, designs/board.md
    shown INTEGER NOT NULL,                                  -- the revision it shows; a clashing one is newer and isn't shown
    removed_at INTEGER,                                      -- its file was deleted
    UNIQUE (attempt, path),
    UNIQUE (id, project),
    FOREIGN KEY (item, project) REFERENCES items (id, project),
    FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
    FOREIGN KEY (id, shown) REFERENCES document_revisions (document, number) DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE TABLE document_revisions (
    document INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
    number INTEGER NOT NULL,                                 -- in the document, from 1
    text TEXT NOT NULL,
    by TEXT NOT NULL CHECK (by IN ('user', 'agent', 'folder', 'piton')), -- folder: found in the file, whoever wrote it; piton: two versions merged
    written_with TEXT,                                       -- an agent's harness and model: JSON `work::WrittenWith`
    at INTEGER NOT NULL,
    PRIMARY KEY (document, number),
    CHECK ((by = 'agent') = (written_with IS NOT NULL))
) STRICT, WITHOUT ROWID;
-- The revision a source's file was written from or last saved as.
CREATE TABLE working_copies (
    folder INTEGER NOT NULL,
    document INTEGER NOT NULL,
    project INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY (folder, document),
    FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
    FOREIGN KEY (document, project) REFERENCES documents (id, project) ON DELETE CASCADE,
    FOREIGN KEY (document, revision) REFERENCES document_revisions (document, number) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TRIGGER working_copies_in_a_source BEFORE INSERT ON working_copies WHEN (SELECT kind FROM project_folders WHERE id = NEW.folder) <> 'source'
BEGIN SELECT RAISE (ABORT, 'work files are in the source, not in a clone'); END;
-- A version that changes the same lines as the one the document shows, until the user chooses or both fit again.
CREATE TABLE document_conflicts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    document INTEGER NOT NULL,
    project INTEGER NOT NULL,
    base INTEGER,                                            -- the revision both started from; NULL: none
    theirs INTEGER NOT NULL,                                 -- the revision that isn't shown
    folder INTEGER,                                          -- whose file has it; NULL: written in an app or with a tool
    found_at INTEGER NOT NULL,
    settled_at INTEGER,
    FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
    FOREIGN KEY (document, project) REFERENCES documents (id, project) ON DELETE CASCADE,
    FOREIGN KEY (document, base) REFERENCES document_revisions (document, number) ON DELETE CASCADE,
    FOREIGN KEY (document, theirs) REFERENCES document_revisions (document, number) ON DELETE CASCADE
) STRICT;
CREATE INDEX open_document_conflicts ON document_conflicts (document) WHERE settled_at IS NULL;
CREATE UNIQUE INDEX one_open_folder_conflict ON document_conflicts (document, folder) WHERE settled_at IS NULL AND folder IS NOT NULL;
-- Files that aren't Markdown: only the newest version, whose content is in the state folder (`work_files::Contents`).
CREATE TABLE item_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL,
    project INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    path TEXT NOT NULL,                                      -- designs/a.html
    content TEXT NOT NULL,                                   -- the kept file's name: its SHA-256
    size INTEGER NOT NULL,
    at INTEGER NOT NULL,
    removed_at INTEGER,
    UNIQUE (attempt, path),
    UNIQUE (id, project),
    FOREIGN KEY (item, project) REFERENCES items (id, project),
    FOREIGN KEY (attempt, item) REFERENCES attempts (id, item)
) STRICT;
CREATE INDEX item_file_contents ON item_files (content);

-- What landed in a branch, and when (`work::Merge`).
CREATE TABLE merges (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER NOT NULL REFERENCES projects (id),
    target TEXT NOT NULL,
    commit_id TEXT,                                          -- NULL only for merges from before Piton kept it
    how TEXT NOT NULL CHECK (how IN ('pull_request', 'local', 'direct', 'outside')), -- direct: commits made on the target; outside: merged elsewhere, found there
    at INTEGER NOT NULL,
    UNIQUE (id, project)
) STRICT;

-- One branch on its way into another: an attempt's whole work, or one part of it (`work::Delivery`).
CREATE TABLE deliveries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    attempt INTEGER NOT NULL,
    project INTEGER NOT NULL,
    position INTEGER NOT NULL,                               -- in the attempt, from 1
    title TEXT,                                              -- a part's; NULL for one dropped before the attempt shipped in parts
    branch TEXT NOT NULL,
    target TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('open', 'submitted', 'merged', 'dropped')),
    submitted_at INTEGER,                                    -- when it was first submitted, whatever became of it since
    merge INTEGER,
    dropped_because TEXT CHECK (dropped_because IN ('given_up', 'replaced', 'attempt_dropped', 'landed_unseen')), -- landed_unseen: the user says it's done, and no merge was found; a merged one keeps it when it was dropped by itself before
    UNIQUE (attempt, position),
    UNIQUE (id, attempt),
    UNIQUE (id, project),
    FOREIGN KEY (attempt, project) REFERENCES attempts (id, project),
    FOREIGN KEY (merge, project) REFERENCES merges (id, project),
    CHECK (state <> 'submitted' OR submitted_at IS NOT NULL),
    CHECK ((state = 'merged') = (merge IS NOT NULL)),
    CHECK (state <> 'dropped' OR dropped_because IS NOT NULL),
    CHECK (dropped_because IS NULL OR state = 'dropped' OR (state = 'merged' AND dropped_because IN ('given_up', 'replaced')))
) STRICT;
-- Dropping an attempt stops whatever of it could still ship.
CREATE TRIGGER dropped_attempt_ships_nothing AFTER UPDATE OF stage ON attempts WHEN NEW.stage = 'dropped'
BEGIN
    UPDATE deliveries SET state = 'dropped', dropped_because = 'attempt_dropped' WHERE attempt = NEW.id AND state IN ('open', 'submitted');
END;

-- The forge's copy of a delivery, as last read (`work::PullRequest`).
CREATE TABLE pull_requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER NOT NULL REFERENCES projects (id),
    repository TEXT NOT NULL,                                -- github:github.com/owner/name: `work::ForgeRepository`
    number INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    delivery INTEGER NOT NULL,
    state TEXT CHECK (state IN ('draft', 'open', 'merged', 'closed')), -- NULL until it's read
    checks TEXT CHECK (checks IN ('passing', 'failing', 'pending')), -- NULL: none, or not read yet
    read_at INTEGER,
    UNIQUE (repository, number),
    FOREIGN KEY (delivery, project) REFERENCES deliveries (id, project),
    CHECK ((state IS NULL) = (read_at IS NULL)),
    CHECK (checks IS NULL OR read_at IS NOT NULL)
) STRICT;
CREATE INDEX pull_requests_delivery ON pull_requests (delivery);

-- The reviews of an attempt (`reviews.rs`, `work::ReviewRound`). Each reviewer is listed from its round's start.
CREATE TABLE review_rounds (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    attempt INTEGER NOT NULL REFERENCES attempts (id),
    delivery INTEGER,                                        -- the part it's about; NULL: the whole attempt
    phase TEXT NOT NULL CHECK (phase IN ('plan', 'interim', 'final', 'conflict-plan', 'conflict-merge')),
    number INTEGER NOT NULL,                                 -- in its phase, from 1; each part counts anew
    verifies INTEGER,                                        -- the round whose fixes it checks; NULL: a full review
    new_review TEXT,                                         -- what changed since a finished review, which this one follows
    at INTEGER NOT NULL,
    UNIQUE (id, attempt),
    FOREIGN KEY (delivery, attempt) REFERENCES deliveries (id, attempt),
    FOREIGN KEY (verifies, attempt) REFERENCES review_rounds (id, attempt),
    CHECK (phase <> 'plan' OR delivery IS NULL),
    CHECK (new_review IS NULL OR (verifies IS NULL AND phase IN ('plan', 'final')))
) STRICT;
CREATE UNIQUE INDEX review_round_numbers ON review_rounds (attempt, ifnull(delivery, 0), phase, number);
CREATE TABLE review_reports (
    round INTEGER NOT NULL REFERENCES review_rounds (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,                               -- the reviewer's place in the user's list, from 1
    reviewer TEXT NOT NULL,                                  -- its model, as shown
    subagent INTEGER UNIQUE REFERENCES subagents (id),       -- NULL: it never ran, or it's from before Piton kept them
    report TEXT,                                             -- JSON `review_report::ReviewReport`; NULL while it runs, or when it has none
    responses TEXT,                                          -- what the agent rejected or left to the user: JSON list of `work::ReviewResponse`
    PRIMARY KEY (round, position),
    CHECK ((report IS NULL) = (responses IS NULL))
) STRICT;

-- Every state an item had, and every stage its attempts had, only ever added to.
CREATE TABLE stage_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL REFERENCES items (id),
    attempt INTEGER,                                         -- whose stage changed; NULL: the item's state did
    was TEXT,                                                -- NULL: it was created
    became TEXT NOT NULL,
    by TEXT NOT NULL CHECK (by IN ('user', 'agent', 'tracker', 'piton')),
    at INTEGER NOT NULL,
    FOREIGN KEY (attempt, item) REFERENCES attempts (id, item)
) STRICT;
CREATE INDEX stage_changes_item ON stage_changes (item, at);

-- What an item waits for (`item_blockers.rs`, `work::BlockedBy`): another item, of any project, or an issue Piton only knows
-- about. A relation stays when its blocker is finished, which is the blocker's own to say.
CREATE TABLE blockers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item INTEGER NOT NULL REFERENCES items (id),
    by_item INTEGER REFERENCES items (id),
    by_remote INTEGER REFERENCES remote_items (id),          -- never one that's an item's copy: that item blocks then
    waived_at INTEGER,                                       -- the user said to go on without waiting, until the blocker finishes
    CHECK ((by_item IS NULL) <> (by_remote IS NULL)),
    CHECK (by_item IS NULL OR by_item <> item),
    UNIQUE (item, by_item),
    UNIQUE (item, by_remote)
) STRICT;
CREATE INDEX blockers_by_item ON blockers (by_item);
CREATE INDEX blockers_by_remote ON blockers (by_remote);

-- The changes of the user's work that an app asked for and that were applied (`app_changes.rs`), by the app's own key: one
-- that's sent again, since its answer got lost, isn't applied twice. Dropped after 90 days.
CREATE TABLE app_changes (
    key TEXT PRIMARY KEY,
    item INTEGER NOT NULL REFERENCES items (id),             -- the item it was about, which the app is told again
    at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE INDEX app_changes_at ON app_changes (at);

-- A project's connection to one tracker (`trackers.rs`, `tracker::connection`). A project that switches keeps the old row, and
-- connecting the same place again uses it. Preferences are in the user's files, never here: `yes` is only what was shown
-- when they connected, compared with what the files say now.
CREATE TABLE trackers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER NOT NULL REFERENCES projects (id),
    provider TEXT NOT NULL CHECK (provider IN ('github', 'linear')),
    place TEXT NOT NULL,                                     -- github:github.com/owner/name, or linear:<team id>; projects may share one
    yes TEXT,                                                -- what the user's newest yes was to: JSON `tracker::connection::Yes`. No token is in it
    connected_at INTEGER NOT NULL,
    times INTEGER NOT NULL DEFAULT 1,                        -- how often it was connected: what was read in an earlier time is dropped
    disconnected_at INTEGER,
    UNIQUE (project, place),
    UNIQUE (id, project),
    CHECK ((yes IS NULL) = (disconnected_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX one_tracker ON trackers (project) WHERE disconnected_at IS NULL;

-- An issue on a tracker, or a Linear Project: an item's other copy, or one Piton only knows about. What's from `token` on is
-- an item's copy's (`trackers/copies.rs`, `crate::sync`). What still has to be sent isn't marked: it follows from `agreed`, the
-- item, and `sending`.
CREATE TABLE remote_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    tracker INTEGER NOT NULL,
    project INTEGER NOT NULL,
    item INTEGER,                                            -- NULL: only known about
    remote_id TEXT REFERENCES tracker_items (id),            -- its title and reference; NULL until its creation is confirmed
    finished INTEGER NOT NULL CHECK (finished IN (0, 1)),    -- Done or Canceled, or closed there with no Status that says so
    read_at INTEGER NOT NULL,
    gone_at INTEGER,                                         -- deleted there, or no longer readable
    retired TEXT CHECK (retired IN ('replaced', 'disconnected')), -- by another copy of the item, or with its tracker, which brings it back
    token TEXT UNIQUE,                                       -- Piton's own ID for it, sent with its creation; NULL: Piton didn't create it
    creation TEXT CHECK (creation IN ('sending', 'unsure')), -- asked for and not confirmed; an unsure one wasn't found, and is never repeated by itself
    sending TEXT,                                            -- the creation or write that was saved before it was sent: JSON `sync::Creation` or `sync::Write`
    agreed TEXT NOT NULL DEFAULT '{}',                       -- each field's value both sides last had, as a pair: JSON `sync::Agreed`
    edited TEXT NOT NULL DEFAULT '{}',                       -- when each field was last changed in Piton: JSON `sync::Edited`
    status_written_at INTEGER,                               -- Piton's last Status write, until it's clear whether it held
    status_repeated INTEGER NOT NULL DEFAULT 0 CHECK (status_repeated IN (0, 1)), -- it was written once more; after that it's left alone
    UNIQUE (tracker, remote_id),
    UNIQUE (id, project),
    CHECK (remote_id IS NOT NULL OR item IS NOT NULL),
    CHECK ((remote_id IS NULL) = (creation IS NOT NULL)),
    CHECK (creation IS NULL OR (token IS NOT NULL AND sending IS NOT NULL)),
    CHECK (sending IS NULL OR item IS NOT NULL),
    CHECK (status_repeated = 0 OR status_written_at IS NOT NULL),
    FOREIGN KEY (tracker, project) REFERENCES trackers (id, project),
    FOREIGN KEY (item, project) REFERENCES items (id, project)
) STRICT;
CREATE UNIQUE INDEX one_copy ON remote_items (item) WHERE item IS NOT NULL AND retired IS NULL;
CREATE UNIQUE INDEX one_owner ON remote_items (remote_id) WHERE item IS NOT NULL; -- an issue is one item, also when projects share a place, and while a tracker is disconnected
CREATE INDEX remote_items_issue ON remote_items (remote_id);
CREATE INDEX remote_items_item ON remote_items (item) WHERE item IS NOT NULL;

-- A change on both sides that Piton won't settle by itself (`trackers/copies.rs`, `sync::Question`). Each version is JSON.
CREATE TABLE sync_conflicts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    remote_item INTEGER NOT NULL,
    project INTEGER NOT NULL,
    field TEXT NOT NULL CHECK (field IN ('title', 'text', 'status', 'priority')),
    versions TEXT NOT NULL,                                  -- what both last had, Piton's, and the tracker's: JSON `sync::Versions`
    found_at INTEGER NOT NULL,
    settled_at INTEGER,                                      -- the user answered
    FOREIGN KEY (remote_item, project) REFERENCES remote_items (id, project)
) STRICT;
CREATE UNIQUE INDEX one_open_conflict ON sync_conflicts (remote_item, field) WHERE settled_at IS NULL;

-- The user's trust decisions (`trust.rs`), one per project: the answer, the grants it was given for (JSON), and when.
CREATE TABLE trust (
    folder INTEGER PRIMARY KEY REFERENCES project_folders (id), -- the repository it was given for: it holds for no other
    project INTEGER UNIQUE REFERENCES projects (id) ON DELETE CASCADE, -- NULL: the Assistant's own folder
    decision TEXT NOT NULL CHECK (decision IN ('trusted', 'declined')),
    grants TEXT NOT NULL,
    decided_at INTEGER NOT NULL,
    FOREIGN KEY (folder, project) REFERENCES project_folders (id, project)
) STRICT;

-- The settings of folders above projects the user was asked about, and the answer. A folder's come from repositories, which
-- can change: each set of them is a row, and an answer holds for no other.
CREATE TABLE folder_trust (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL,
    settings TEXT NOT NULL,                                  -- where they came from: JSON `project::repository::KeptSettings`
    decision TEXT CHECK (decision IN ('trusted', 'declined')), -- NULL: asked, not answered
    grants TEXT,
    decided_at INTEGER,
    CHECK ((decision IS NULL) = (grants IS NULL)),
    CHECK ((decision IS NULL) = (decided_at IS NULL))
) STRICT;
CREATE INDEX folder_trust_path ON folder_trust (path);

-- The user's answers for fnox files in a repository: for the project's repository, and the files' contents
-- (`launch::fnox_files::Contents`). Changed ones are another question, with a row of its own.
CREATE TABLE fnox_trust (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    folder INTEGER NOT NULL REFERENCES project_folders (id) ON DELETE CASCADE,
    contents TEXT NOT NULL,
    decision TEXT CHECK (decision IN ('trusted', 'declined')), -- NULL: asked, not answered
    grants TEXT,
    decided_at INTEGER,
    UNIQUE (folder, contents),
    CHECK ((decision IS NULL) = (grants IS NULL)),
    CHECK ((decision IS NULL) = (decided_at IS NULL))
) STRICT;

-- Projects' local files that were seen in Git, by path. It only restricts, so it holds whatever repository is there.
CREATE TABLE local_file_sightings (path TEXT PRIMARY KEY, seen_at INTEGER NOT NULL) STRICT, WITHOUT ROWID;

-- The exception: the user said the file is theirs, for the repository that was there.
CREATE TABLE local_file_claims (
    path TEXT PRIMARY KEY,
    repository TEXT NOT NULL,                                -- JSON `project::repository::Kept`
    claimed_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- What the user said to what a project's files propose (`agreements.rs`): another server for its token, or another way for
-- work to land. `subject` is everything the question showed: JSON `agreements::Subject`. No login or token is in it.
CREATE TABLE agreements (
    project INTEGER NOT NULL REFERENCES projects (id),
    subject TEXT NOT NULL,
    answer TEXT NOT NULL CHECK (answer IN ('allowed', 'denied')),
    answered_at INTEGER NOT NULL,
    PRIMARY KEY (project, subject)
) STRICT;

-- Piton sessions (`sessions.rs`). Their numbers are never reused: apps keep unsent messages by them.
CREATE TABLE sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER REFERENCES projects (id),                -- NULL: the Assistant's
    folder INTEGER NOT NULL REFERENCES project_folders (id), -- where it runs or, archived, ran, and through it the machine; planned while it waits for a new worker
    chat INTEGER REFERENCES chats (id),                      -- the chat it runs; NULL: the user's own
    conversation INTEGER REFERENCES conversations (id),      -- the one it's on, also when that's another session's; NULL until pi named a file
    item TEXT,                                               -- the tracker item it was created for: JSON `relations::TrackerItem`, until sessions start from items
    title TEXT,
    runtime TEXT NOT NULL CHECK (runtime IN ('sandbox', 'host')),
    state TEXT NOT NULL CHECK (state IN ('creating', 'live', 'failed', 'stopped')),
    state_detail TEXT NOT NULL DEFAULT '{}',                 -- the state's own facts, JSON: the run, the step, the error, whether it's archived
    started_by TEXT NOT NULL CHECK (started_by IN ('user', 'chat', 'session')),
    started_by_chat INTEGER,                                 -- a number only: the sessions a deleted chat or session started keep it
    started_by_session INTEGER,
    model TEXT,                                              -- JSON `pi::models::SessionModel`, as its pi last reported it; NULL until it did
    gates TEXT NOT NULL,                                     -- JSON `session::gates::Gates`
    reviewers TEXT NOT NULL,                                 -- the reviewers its reviews use, in order: JSON `pi::models::Reviewers`
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    message_at INTEGER,                                      -- its newest message's time, as its pi reported it
    UNIQUE (id, project),
    FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
    CHECK ((started_by = 'chat') = (started_by_chat IS NOT NULL)),
    CHECK ((started_by = 'session') = (started_by_session IS NOT NULL))
) STRICT;
CREATE INDEX sessions_folder ON sessions (folder);
CREATE TRIGGER session_with_no_project BEFORE INSERT ON sessions
WHEN NEW.project IS NULL AND (SELECT project FROM project_folders WHERE id = NEW.folder) IS NOT NULL
BEGIN SELECT RAISE (ABORT, 'a session with no project in a project''s folder'); END;

-- Agents that work for one session and report back to it, such as reviewers (`subagents.rs`, `session::subagent`).
CREATE TABLE subagents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session INTEGER NOT NULL,                                -- a number only: what it did outlives a deleted session
    kind TEXT NOT NULL CHECK (kind IN ('review')),
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    thinking TEXT,                                           -- NULL: the model's default
    state TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed', 'stopped')), -- stopped: its session's pi ended first
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    CHECK ((state = 'running') = (ended_at IS NULL))
) STRICT;
CREATE INDEX subagents_running ON subagents (session) WHERE state = 'running';

-- What each run used (`runs.rs`, `session::usage`): one row for each model and thinking level in it, added to as its
-- responses end. Rows are never deleted, and hold no text.
CREATE TABLE runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session INTEGER NOT NULL,                                -- a number only: what it used outlives a deleted session
    item INTEGER REFERENCES items (id),                      -- this, its attempt, and its stage are NULL until sessions start from items
    attempt INTEGER,
    stage TEXT,
    machine INTEGER NOT NULL REFERENCES machines (id),
    account TEXT,                                            -- the login's name; NULL until Piton knows accounts
    subagent INTEGER REFERENCES subagents (id),              -- NULL: the session's own agent
    provider TEXT,                                           -- NULL with the model: pi names none, as for what a tool used by itself
    model TEXT,
    thinking TEXT,                                           -- NULL: pi didn't say
    started_at INTEGER NOT NULL,                             -- the run's start, the same in all its rows; between runs, when it was used
    ended_at INTEGER NOT NULL,                               -- when this model's last response in it ended
    input INTEGER NOT NULL,
    output INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cost REAL,                                               -- US dollars, as pi reports it; NULL: unknown
    FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
    CHECK (attempt IS NULL OR item IS NOT NULL),
    CHECK ((provider IS NULL) = (model IS NULL))
) STRICT;
CREATE UNIQUE INDEX run_models ON runs (session, started_at, ifnull(subagent, 0), ifnull(provider, ''), ifnull(model, ''), ifnull(thinking, ''));
CREATE INDEX runs_item ON runs (item) WHERE item IS NOT NULL;

-- The pi files sessions and chats work on or left, each once: it's the session's that has or last had it
-- (`conversations.rs`), and, in a chat's chain, the chat's (`chats.rs`). Of a chat's, the chain says when it was the
-- current one; of any other, the session.
CREATE TABLE conversations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session INTEGER REFERENCES sessions (id),                -- NULL: a chat's, whose session was deleted
    chat INTEGER REFERENCES chats (id),                      -- whose chain it's in; NULL: no chat's
    position INTEGER NOT NULL,                               -- its place in the chat (`chat::ChainLink::place`), else in the session
    machine INTEGER NOT NULL REFERENCES machines (id),       -- where pi writes it
    path TEXT NOT NULL,                                      -- there
    reason TEXT,                                             -- why the chat started it: `chat::Rotation`'s names; NULL for a chat's first
    started_at INTEGER NOT NULL,                             -- when Piton first had it
    message_at INTEGER,                                      -- a chat's: its newest message, by the chain's rule (`Chat::message_at`). A session's is in its own row
    ended_at INTEGER,                                        -- when the session or the chat left it for another
    indexed INTEGER NOT NULL DEFAULT 0 CHECK (indexed IN (0, 1)), -- whether the chats' archive has it
    UNIQUE (machine, path),
    CHECK (session IS NOT NULL OR chat IS NOT NULL),
    CHECK (chat IS NOT NULL OR (reason IS NULL AND message_at IS NULL AND indexed = 0))
) STRICT;
CREATE INDEX conversations_session ON conversations (session);
CREATE INDEX conversations_chat ON conversations (chat, position) WHERE chat IS NOT NULL;

-- A prompt box's unsent text and what it's for; at most one per session.
CREATE TABLE drafts (
    key TEXT PRIMARY KEY,
    text TEXT NOT NULL,                                      -- its parts: JSON `session::message_text::MessageText`
    target TEXT NOT NULL,                                    -- JSON `session::DraftTarget`: a new session's has its project's number
    session INTEGER UNIQUE REFERENCES sessions (id),
    updated_at INTEGER NOT NULL,
    images TEXT NOT NULL DEFAULT '[]'                        -- their listing (JSON, in order); the files are in the state folder's `attachments/`
) STRICT;

-- Work relations (`relations.rs`, `crate::relations`): tracker items with their last-known Status (JSON `Kept`).
CREATE TABLE tracker_items (id TEXT PRIMARY KEY, reference TEXT, title TEXT NOT NULL, url TEXT, status TEXT);

-- Workflow entities per source checkout: planned (no directory, no shape) or started.
CREATE TABLE workflow_entities (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    directory TEXT,
    tracker_item TEXT,
    title TEXT,
    parent INTEGER,
    position INTEGER,
    shape TEXT,                                              -- its branch contract: JSON `WorkflowEntityShape`
    plan TEXT,
    workflow TEXT,                                           -- its workflow state: JSON the pi package's schema defines; the daemon doesn't interpret it
    revision INTEGER NOT NULL DEFAULT 0,                     -- of that state: every write compares and bumps it
    stage TEXT,                                              -- where its work stands: JSON `relations::stage::Stage`
    publication TEXT,                                        -- what its Status owes the tracker: JSON `relations::Publication`; NULL: nothing
    moved_to TEXT,                                           -- the Status it moved to that its parent hasn't been told: a `Lifecycle`'s name
    UNIQUE (source, directory),
    UNIQUE (source, tracker_item),
    CHECK ((directory IS NULL) = (shape IS NULL)),
    CHECK ((tracker_item IS NULL) = (title IS NOT NULL))
);
CREATE INDEX workflow_entities_parent ON workflow_entities (parent);

-- Workflow entities' pull requests, with their last-known state and checks.
CREATE TABLE workflow_entity_pull_requests (
    repository TEXT NOT NULL,
    number INTEGER NOT NULL,
    workflow_entity INTEGER NOT NULL,
    url TEXT NOT NULL,
    head TEXT NOT NULL,
    target TEXT NOT NULL,
    part INTEGER,
    part_title TEXT,
    state TEXT,
    checks TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (repository, number),
    CHECK ((part IS NULL) = (part_title IS NULL))
);
CREATE INDEX workflow_entity_pull_requests_entity ON workflow_entity_pull_requests (workflow_entity);

-- The log of kept state changes.
CREATE TABLE state_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    subject TEXT NOT NULL,
    change TEXT NOT NULL,
    source TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX state_changes_subject ON state_changes (subject);

-- The tracker items each session took up, in order.
CREATE TABLE session_tracker_items (
    session INTEGER NOT NULL,
    position INTEGER NOT NULL,
    tracker_item TEXT NOT NULL,
    taken_at INTEGER NOT NULL,
    PRIMARY KEY (session, position)
);

-- Chats (`chats.rs`, `crate::chat`), one for each thing a chat can be about (`ChatSubject`). Their numbers are never reused:
-- apps keep unsent messages by them.
CREATE TABLE chats (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    about TEXT NOT NULL CHECK (about IN ('app', 'project', 'item', 'scope')), -- nothing makes a scope's yet (#1089)
    project INTEGER REFERENCES projects (id),
    item TEXT,                                               -- an Epic or parent Task: JSON `relations::TrackerItem`, until chats start from items
    scope INTEGER REFERENCES scopes (id),
    session INTEGER REFERENCES sessions (id) ON DELETE SET NULL, -- the session that runs it: named once that was created
    created_at INTEGER NOT NULL,
    retired_at INTEGER,                                      -- in its project's History since then (`chat::Place`); NULL: listed
    gates TEXT,                                              -- JSON `session::gates::Gates`; NULL while it follows the configured defaults
    started_by INTEGER REFERENCES chats (id) ON DELETE SET NULL, -- the chat whose agent started this parent's chat: its messages to its parent go there
    models TEXT,                                             -- JSON `pi::models::ModelChoice`, kept across its sessions; NULL while it follows the defaults
    child_events TEXT,                                       -- subscribed beyond the ones always sent: JSON `messages::events::Subscriptions`; NULL: none
    parent_kind TEXT,                                        -- what a parent's item was found to be: JSON `relations::ParentKind`; NULL for the other chats, and until one is
    CHECK ((about IN ('project', 'item')) = (project IS NOT NULL)),
    CHECK ((about = 'item') = (item IS NOT NULL)),
    CHECK ((about = 'scope') = (scope IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX chat_app ON chats (about) WHERE about = 'app';
CREATE UNIQUE INDEX chat_project ON chats (project) WHERE about = 'project';
CREATE UNIQUE INDEX chat_item ON chats (project, item ->> '$.id') WHERE about = 'item';
CREATE UNIQUE INDEX chat_scope ON chats (scope) WHERE about = 'scope';

-- The archive's full-text index of the turns in chats' finished files, each by its `conversations` row.
CREATE VIRTUAL TABLE chat_archive USING fts5 (text, conversation UNINDEXED, turn UNINDEXED, at UNINDEXED);

-- Messages between agents (`messages.rs`, `crate::messages`).
CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    to_chat INTEGER REFERENCES chats (id),                   -- who it's for: a chat, whichever session runs it,
    to_session INTEGER REFERENCES sessions (id),             -- or a session with no chat
    sender TEXT NOT NULL,                                    -- JSON `Sender`
    sender_name TEXT NOT NULL,
    kind TEXT NOT NULL,                                      -- JSON `MessageKind`
    text TEXT NOT NULL,
    sent_at INTEGER NOT NULL,
    delivery TEXT NOT NULL,                                  -- where its delivery is: JSON `Delivery`
    CHECK ((to_chat IS NULL) <> (to_session IS NULL))
) STRICT;
CREATE INDEX messages_to_chat ON messages (to_chat) WHERE to_chat IS NOT NULL;
CREATE INDEX messages_to_session ON messages (to_session) WHERE to_session IS NOT NULL;

-- The user's devices that take notifications (`devices.rs`), each by its app's own id.
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    address TEXT NOT NULL,                                   -- where to reach it: JSON `notifications::relay::Address`
    registered_at INTEGER NOT NULL
) STRICT;

-- The sessions where something happened the user hasn't seen, with when the newest did (`unread.rs`).
CREATE TABLE unread_sessions (session INTEGER PRIMARY KEY REFERENCES sessions (id), at INTEGER NOT NULL) STRICT;

-- The processes a session's command started that wouldn't end (`processes.rs`).
CREATE TABLE surviving_processes (
    machine INTEGER NOT NULL REFERENCES machines (id),       -- whose process it is: a pid means nothing on another one
    pid INTEGER NOT NULL,
    started INTEGER NOT NULL,                                -- Unix microseconds
    session INTEGER NOT NULL,                                -- no reference: the process outlives a deleted session
    name TEXT NOT NULL,
    command TEXT,                                            -- NULL: the session's pi started it
    PRIMARY KEY (machine, pid, started)
) STRICT;

-- The sessions whose start failed and that don't run yet (`failed_starts.rs`): JSON `session::failed_start::FailedStart`.
CREATE TABLE failed_starts (session INTEGER PRIMARY KEY REFERENCES sessions (id), start TEXT NOT NULL) STRICT;

-- The worker deletions that aren't over (`worker_deletions.rs`), each by its clone's folder, whose state changes with it.
CREATE TABLE clone_deletions (
    folder INTEGER PRIMARY KEY REFERENCES project_folders (id),
    aside TEXT NOT NULL UNIQUE,                              -- where the clone is moved before its files are removed
    deletion TEXT NOT NULL                                   -- JSON: which folder on disk it's for, what was agreed to, and its state
) STRICT;

-- The sessions the user flagged (`flags.rs`), each with its kind's key (`session::flag::FlagKey`), its note, and when it
-- was flagged or last edited.
CREATE TABLE session_flags (
    session INTEGER NOT NULL REFERENCES sessions (id),
    by TEXT NOT NULL CHECK (by IN ('user', 'agent')),        -- who set it: the user, until agents can (#974)
    kind TEXT NOT NULL,
    note TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (session, by)
) STRICT;

-- What sessions' agents showed the user (`previews.rs`, `crate::previews`), each by its session and title.
CREATE TABLE previews (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project INTEGER REFERENCES projects (id),                -- its session's; NULL: the Assistant's
    item INTEGER,                                            -- the work it's for; NULL until sessions start from items (#1133)
    session INTEGER NOT NULL REFERENCES sessions (id),
    title TEXT NOT NULL,
    seen INTEGER NOT NULL DEFAULT 0,                         -- the newest revision the user opened
    changes INTEGER NOT NULL DEFAULT 0,                      -- how often its comments changed
    UNIQUE (session, title),
    FOREIGN KEY (item, project) REFERENCES items (id, project),
    FOREIGN KEY (session, project) REFERENCES sessions (id, project),
    CHECK (item IS NULL OR project IS NOT NULL)
) STRICT;
CREATE TABLE preview_revisions (
    preview INTEGER NOT NULL REFERENCES previews (id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    at INTEGER NOT NULL,
    variants TEXT NOT NULL,                                  -- JSON
    folder TEXT NOT NULL,                                    -- its pages' folder, in the state folder's `previews/`
    PRIMARY KEY (preview, number)
) STRICT;

-- The user's comments on previews (`preview_comments.rs`, `crate::previews::comments`).
CREATE TABLE preview_comments (
    preview INTEGER NOT NULL REFERENCES previews (id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    key TEXT NOT NULL,                                       -- the app's own for it
    revision INTEGER NOT NULL,
    variant INTEGER NOT NULL,
    size TEXT NOT NULL,                                      -- JSON
    target TEXT NOT NULL,                                    -- JSON `crate::target::Target`
    text TEXT NOT NULL,
    at INTEGER NOT NULL,
    sent_at INTEGER,                                         -- NULL: a draft
    sent_with TEXT,                                          -- the message it went with
    answered_in INTEGER,                                     -- the revision the agent's answer came with
    answer TEXT,
    PRIMARY KEY (preview, number),
    UNIQUE (preview, key)
) STRICT;
CREATE INDEX preview_comments_sent_with ON preview_comments (sent_with);

-- The live project apps (`project_apps.rs`).
CREATE TABLE project_apps (
    id TEXT PRIMARY KEY,
    folder INTEGER NOT NULL REFERENCES project_folders (id), -- where it runs
    spec TEXT NOT NULL,                                      -- what else it was started with: JSON `StoredSpec`
    processes TEXT NOT NULL                                  -- JSON, each by its pid and when it started (Unix microseconds)
) STRICT;

-- The project apps the user always allows on the host, each with exactly the definition they saw (JSON `ProjectAppDefinition`).
-- As with `trust`, one per project and app, which ends with the project's trust.
CREATE TABLE project_app_host_answers (
    folder INTEGER NOT NULL REFERENCES project_folders (id), -- the repository it was given for: it holds for no other
    project INTEGER REFERENCES projects (id) ON DELETE CASCADE, -- NULL: the Assistant's own folder
    name TEXT NOT NULL,
    definition TEXT NOT NULL,
    PRIMARY KEY (folder, name),
    UNIQUE (project, name),
    FOREIGN KEY (folder, project) REFERENCES project_folders (id, project)
) STRICT;

-- For each branch agents ship into, who's in line, in order (`merge_queue.rs`): JSON `merge_queue::Queue`.
CREATE TABLE merge_queues (
    repository TEXT NOT NULL,
    branch TEXT NOT NULL,
    entries TEXT NOT NULL,
    PRIMARY KEY (repository, branch)
);

-- The entity each session works on: a local Task has no item to find it by.
CREATE TABLE session_workflow_entities (session INTEGER PRIMARY KEY, workflow_entity INTEGER NOT NULL);

-- The open blockers of each started entity (`blockers.rs`).
CREATE TABLE workflow_entity_blockers (
    workflow_entity INTEGER NOT NULL,
    blocker TEXT NOT NULL,                                   -- what blocks it: JSON `relations::blocker::BlockerKey`
    hold TEXT NOT NULL,                                      -- whether it waits for that or the user waived it: JSON `Hold`
    PRIMARY KEY (workflow_entity, blocker)
);
