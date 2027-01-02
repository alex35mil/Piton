-- The schema designed in next-architecture.md. The first part is #1070's; the end is what #1089 and #1090 add.
PRAGMA application_id = 0x5049544F;   -- a database of this design, whatever its version

-- Times are Unix milliseconds. IDs are the host's, never reused, and never a path or a provider's number.
-- Work rows carry their project, and references to other work rows include it, so work can't cross projects by mistake.
-- Preferences are in the user's configuration files, never here: a scope's logins and runners, what a tracker brings in, label groups.
-- Items, sessions, and chats are never removed: deleting one empties it, and history keeps pointing at the row.

-- ───────────── Where things are ─────────────
CREATE TABLE host (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  host_id TEXT NOT NULL
) STRICT;

CREATE TABLE machines (            -- the host is one; runners join with #1090
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  role TEXT NOT NULL CHECK (role IN ('host', 'runner')),
  name TEXT NOT NULL,
  system TEXT NOT NULL CHECK (system IN ('macos', 'linux')),
  added_at INTEGER NOT NULL,
  removed_at INTEGER
) STRICT;
CREATE UNIQUE INDEX one_host ON machines (role) WHERE role = 'host';

CREATE TABLE scopes (              -- the scopes seen so far; one default scope until #1089 lets the user make others. Their nesting is their folders'
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  key TEXT NOT NULL UNIQUE,        -- the id in the user's own configuration file; 'default' for the default one
  removed_at INTEGER               -- no configuration names it any more
) STRICT;

CREATE TABLE projects (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope INTEGER NOT NULL REFERENCES scopes (id),
  name TEXT NOT NULL,
  next_item INTEGER NOT NULL DEFAULT 1,   -- the next P- number
  last_used_at INTEGER
) STRICT;

CREATE TABLE project_folders (     -- the source, a worker's clone, or the Assistant's folder, on one machine; the row outlives the folder
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER REFERENCES projects (id),              -- none: the Assistant's own folder
  machine INTEGER NOT NULL REFERENCES machines (id),
  kind TEXT NOT NULL CHECK (kind IN ('source', 'clone', 'assistant')),
  name TEXT NOT NULL,
  path TEXT,                                             -- none until it's created
  base TEXT,                                             -- a clone's base branch
  item INTEGER,                                          -- the work a clone is for, also before it starts; until #1133 a tracker item's ID
  attempt INTEGER,                                       -- with #1133, since it's named together with its item
  repository TEXT,                                       -- which one it is: a source's once Piton looked, a clone's Piton made
  mark TEXT,                                             -- a source's newest HEAD log entry at the last look, hashed
  first_commits TEXT,                                    -- a source's: tells an unrelated repository from another clone
  state TEXT NOT NULL CHECK (state IN ('planned', 'present', 'deleting', 'deleted', 'unplaced')), -- unplaced: for unsent text an earlier app kept with only a path; goes with #1191
  created_at INTEGER NOT NULL,
  deleted_at INTEGER,
  UNIQUE (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
  CHECK (attempt IS NULL OR item IS NOT NULL),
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

CREATE TRIGGER folder_kind_fixed BEFORE UPDATE OF kind, project, machine ON project_folders WHEN NEW.kind <> OLD.kind OR NEW.project IS NOT OLD.project OR NEW.machine <> OLD.machine
BEGIN SELECT RAISE (ABORT, 'a folder keeps its kind, project, and machine'); END;

CREATE TABLE trust (               -- the user's answer for a repository's committed grants, one per project
  folder INTEGER PRIMARY KEY REFERENCES project_folders (id), -- the repository it was given for
  project INTEGER UNIQUE REFERENCES projects (id) ON DELETE CASCADE, -- none: the Assistant's own folder
  decision TEXT NOT NULL CHECK (decision IN ('trusted', 'declined')),
  grants TEXT NOT NULL,
  decided_at INTEGER NOT NULL,
  FOREIGN KEY (folder, project) REFERENCES project_folders (id, project)
) STRICT;
CREATE TABLE folder_trust (        -- the same for the settings of folders above projects, per place they come from
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path TEXT NOT NULL,
  settings TEXT NOT NULL,
  decision TEXT CHECK (decision IN ('trusted', 'declined')), -- none: asked, not answered
  grants TEXT,
  decided_at INTEGER,
  CHECK ((decision IS NULL) = (grants IS NULL)),
  CHECK ((decision IS NULL) = (decided_at IS NULL))
) STRICT;
CREATE INDEX folder_trust_path ON folder_trust (path);
CREATE TABLE fnox_trust (          -- the same for fnox files in a repository: for the project's repository and their contents
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  folder INTEGER NOT NULL REFERENCES project_folders (id) ON DELETE CASCADE,
  contents TEXT NOT NULL,
  decision TEXT CHECK (decision IN ('trusted', 'declined')), -- none: asked, not answered
  grants TEXT,
  decided_at INTEGER,
  UNIQUE (folder, contents),
  CHECK ((decision IS NULL) = (grants IS NULL)),
  CHECK ((decision IS NULL) = (decided_at IS NULL))
) STRICT;
CREATE TABLE local_file_sightings (path TEXT PRIMARY KEY, seen_at INTEGER NOT NULL) STRICT, WITHOUT ROWID; -- local files seen in Git
CREATE TABLE local_file_claims (   -- the user's exception, for one repository
  path TEXT PRIMARY KEY,
  repository TEXT NOT NULL,
  claimed_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- ───────────── Work ─────────────
CREATE TABLE items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  number INTEGER NOT NULL,                               -- P-12, permanent
  kind TEXT NOT NULL CHECK (kind IN ('task', 'epic', 'review')),
  work TEXT CHECK (work IN ('feature', 'bugfix', 'refactor', 'chore', 'research', 'audit')),
  title TEXT NOT NULL,
  text TEXT NOT NULL DEFAULT '',                         -- the request; the tracker's description
  text_written_with TEXT,                                -- the harness and model that wrote it, for its signature; none: the user's own words
  state TEXT NOT NULL CHECK (state IN ('backlog', 'todo', 'in_progress', 'done', 'canceled')),
  priority INTEGER CHECK (priority >= 1),                -- its place in the configured Priorities; 1 is the most urgent
  rank TEXT NOT NULL,                                    -- the order the user drags it into; synced only where the project mirrors its tracker
  parent INTEGER,
  plan_position INTEGER,                                 -- its place in the parent's agreed Task list; none: added outside of it; with #1132
  parent_untold TEXT,                                    -- the state its parent's agent hasn't been told of yet; with #1133
  parent_remote INTEGER REFERENCES remote_items (id),    -- its parent is an issue Piton only knows about; with #1154
  sharing TEXT NOT NULL CHECK (sharing IN ('private', 'shared')),   -- with #1149
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  closed_at INTEGER,
  held_at INTEGER,                                       -- on hold since; its state and stage stay; all three with #1182
  hold_note TEXT,
  held_by TEXT CHECK (held_by IN ('user', 'agent')),
  deleted_at INTEGER,                                    -- emptied; only its number, state, and history are left; with #1169
  UNIQUE (project, number),
  UNIQUE (id, project),
  FOREIGN KEY (parent, project) REFERENCES items (id, project),
  CHECK (parent IS NULL OR parent <> id),
  CHECK (parent IS NULL OR parent_remote IS NULL),
  CHECK (kind = 'task' OR work IS NULL),
  CHECK ((state IN ('done', 'canceled')) = (closed_at IS NOT NULL)),
  CHECK (held_at IS NULL OR closed_at IS NULL),
  CHECK ((held_at IS NULL) = (held_by IS NULL)),
  CHECK (hold_note IS NULL OR held_at IS NOT NULL),
  CHECK (deleted_at IS NULL OR (title = '' AND text = '' AND closed_at IS NOT NULL AND parent IS NULL AND parent_remote IS NULL))
) STRICT;
CREATE INDEX items_board ON items (project, state, rank) WHERE deleted_at IS NULL;
CREATE INDEX items_parent ON items (parent);

CREATE TABLE attempts (            -- one line of work on an item: its branch, project_folders, sessions, deliveries
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL,
  project INTEGER NOT NULL,
  number INTEGER NOT NULL,
  stage TEXT NOT NULL CHECK (stage IN ('planning', 'implementing', 'ready', 'kept', 'dropped')),
  branch TEXT,                                           -- the working branch, or an Epic's umbrella
  start TEXT,                                            -- the branch it starts from
  target TEXT,                                           -- the branch it ships into
  in_parts INTEGER NOT NULL DEFAULT 0 CHECK (in_parts IN (0, 1)),   -- several deliveries one after another; set before the first is submitted, or when a Task that shipped whole is reopened; only the user says it's done
  accepted_list TEXT,                                    -- the subtasks as the user accepted them: titles, kinds, blockers, order, and branch relation; with #1132
  subtasks_into TEXT CHECK (subtasks_into IN ('target', 'branch')),   -- where its subtasks ship: its target, or its own umbrella branch
  workflow TEXT NOT NULL DEFAULT '{}',                   -- the workflow's own notes; the daemon doesn't read them; with #1135, and so is revision
  revision INTEGER NOT NULL DEFAULT 0,                   -- compared and raised by every write of `workflow`
  ready_content TEXT,                                    -- what the branch held when it was reported ready, to tell a later change; JSON, also when it couldn't be read
  wait_over TEXT,                                        -- what ended its item's wait, until its agent is told; JSON
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  UNIQUE (item, number),
  UNIQUE (id, item),
  UNIQUE (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  CHECK ((stage IN ('kept', 'dropped')) = (ended_at IS NOT NULL)),
  CHECK ((stage = 'ready') = (ready_content IS NOT NULL)),
  CHECK (wait_over IS NULL OR stage IN ('planning', 'implementing')),
  CHECK (CASE                                            -- its own branch has a start and a target; an umbrella branch may not be made yet, and starts from the target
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

CREATE TABLE merges (              -- what landed in a branch, and when; the record a release is made from
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  target TEXT NOT NULL,
  commit_id TEXT,                                        -- none only for merges from before Piton kept it
  how TEXT NOT NULL CHECK (how IN ('pull_request', 'local', 'direct', 'outside')),   -- direct: commits made on the target; outside: merged elsewhere, found there
  at INTEGER NOT NULL,
  UNIQUE (id, project)
) STRICT;

CREATE TABLE deliveries (          -- one branch on its way into another: a whole Task, or one part of it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  attempt INTEGER NOT NULL,
  project INTEGER NOT NULL,
  position INTEGER NOT NULL,
  title TEXT,                                            -- a part's title; none for one dropped before the attempt shipped in parts
  branch TEXT NOT NULL,
  target TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('open', 'submitted', 'merged', 'dropped')),
  submitted_at INTEGER,                                  -- when it was first submitted, whatever became of it since
  approved_commit TEXT,                                  -- "ship it" was said about this commit; it merges once the forge allows it; this and the other approvals with #1174
  merge_message TEXT,                                    -- the merge's title and text, from the agent that asked to ship; with #1172, and so is merge_method
  merge_method TEXT CHECK (merge_method IN ('squash', 'merge', 'rebase', 'direct')),   -- the one that was approved, with the target above
  covered_commit TEXT,                                   -- the commit the approval covers now: the approved one, a fix for the checks, or an update from the target; only this one merges
  approved_target_commit TEXT,                           -- someone else's PR: the target's commit it was reviewed with; another one needs a new approval; with #1181, and so are its triggers
  approved_at INTEGER,
  approved_by TEXT CHECK (approved_by IN ('user', 'gate')),   -- gate: the session's gate doesn't wait for the user
  merge INTEGER,
  dropped_because TEXT CHECK (dropped_because IN ('given_up', 'replaced', 'attempt_dropped', 'landed_unseen')),   -- landed_unseen: the user says it's done, and no merge was found; a merged one keeps it when it was dropped by itself before
  UNIQUE (attempt, position),
  UNIQUE (id, attempt),
  UNIQUE (id, project),
  FOREIGN KEY (attempt, project) REFERENCES attempts (id, project),
  FOREIGN KEY (merge, project) REFERENCES merges (id, project),
  CHECK (state <> 'submitted' OR submitted_at IS NOT NULL),
  CHECK ((state = 'merged') = (merge IS NOT NULL)),
  CHECK ((approved_commit IS NULL) = (approved_at IS NULL) AND (approved_at IS NULL) = (approved_by IS NULL) AND (approved_at IS NULL) = (covered_commit IS NULL)),
  CHECK (approved_at IS NULL OR state IN ('submitted', 'merged')),
  CHECK (approved_at IS NULL OR merge_method IS NOT NULL),
  CHECK (approved_target_commit IS NULL OR approved_at IS NOT NULL),
  CHECK (state <> 'dropped' OR dropped_because IS NOT NULL),
  CHECK (dropped_because IS NULL OR state = 'dropped' OR (state = 'merged' AND dropped_because IN ('given_up', 'replaced')))
) STRICT;

CREATE TABLE pull_requests (       -- the forge's copy of a delivery, someone else's to review (with a delivery once it's to be merged), or one waiting in the inbox
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  repository TEXT NOT NULL,                              -- github:github.com/owner/name; the host too, for GitHub Enterprise
  number INTEGER NOT NULL,
  url TEXT NOT NULL,
  title TEXT NOT NULL,
  delivery INTEGER,                                      -- never none until #1159 and #1181
  review INTEGER,                                        -- with #1181
  inbox TEXT CHECK (inbox IN ('waiting', 'declined')),   -- with #1159
  state TEXT CHECK (state IN ('draft', 'open', 'merged', 'closed')),
  checks TEXT,                                           -- each check and required review, as last read, JSON; with #1174, until then passing, failing, or pending
  read_at INTEGER,
  UNIQUE (repository, number),
  FOREIGN KEY (delivery, project) REFERENCES deliveries (id, project),
  FOREIGN KEY (review, project) REFERENCES items (id, project),
  CHECK ((state IS NULL) = (read_at IS NULL)),
  CHECK (checks IS NULL OR read_at IS NOT NULL),
  CHECK ((inbox IS NOT NULL) = (delivery IS NULL AND review IS NULL))
) STRICT;
CREATE INDEX pull_requests_delivery ON pull_requests (delivery);

-- Dropping an attempt stops whatever of it could still ship.
CREATE TRIGGER dropped_attempt_ships_nothing AFTER UPDATE OF stage ON attempts WHEN NEW.stage = 'dropped'
BEGIN
  DELETE FROM merge_queue WHERE delivery IN (SELECT id FROM deliveries WHERE attempt = NEW.id);   -- with #1172
  UPDATE deliveries SET state = 'dropped', dropped_because = 'attempt_dropped', approved_commit = NULL, covered_commit = NULL, approved_target_commit = NULL, approved_at = NULL, approved_by = NULL
    WHERE attempt = NEW.id AND state IN ('open', 'submitted');
END;

CREATE TRIGGER review_approval_names_its_target BEFORE UPDATE OF approved_at, approved_target_commit ON deliveries
WHEN NEW.approved_at IS NOT NULL AND NEW.approved_target_commit IS NULL AND EXISTS (SELECT 1 FROM attempts a JOIN items i ON i.id = a.item WHERE a.id = NEW.attempt AND i.kind = 'review')
BEGIN SELECT RAISE (ABORT, 'an approval of someone else''s PR names the target commit it was reviewed with'); END;
CREATE TRIGGER review_approval_names_its_target_added BEFORE INSERT ON deliveries
WHEN NEW.approved_at IS NOT NULL AND NEW.approved_target_commit IS NULL AND EXISTS (SELECT 1 FROM attempts a JOIN items i ON i.id = a.item WHERE a.id = NEW.attempt AND i.kind = 'review')
BEGIN SELECT RAISE (ABORT, 'an approval of someone else''s PR names the target commit it was reviewed with'); END;

CREATE TABLE documents (           -- plan, notes, result, …: the host's record; files in a folder are working copies
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL,
  project INTEGER NOT NULL,
  attempt INTEGER NOT NULL,
  delivery INTEGER,                                      -- a part's own result; with #1135
  path TEXT NOT NULL,                                    -- in the attempt's work folder: plan.md, which says what it is
  shown INTEGER NOT NULL,                                -- the revision it shows; a clashing one is newer and isn't shown
  removed_at INTEGER,                                    -- its file was deleted; its revisions stay
  UNIQUE (id, item),
  UNIQUE (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
  FOREIGN KEY (delivery, attempt) REFERENCES deliveries (id, attempt),
  FOREIGN KEY (id, shown) REFERENCES document_revisions (document, number) DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE UNIQUE INDEX document_names ON documents (attempt, ifnull(delivery, 0), path);
CREATE TABLE document_revisions (
  document INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  text TEXT NOT NULL,
  by TEXT NOT NULL CHECK (by IN ('user', 'agent', 'folder', 'piton')),   -- folder: found in the file, whoever wrote it; piton: two versions merged
  written_with TEXT,                                     -- the harness and model, for the signature when it's published
  session INTEGER REFERENCES sessions (id),              -- with #1133
  at INTEGER NOT NULL,
  PRIMARY KEY (document, number)
) STRICT, WITHOUT ROWID;

CREATE TABLE working_copies (      -- the revision a machine's file was written from or last saved as; `folder` is the source there, which its clones link to
  folder INTEGER NOT NULL,
  document INTEGER NOT NULL,
  project INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  PRIMARY KEY (folder, document),
  FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
  FOREIGN KEY (document, project) REFERENCES documents (id, project) ON DELETE CASCADE,
  FOREIGN KEY (document, revision) REFERENCES document_revisions (document, number) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE document_conflicts (  -- the app and an agent changed the same lines; the document goes on showing its own revision
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  document INTEGER NOT NULL,
  project INTEGER NOT NULL,
  base INTEGER,                                          -- the revision both started from; none: two new files
  theirs INTEGER NOT NULL,                               -- the revision that isn't shown
  folder INTEGER,                                      -- where the other version was written; none: in an app
  found_at INTEGER NOT NULL,
  settled_at INTEGER,
  FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
  FOREIGN KEY (document, project) REFERENCES documents (id, project) ON DELETE CASCADE,
  FOREIGN KEY (document, base) REFERENCES document_revisions (document, number) ON DELETE CASCADE,
  FOREIGN KEY (document, theirs) REFERENCES document_revisions (document, number) ON DELETE CASCADE
) STRICT;
CREATE UNIQUE INDEX one_open_document_conflict ON document_conflicts (document, folder) WHERE settled_at IS NULL AND folder IS NOT NULL;

CREATE TRIGGER working_copies_in_a_source BEFORE INSERT ON working_copies WHEN (SELECT kind FROM project_folders WHERE id = NEW.folder) = 'clone'
BEGIN SELECT RAISE (ABORT, 'work files are in the source, not in a clone'); END;
CREATE TRIGGER working_copies_stay_in_a_source BEFORE UPDATE OF folder ON working_copies WHEN (SELECT kind FROM project_folders WHERE id = NEW.folder) = 'clone'
BEGIN SELECT RAISE (ABORT, 'work files are in the source, not in a clone'); END;

CREATE TABLE item_files (          -- designs, images, and other files of the work that aren't Markdown; the newest version, kept in the state folder
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL,
  project INTEGER NOT NULL,
  attempt INTEGER NOT NULL,
  path TEXT NOT NULL,                                    -- in the item's work folder: designs/a.html
  content TEXT NOT NULL,                                 -- the kept file's name: its SHA-256
  size INTEGER NOT NULL,
  at INTEGER NOT NULL,
  removed_at INTEGER,                                    -- it was deleted; its content stays
  UNIQUE (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
  CHECK (path <> '' AND '/' || path || '/' NOT LIKE '%/../%' AND path NOT LIKE '/%')
) STRICT;
CREATE UNIQUE INDEX item_file_paths ON item_files (attempt, path);
CREATE TABLE working_files (       -- the same for the other files, to tell a change on both sides; with #1090, since on one machine only the folder changes them
  folder INTEGER NOT NULL,
  file INTEGER NOT NULL,
  project INTEGER NOT NULL,
  content TEXT NOT NULL,
  PRIMARY KEY (folder, file),
  FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
  FOREIGN KEY (file, project) REFERENCES item_files (id, project) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

CREATE TRIGGER working_files_in_a_source BEFORE INSERT ON working_files WHEN (SELECT kind FROM project_folders WHERE id = NEW.folder) = 'clone'
BEGIN SELECT RAISE (ABORT, 'work files are in the source, not in a clone'); END;
CREATE TRIGGER working_files_stay_in_a_source BEFORE UPDATE OF folder ON working_files WHEN (SELECT kind FROM project_folders WHERE id = NEW.folder) = 'clone'
BEGIN SELECT RAISE (ABORT, 'work files are in the source, not in a clone'); END;

CREATE TABLE review_rounds (       -- one review of an attempt, by one or more reviewers
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  attempt INTEGER NOT NULL REFERENCES attempts (id),
  delivery INTEGER,                                      -- a part's own rounds
  phase TEXT NOT NULL CHECK (phase IN ('plan', 'interim', 'final', 'conflict-plan', 'conflict-merge')),
  number INTEGER NOT NULL,
  verifies INTEGER,                                      -- the round whose fixes it checks; none: a full review
  new_review TEXT,                                       -- what changed since a finished review, which this one follows
  at INTEGER NOT NULL,
  UNIQUE (id, attempt),
  FOREIGN KEY (delivery, attempt) REFERENCES deliveries (id, attempt),
  FOREIGN KEY (verifies, attempt) REFERENCES review_rounds (id, attempt),
  CHECK (phase <> 'plan' OR delivery IS NULL),
  CHECK (new_review IS NULL OR (verifies IS NULL AND phase IN ('plan', 'final')))
) STRICT;
CREATE UNIQUE INDEX review_round_numbers ON review_rounds (attempt, ifnull(delivery, 0), phase, number);
CREATE TABLE review_reports (      -- a reviewer in a round, from the round's start, and what it found
  round INTEGER NOT NULL REFERENCES review_rounds (id) ON DELETE CASCADE,
  position INTEGER NOT NULL,                             -- the reviewer's place in the user's list
  reviewer TEXT NOT NULL,                                -- its model, as shown
  subagent INTEGER UNIQUE REFERENCES subagents (id),     -- none: it never ran, or it's from before Piton kept them
  report TEXT,                                           -- its findings and signoff, JSON; none while it runs, or when it has none
  responses TEXT,                                        -- what the agent rejected or left to the user, JSON
  PRIMARY KEY (round, position),
  CHECK ((report IS NULL) = (responses IS NULL))
) STRICT;

CREATE TABLE comments (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id),
  author TEXT NOT NULL CHECK (author IN ('user', 'agent', 'person')),
  person TEXT,                                           -- a person's name on the tracker
  written_with TEXT,                                     -- an agent's harness and model, for the signature when it's shared, however much later
  text TEXT NOT NULL,
  sharing TEXT NOT NULL CHECK (sharing IN ('private', 'shared')),   -- with #1131
  created_at INTEGER NOT NULL,
  edited_at INTEGER,
  deleted_at INTEGER,                                    -- with #1169
  UNIQUE (id, item),
  CHECK ((author = 'person') = (person IS NOT NULL)),
  CHECK ((author = 'agent') = (written_with IS NOT NULL))
) STRICT;
CREATE INDEX comments_item ON comments (item, created_at);

CREATE TABLE labels (              -- which group a label is in, and whether an item may have several of it, is configured; the daemon enforces it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  color TEXT,                                            -- of one the configuration doesn't name; with #1153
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

-- ───────────── Trackers ─────────────
CREATE TABLE trackers (            -- a project's connection to one tracker; a project that switches keeps the old row. `seen`, `checked_at`: with #1151; the orders: with #1158
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  provider TEXT NOT NULL CHECK (provider IN ('github', 'linear')),
  place TEXT NOT NULL,                                   -- github:github.com/owner/name, or linear:<team id>; projects may share one
  seen TEXT NOT NULL DEFAULT '{}',                       -- where the last check stopped (times, ETags); the provider's own shape
  agreed_order TEXT,                                     -- the open items' order both sides last had, as their remote_items; only while the project mirrors it
  sending_order TEXT,                                    -- the items a write is moving, until it's confirmed
  checked_at INTEGER,
  yes TEXT,                                              -- everything the user's newest yes showed them, answers included (JSON): the connection is paused while their files say anything else
  connected_at INTEGER NOT NULL,
  times INTEGER NOT NULL DEFAULT 1,                      -- how often it was connected: what was read in an earlier time is dropped
  disconnected_at INTEGER,
  CHECK ((yes IS NULL) = (disconnected_at IS NOT NULL)),
  CHECK (sending_order IS NULL OR agreed_order IS NOT NULL),
  UNIQUE (project, place),                               -- connecting the same place again uses the row it had
  UNIQUE (id, project)
) STRICT;
CREATE UNIQUE INDEX one_tracker ON trackers (project) WHERE disconnected_at IS NULL;

CREATE TABLE remote_items (        -- an issue, a Linear Project, or a pull request's own card on a GitHub Project: an item's other copy, or one Piton only knows about. With #1147: `item`, `remote_id` (until #1184 a reference to `tracker_items`, which has its title), `finished`, `read_at`, `gone_at`, `retired`. With #1150: `token`, `creation`, `sending`, `agreed`, `edited`, `status_written_at`, `status_repeated`, and `remote_id` may be empty. Each other column says its Task
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  tracker INTEGER NOT NULL,
  project INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('issue', 'project', 'pull_request')),
  item INTEGER,                                          -- none: only known about
  inbox TEXT CHECK (inbox IN ('waiting', 'declined')),   -- someone else's, for the user to accept; nothing is sent either way; with #1151
  parent INTEGER,                                        -- someone else's Task under the user's item; with #1154
  token TEXT UNIQUE,                                     -- Piton's own ID for it, sent with its creation; none: Piton didn't create it
  creation TEXT CHECK (creation IN ('sending', 'unsure')),   -- asked for and not confirmed; an unsure one is never repeated by itself
  remote_id TEXT,                                        -- none until its creation is confirmed
  reference TEXT,                                        -- #12, ENG-12; a Linear Project has its name
  url TEXT,
  title TEXT NOT NULL,
  status TEXT,                                           -- the tracker's own Status, also when Piton's state differs
  finished INTEGER NOT NULL DEFAULT 0 CHECK (finished IN (0, 1)),   -- Done or Canceled, or closed there with no Status that says so: what waits for an issue Piton only knows about goes by it
  status_written_at INTEGER,                             -- Piton's last Status write
  status_check_at INTEGER,                               -- when to look whether it held, whoever is around; none: looked; with #1152
  status_repeated INTEGER NOT NULL DEFAULT 0 CHECK (status_repeated IN (0, 1)),   -- it was written once more; after that it's left alone
  assignee TEXT,
  assigned_to_user INTEGER NOT NULL DEFAULT 0 CHECK (assigned_to_user IN (0, 1)),
  author TEXT,
  agreed TEXT NOT NULL DEFAULT '{}',                     -- each field's value both sides last had, as a pair: Piton's, and as the tracker returned it
  sending TEXT,                                          -- what a creation or a write is sending, kept until it's confirmed and checked
  edited TEXT NOT NULL DEFAULT '{}',                     -- when each field was last changed in Piton; decides which change is newer
  remote_changed_at TEXT,
  read_at INTEGER NOT NULL,                              -- when it was last read: an older read changes nothing
  gone_at INTEGER,                                       -- deleted there, or no longer readable
  retired TEXT CHECK (retired IN ('replaced', 'disconnected')),   -- by another copy, or with its tracker, which brings only these back
  push_after INTEGER,                                    -- when to send what differs, never whether: that follows from the values; with #1152, and so are the next two
  push_failures INTEGER NOT NULL DEFAULT 0,
  push_error TEXT,
  UNIQUE (tracker, remote_id),
  UNIQUE (id, item),
  UNIQUE (id, project),
  FOREIGN KEY (tracker, project) REFERENCES trackers (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  FOREIGN KEY (parent, project) REFERENCES items (id, project),
  CHECK ((remote_id IS NULL) = (reference IS NULL)),
  CHECK (remote_id IS NOT NULL OR item IS NOT NULL),
  CHECK ((remote_id IS NULL) = (creation IS NOT NULL)),
  CHECK (creation IS NULL OR (token IS NOT NULL AND sending IS NOT NULL)),
  CHECK (item IS NULL OR (parent IS NULL AND inbox IS NULL))
) STRICT;
CREATE UNIQUE INDEX one_copy ON remote_items (item) WHERE item IS NOT NULL AND retired IS NULL;
CREATE UNIQUE INDEX one_owner ON remote_items (remote_id) WHERE item IS NOT NULL;   -- an issue is one item, when projects share a place and while a tracker is disconnected too
CREATE INDEX remote_items_push ON remote_items (push_after) WHERE push_after IS NOT NULL;
CREATE INDEX remote_items_reference ON remote_items (reference);

CREATE TABLE remote_comments (     -- with #1156
  comment INTEGER NOT NULL,
  remote_item INTEGER NOT NULL,
  item INTEGER NOT NULL,
  token TEXT NOT NULL UNIQUE,
  creation TEXT CHECK (creation IN ('sending', 'unsure')),
  remote_id TEXT,
  agreed TEXT NOT NULL DEFAULT '{}',                     -- its text both sides last had, as a pair
  sending TEXT,
  PRIMARY KEY (comment, remote_item),
  UNIQUE (remote_item, remote_id),
  FOREIGN KEY (comment, item) REFERENCES comments (id, item),
  FOREIGN KEY (remote_item, item) REFERENCES remote_items (id, item),
  CHECK (remote_id IS NULL OR creation IS NULL)
) STRICT, WITHOUT ROWID;

CREATE TABLE published_documents ( -- a plan or result as the tracker shows it: GitHub's comment, Linear's document
  document INTEGER NOT NULL,
  remote_item INTEGER NOT NULL,
  item INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('comment', 'document')),
  token TEXT NOT NULL UNIQUE,
  creation TEXT CHECK (creation IN ('sending', 'unsure')),
  remote_id TEXT,
  revision INTEGER,                                      -- the revision shown there
  PRIMARY KEY (document, remote_item),
  FOREIGN KEY (document, item) REFERENCES documents (id, item) ON DELETE CASCADE,
  FOREIGN KEY (remote_item, item) REFERENCES remote_items (id, item),
  CHECK (remote_id IS NULL OR creation IS NULL)
) STRICT, WITHOUT ROWID;

CREATE TABLE sync_conflicts (      -- a change on both sides that Piton won't settle by itself; with #1150 for the title, text, Status, and Priority
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  remote_item INTEGER NOT NULL,
  project INTEGER NOT NULL,
  comment INTEGER,                                       -- the clash is in this comment; with #1156
  field TEXT NOT NULL CHECK (field IN ('title', 'text', 'status', 'priority', 'parent', 'label')),   -- parent with #1154, label with #1153
  label_group TEXT,                                      -- which configured group's label; with #1153
  versions TEXT NOT NULL,                                -- what both last had, Piton's, and the tracker's, JSON
  found_at INTEGER NOT NULL,
  settled_at INTEGER,
  FOREIGN KEY (remote_item, project) REFERENCES remote_items (id, project),
  FOREIGN KEY (comment, remote_item) REFERENCES remote_comments (comment, remote_item),
  CHECK (comment IS NULL OR field = 'text'),
  CHECK ((label_group IS NOT NULL) = (field = 'label'))
) STRICT;
CREATE UNIQUE INDEX one_open_conflict ON sync_conflicts (remote_item, ifnull(comment, 0), field, ifnull(label_group, '')) WHERE settled_at IS NULL;

CREATE TABLE blockers (            -- the item waits for another item, of any project, or for an issue Piton only knows about
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id),
  by_item INTEGER REFERENCES items (id),
  by_remote INTEGER REFERENCES remote_items (id),        -- never an item's copy: that item blocks then
  waived_at INTEGER,                                     -- the user said to go on without waiting, until the blocker finishes
  CHECK ((by_item IS NULL) <> (by_remote IS NULL)),
  CHECK (by_item IS NULL OR by_item <> item),
  UNIQUE (item, by_item),
  UNIQUE (item, by_remote)
) STRICT;
CREATE INDEX blockers_by_item ON blockers (by_item);
CREATE INDEX blockers_by_remote ON blockers (by_remote);

-- ───────────── Sessions and chats ─────────────
CREATE TABLE app_changes (         -- the changes of work an app asked for and that were applied, by the app's own key, so one sent again isn't applied twice; dropped after 90 days
  key TEXT PRIMARY KEY,
  item INTEGER NOT NULL REFERENCES items (id),           -- what it was about
  at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE INDEX app_changes_at ON app_changes (at);

CREATE TABLE chats (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  about TEXT NOT NULL CHECK (about IN ('app', 'project', 'item', 'scope')),
  project INTEGER REFERENCES projects (id),
  item INTEGER,                                          -- until #1133 the tracker item, JSON, one chat for each in a project, with its kind beside it (parent_kind)
  scope INTEGER REFERENCES scopes (id),                  -- a scope's own chat, with no project or item; only room for it until #1089
  session INTEGER REFERENCES sessions (id),              -- the one that runs it: a new one is named once it was created, so the newest of its sessions isn't always it
  created_at INTEGER NOT NULL,
  started_by INTEGER REFERENCES chats (id),
  retired_at INTEGER,
  deleted_at INTEGER,
  gates TEXT, models TEXT, child_events TEXT,
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  CHECK ((about IN ('project', 'item')) = (project IS NOT NULL)),
  CHECK ((about = 'item') = (item IS NOT NULL)),
  CHECK ((about = 'scope') = (scope IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX chat_app ON chats (about) WHERE about = 'app' AND deleted_at IS NULL;
CREATE UNIQUE INDEX chat_project ON chats (project) WHERE about = 'project' AND deleted_at IS NULL;
CREATE UNIQUE INDEX chat_item ON chats (item) WHERE about = 'item' AND deleted_at IS NULL;
CREATE UNIQUE INDEX chat_scope ON chats (scope) WHERE about = 'scope' AND deleted_at IS NULL;

CREATE TABLE sessions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,                  -- today's keys carry over
  project INTEGER REFERENCES projects (id),              -- none: the Assistant's
  folder INTEGER NOT NULL REFERENCES project_folders (id),   -- and through it, the machine
  chat INTEGER REFERENCES chats (id),                    -- the chat it runs
  conversation INTEGER REFERENCES conversations (id),    -- the one it's on; two sessions can be on one file, which is one row and one session's
  item INTEGER,                                          -- the work it's on now; until #1120 and #1133 the tracker item it was created for, JSON
  attempt INTEGER,                                       -- with #1133, since it's named together with its item
  title TEXT,
  runtime TEXT NOT NULL CHECK (runtime IN ('sandbox', 'host')),
  state TEXT NOT NULL CHECK (state IN ('creating', 'live', 'failed', 'stopped')),
  state_detail TEXT NOT NULL DEFAULT '{}',               -- the state's own facts: the run, the step, the error, whether it's archived
  started_by TEXT NOT NULL CHECK (started_by IN ('user', 'chat', 'session')),
  started_by_chat INTEGER REFERENCES chats (id),         -- these two refer to rows with #1169: until then a deleted starter's row goes, and its number stays here
  started_by_session INTEGER REFERENCES sessions (id),
  model TEXT, gates TEXT NOT NULL,
  reviewers TEXT NOT NULL,                               -- the reviewers its reviews use, in order, JSON; exactly one until #39
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  message_at INTEGER,
  deleted_at INTEGER,                                    -- its title, drafts, and conversations are gone; with #1169
  UNIQUE (id, project),
  CHECK ((started_by = 'chat') = (started_by_chat IS NOT NULL)),
  CHECK ((started_by = 'session') = (started_by_session IS NOT NULL)),
  FOREIGN KEY (folder, project) REFERENCES project_folders (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
  CHECK (attempt IS NULL OR item IS NOT NULL),
  CHECK (item IS NULL OR project IS NOT NULL),
  CHECK (deleted_at IS NULL OR (title IS NULL AND state = 'stopped'))
) STRICT;
CREATE INDEX sessions_item ON sessions (item);
CREATE INDEX sessions_folder ON sessions (folder);
CREATE TRIGGER session_with_no_project BEFORE INSERT ON sessions
WHEN NEW.project IS NULL AND (SELECT project FROM project_folders WHERE id = NEW.folder) IS NOT NULL
BEGIN SELECT RAISE (ABORT, 'a session with no project in a project''s folder'); END;

CREATE TABLE subagents (           -- an agent that works for one session, where that session runs, and reports back to it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session INTEGER NOT NULL REFERENCES sessions (id),     -- refers to the row with #1169: until then a deleted session's row goes, and its number stays here
  kind TEXT NOT NULL CHECK (kind IN ('review')),         -- what it's for: review, and whatever comes later
  name TEXT,                                             -- with the first kind that has one
  provider TEXT NOT NULL, model TEXT NOT NULL, thinking TEXT,
  state TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed', 'stopped')),
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  CHECK ((state = 'running') = (ended_at IS NULL))
) STRICT;
CREATE INDEX subagents_running ON subagents (session) WHERE state = 'running';

CREATE TABLE conversations (       -- one pi file; a chat has a chain of them; deleted with its session, chat, or subagent
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session INTEGER REFERENCES sessions (id),
  chat INTEGER REFERENCES chats (id),                    -- whose chain it's in; its session's project can be another one, once the project was moved (#1213)
  subagent INTEGER REFERENCES subagents (id),            -- a subagent's own, when it's kept; with the first kind whose is: a reviewer's isn't
  position INTEGER NOT NULL,                             -- in the chat, else in the session; a chat's never changes, since the apps' items are numbered by it
  machine INTEGER NOT NULL REFERENCES machines (id),     -- where pi writes it
  path TEXT NOT NULL,                                    -- there
  copied INTEGER,                                        -- bytes the host has of a runner's file; none: the host's own; with #1090
  reason TEXT,                                           -- why a chat started it
  started_at INTEGER NOT NULL,
  message_at INTEGER,                                    -- a chat's, by the chain's rule: a time pi reports can be the file's before it. A session's is in its row
  ended_at INTEGER,
  indexed INTEGER NOT NULL DEFAULT 0 CHECK (indexed IN (0, 1)), -- whether the chats' search index has it: what's left is indexed after a restart, and after the conversion
  UNIQUE (machine, path),
  CHECK ((subagent IS NOT NULL) = (session IS NULL AND chat IS NULL))
) STRICT;
CREATE INDEX conversations_session ON conversations (session);
CREATE INDEX conversations_chat ON conversations (chat, position);

CREATE TABLE session_items (       -- the items a session took up, in order
  session INTEGER NOT NULL,
  project INTEGER NOT NULL,
  position INTEGER NOT NULL,
  item INTEGER NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (session, position),
  FOREIGN KEY (session, project) REFERENCES sessions (id, project),
  FOREIGN KEY (item, project) REFERENCES items (id, project)
) STRICT, WITHOUT ROWID;

CREATE TABLE drafts (
  key TEXT PRIMARY KEY,
  text TEXT NOT NULL, images TEXT NOT NULL DEFAULT '[]', target TEXT NOT NULL,
  session INTEGER UNIQUE REFERENCES sessions (id),
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  to_chat INTEGER REFERENCES chats (id),
  to_session INTEGER REFERENCES sessions (id),
  sender TEXT NOT NULL, sender_name TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL,
  sent_at INTEGER NOT NULL, delivery TEXT NOT NULL,
  CHECK ((to_chat IS NULL) <> (to_session IS NULL))      -- deleting either deletes the messages to it
) STRICT;
CREATE INDEX messages_to_chat ON messages (to_chat) WHERE to_chat IS NOT NULL;
CREATE INDEX messages_to_session ON messages (to_session) WHERE to_session IS NOT NULL;

CREATE TABLE merge_queue (         -- who ships into a branch next; one line for a repository, also when it has several projects here
  place TEXT NOT NULL,                                   -- github:github.com/owner/name, or project:<id> with no forge
  target TEXT NOT NULL,
  position INTEGER NOT NULL,
  delivery INTEGER NOT NULL UNIQUE REFERENCES deliveries (id),
  state TEXT NOT NULL,
  PRIMARY KEY (place, target, position)
) STRICT, WITHOUT ROWID;

CREATE TABLE previews (            -- mockups and, later, walkthroughs: the work's, or a session's with no work
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER REFERENCES projects (id),
  item INTEGER,                                          -- filled in with #1133
  session INTEGER NOT NULL REFERENCES sessions (id),
  title TEXT NOT NULL, seen INTEGER NOT NULL DEFAULT 0, changes INTEGER NOT NULL DEFAULT 0,
  UNIQUE (session, title),
  FOREIGN KEY (item, project) REFERENCES items (id, project),
  FOREIGN KEY (session, project) REFERENCES sessions (id, project),
  CHECK (item IS NULL OR project IS NOT NULL)
) STRICT;
CREATE TABLE preview_revisions (
  preview INTEGER NOT NULL REFERENCES previews (id) ON DELETE CASCADE,
  number INTEGER NOT NULL, at INTEGER NOT NULL, variants TEXT NOT NULL, folder TEXT NOT NULL,
  PRIMARY KEY (preview, number)
) STRICT;
CREATE TABLE preview_comments (
  preview INTEGER NOT NULL REFERENCES previews (id) ON DELETE CASCADE,
  number INTEGER NOT NULL, key TEXT NOT NULL, revision INTEGER NOT NULL, variant INTEGER NOT NULL,
  size TEXT NOT NULL, target TEXT NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL,
  sent_at INTEGER, sent_with TEXT, answered_in INTEGER, answer TEXT,
  PRIMARY KEY (preview, number), UNIQUE (preview, key)
) STRICT;
CREATE INDEX preview_comments_sent_with ON preview_comments (sent_with);

-- ───────────── History: only added to ─────────────
CREATE TABLE runs (                -- what a run used; one row for each model and thinking level in it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session INTEGER NOT NULL REFERENCES sessions (id),     -- refers to the row with #1169, as a subagent's does
  item INTEGER REFERENCES items (id),                    -- with #1133, as its attempt and its stage
  attempt INTEGER,
  stage TEXT,
  machine INTEGER NOT NULL REFERENCES machines (id),
  account TEXT,                                          -- the login's name, so it reads the same once the account is gone; with #1089
  subagent INTEGER REFERENCES subagents (id),            -- none: the session's main agent
  provider TEXT, model TEXT, thinking TEXT,              -- no model: pi names none, as for what a tool used by itself
  started_at INTEGER NOT NULL,                           -- the run's, the same in all its rows
  ended_at INTEGER NOT NULL,                             -- when this model's last response in it ended
  input INTEGER NOT NULL, output INTEGER NOT NULL, cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL,
  cost REAL,                                             -- US dollars, as pi reports it; none: unknown
  FOREIGN KEY (attempt, item) REFERENCES attempts (id, item),
  CHECK (attempt IS NULL OR item IS NOT NULL),
  CHECK ((provider IS NULL) = (model IS NULL))
) STRICT;
CREATE UNIQUE INDEX run_models ON runs (session, started_at, ifnull(subagent, 0), ifnull(provider, ''), ifnull(model, ''), ifnull(thinking, ''));
CREATE INDEX runs_item ON runs (item) WHERE item IS NOT NULL;
CREATE TABLE stage_changes (       -- each state of an item, and each stage of its attempts
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id),
  attempt INTEGER,                                       -- none: the item's own state
  was TEXT, became TEXT NOT NULL,
  by TEXT NOT NULL CHECK (by IN ('user', 'agent', 'tracker', 'piton')),
  at INTEGER NOT NULL,
  FOREIGN KEY (attempt, item) REFERENCES attempts (id, item)
) STRICT;
CREATE INDEX stage_changes_item ON stage_changes (item, at);

-- ───────────── The daemon's own state, as today with real references ─────────────
CREATE TABLE devices (id TEXT PRIMARY KEY, address TEXT NOT NULL, registered_at INTEGER NOT NULL) STRICT;
CREATE TABLE unread_sessions (session INTEGER PRIMARY KEY REFERENCES sessions (id), at INTEGER NOT NULL) STRICT;
CREATE TABLE session_flags (session INTEGER NOT NULL REFERENCES sessions (id), by TEXT NOT NULL CHECK (by IN ('user', 'agent')), kind TEXT NOT NULL, note TEXT, at INTEGER NOT NULL, PRIMARY KEY (session, by)) STRICT;
CREATE TABLE failed_starts (session INTEGER PRIMARY KEY REFERENCES sessions (id), start TEXT NOT NULL) STRICT;
CREATE TABLE clone_deletions (folder INTEGER PRIMARY KEY REFERENCES project_folders (id), aside TEXT NOT NULL UNIQUE, deletion TEXT NOT NULL) STRICT;
CREATE TABLE surviving_processes (machine INTEGER NOT NULL REFERENCES machines (id), pid INTEGER NOT NULL, started INTEGER NOT NULL, session INTEGER NOT NULL, name TEXT NOT NULL, command TEXT, PRIMARY KEY (machine, pid, started)) STRICT;
CREATE TABLE project_apps (id TEXT PRIMARY KEY, folder INTEGER NOT NULL REFERENCES project_folders (id), spec TEXT NOT NULL, processes TEXT NOT NULL) STRICT;
CREATE TABLE project_app_host_answers ( -- as with trust: one per project and app, for the repository it was given for
  folder INTEGER NOT NULL REFERENCES project_folders (id),
  project INTEGER REFERENCES projects (id) ON DELETE CASCADE, -- NULL: the Assistant's own folder
  name TEXT NOT NULL,
  definition TEXT NOT NULL,
  PRIMARY KEY (folder, name),
  UNIQUE (project, name),
  FOREIGN KEY (folder, project) REFERENCES project_folders (id, project)
) STRICT;

-- Added by #1089 (scopes and accounts), as a migration over the first schema.
CREATE TABLE accounts (            -- how a configured login is doing on one machine; the configuration says where it comes from, and the secret is never here
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine INTEGER NOT NULL REFERENCES machines (id),
  scope INTEGER NOT NULL REFERENCES scopes (id),
  service TEXT NOT NULL,                                 -- anthropic, claude-code, github, linear, git:<host>, mcp:<server>
  used_by TEXT NOT NULL CHECK (used_by IN ('daemon', 'sessions', 'both')),
  state TEXT NOT NULL CHECK (state IN ('ready', 'expired', 'signed_out', 'unreadable')),
  checked_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX one_daemon_login ON accounts (machine, scope, service) WHERE used_by IN ('daemon', 'both');
CREATE UNIQUE INDEX one_session_login ON accounts (machine, scope, service) WHERE used_by IN ('sessions', 'both');

-- Added by #1090 (runners).
ALTER TABLE machines ADD COLUMN key TEXT;                -- the runner's public key, from pairing
ALTER TABLE machines ADD COLUMN version TEXT;
ALTER TABLE machines ADD COLUMN seen_at INTEGER;
