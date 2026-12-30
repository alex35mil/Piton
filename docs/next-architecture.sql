-- The schema designed in next-architecture.md. The first part is #1070's; the end is what #1089 and #1090 add.
PRAGMA application_id = 0x5049544F;   -- a database of this design, whatever its version

-- Times are Unix milliseconds. IDs are the host's, never reused, and never a path or a provider's number.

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

CREATE TABLE scopes (              -- one default scope until #1089 lets the user make others
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  key TEXT NOT NULL UNIQUE,        -- the id in the user's own configuration file; 'default' for the default one
  name TEXT NOT NULL,
  parent INTEGER REFERENCES scopes (id),
  CHECK (parent IS NULL OR parent <> id),
  CHECK (key <> 'default' OR parent IS NULL)
) STRICT;
CREATE TRIGGER scopes_no_cycle BEFORE UPDATE OF parent ON scopes WHEN NEW.parent IS NOT NULL
BEGIN
  SELECT RAISE (ABORT, 'a scope inside itself') WHERE EXISTS (
    WITH RECURSIVE up (id) AS (SELECT NEW.parent UNION SELECT s.parent FROM scopes s JOIN up ON s.id = up.id WHERE s.parent IS NOT NULL)
    SELECT 1 FROM up WHERE id = NEW.id);
END;

CREATE TABLE projects (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope INTEGER NOT NULL REFERENCES scopes (id),
  name TEXT NOT NULL,
  next_item INTEGER NOT NULL DEFAULT 1,   -- the next T- number
  last_used_at INTEGER
) STRICT;

CREATE TABLE checkouts (           -- a folder with the project's code on one machine; the row outlives the folder
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER REFERENCES projects (id),              -- none: the Assistant's own folder
  machine INTEGER NOT NULL REFERENCES machines (id),
  kind TEXT NOT NULL CHECK (kind IN ('source', 'worker', 'assistant')),
  name TEXT NOT NULL,
  path TEXT,                                             -- none until it's created
  base TEXT,                                             -- a worker's base branch
  attempt INTEGER REFERENCES attempts (id),              -- the work a worker is for
  state TEXT NOT NULL CHECK (state IN ('planned', 'present', 'deleting', 'deleted')),
  created_at INTEGER NOT NULL,
  deleted_at INTEGER,
  CHECK ((project IS NULL) = (kind = 'assistant')),
  CHECK (kind = 'worker' OR (attempt IS NULL AND base IS NULL)),
  CHECK ((state = 'planned') = (path IS NULL)),
  CHECK ((state = 'deleted') = (deleted_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX checkout_paths ON checkouts (machine, path) WHERE state IN ('present', 'deleting');
CREATE UNIQUE INDEX one_source ON checkouts (project, machine) WHERE kind = 'source' AND state = 'present';

CREATE TABLE trust (               -- the user's answer for a repository's committed grants
  project INTEGER PRIMARY KEY REFERENCES projects (id) ON DELETE CASCADE,
  decision TEXT NOT NULL CHECK (decision IN ('trusted', 'declined')),
  grants TEXT NOT NULL,
  decided_at INTEGER NOT NULL
) STRICT;

-- ───────────── Work ─────────────
CREATE TABLE items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  number INTEGER NOT NULL,                               -- T-12, permanent
  kind TEXT NOT NULL CHECK (kind IN ('task', 'epic', 'review')),
  work TEXT CHECK (work IN ('feature', 'bugfix', 'refactor', 'chore', 'research', 'audit')),
  title TEXT NOT NULL,
  text TEXT NOT NULL DEFAULT '',                         -- the request; the tracker's description
  state TEXT NOT NULL CHECK (state IN ('inbox', 'backlog', 'todo', 'active', 'done', 'canceled')),
  priority INTEGER CHECK (priority BETWEEN 1 AND 4),     -- 1 is the most urgent
  rank TEXT NOT NULL,                                    -- the user's order; never synced
  parent INTEGER REFERENCES items (id),
  parent_remote INTEGER REFERENCES remote_items (id) ON DELETE SET NULL,   -- its parent is an issue Piton only knows about
  sharing TEXT NOT NULL CHECK (sharing IN ('private', 'shared')),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  closed_at INTEGER,
  UNIQUE (project, number),
  CHECK (parent IS NULL OR parent <> id),
  CHECK (parent IS NULL OR parent_remote IS NULL),
  CHECK (kind = 'task' OR work IS NULL),
  CHECK ((state IN ('done', 'canceled')) = (closed_at IS NOT NULL))
) STRICT;
CREATE INDEX items_board ON items (project, state, rank);
CREATE INDEX items_parent ON items (parent);

CREATE TABLE attempts (            -- one line of work on an item: its branch, checkouts, sessions, deliveries
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  stage TEXT NOT NULL CHECK (stage IN ('planning', 'implementing', 'ready', 'kept', 'dropped')),
  branch TEXT,                                           -- the working branch, or an Epic's umbrella
  start TEXT,                                            -- the branch it starts from
  target TEXT,                                           -- the branch it ships into
  workflow TEXT NOT NULL DEFAULT '{}',                   -- the workflow's own notes; the daemon doesn't read them
  revision INTEGER NOT NULL DEFAULT 0,                   -- compared and raised by every write of `workflow`
  ready_content TEXT,                                    -- what the branch held when it was reported ready, to tell a later change
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  UNIQUE (item, number),
  CHECK ((stage IN ('kept', 'dropped')) = (ended_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX one_kept ON attempts (item) WHERE stage = 'kept';

CREATE TABLE merges (              -- what landed in a branch, and when; the record a release is made from
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  target TEXT NOT NULL,
  commit_id TEXT,                                        -- none only for merges from before Piton kept it
  how TEXT NOT NULL CHECK (how IN ('pull_request', 'local')),
  at INTEGER NOT NULL
) STRICT;

CREATE TABLE deliveries (          -- one branch on its way into another: a whole Task, or one part of it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  attempt INTEGER NOT NULL REFERENCES attempts (id) ON DELETE CASCADE,
  position INTEGER NOT NULL,
  title TEXT,                                            -- a part's title
  branch TEXT NOT NULL,
  target TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('open', 'merged', 'dropped')),
  merge INTEGER REFERENCES merges (id),
  UNIQUE (attempt, position),
  CHECK ((state = 'merged') = (merge IS NOT NULL))
) STRICT;

CREATE TABLE pull_requests (       -- the forge's copy of a delivery, or someone else's to review
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  repository TEXT NOT NULL,                              -- github:owner/name
  number INTEGER NOT NULL,
  url TEXT NOT NULL,
  delivery INTEGER REFERENCES deliveries (id) ON DELETE CASCADE,
  review INTEGER REFERENCES items (id) ON DELETE CASCADE,
  state TEXT CHECK (state IN ('open', 'merged', 'closed')),
  checks TEXT,
  read_at INTEGER,
  UNIQUE (repository, number),
  CHECK ((delivery IS NULL) <> (review IS NULL))
) STRICT;

CREATE TABLE documents (           -- plan, notes, result, …: the host's record; files in a checkout are working copies
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  attempt INTEGER REFERENCES attempts (id) ON DELETE CASCADE,
  delivery INTEGER REFERENCES deliveries (id) ON DELETE CASCADE,   -- a part's own result
  kind TEXT NOT NULL CHECK (kind IN ('plan', 'notes', 'pending', 'result', 'report', 'design', 'other')),
  name TEXT NOT NULL,                                    -- the file's name
  published_as TEXT,                                     -- the tracker comment that carries it
  CHECK (delivery IS NULL OR attempt IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX document_names ON documents (item, ifnull(attempt, 0), ifnull(delivery, 0), name);
CREATE TABLE document_revisions (
  document INTEGER NOT NULL REFERENCES documents (id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  text TEXT NOT NULL,
  by TEXT NOT NULL CHECK (by IN ('user', 'agent', 'piton')),
  session INTEGER REFERENCES sessions (id) ON DELETE SET NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (document, number)
) STRICT, WITHOUT ROWID;

CREATE TABLE review_rounds (       -- one review of an attempt, by one or more reviewers
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  attempt INTEGER NOT NULL REFERENCES attempts (id) ON DELETE CASCADE,
  delivery INTEGER REFERENCES deliveries (id) ON DELETE CASCADE,   -- a part's own rounds
  phase TEXT NOT NULL,
  number INTEGER NOT NULL,
  at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX review_round_numbers ON review_rounds (attempt, ifnull(delivery, 0), phase, number);
CREATE TABLE review_reports (      -- a reviewer in a round, from the round's start, and what it found
  round INTEGER NOT NULL REFERENCES review_rounds (id) ON DELETE CASCADE,
  position INTEGER NOT NULL,                             -- the reviewer's place in the user's list
  reviewer TEXT NOT NULL,                                -- its model, as shown; stays once the subagent is gone
  subagent INTEGER UNIQUE REFERENCES subagents (id) ON DELETE SET NULL,
  report TEXT,                                           -- its findings and signoff, JSON; none while it runs, or when it failed
  PRIMARY KEY (round, position)
) STRICT;

CREATE TABLE comments (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  author TEXT NOT NULL CHECK (author IN ('user', 'agent', 'person')),
  person TEXT,                                           -- a person's name on the tracker
  text TEXT NOT NULL,
  sharing TEXT NOT NULL CHECK (sharing IN ('private', 'shared')),
  created_at INTEGER NOT NULL,
  edited_at INTEGER,
  deleted_at INTEGER,
  CHECK ((author = 'person') = (person IS NOT NULL))
) STRICT;
CREATE INDEX comments_item ON comments (item, created_at);

CREATE TABLE label_groups (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
  key TEXT NOT NULL,
  many INTEGER NOT NULL CHECK (many IN (0, 1)),
  UNIQUE (project, key)
) STRICT;
CREATE TABLE labels (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
  label_group INTEGER REFERENCES label_groups (id) ON DELETE SET NULL,
  name TEXT NOT NULL,
  color TEXT,
  UNIQUE (project, name)
) STRICT;
CREATE TABLE item_labels (
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  label INTEGER NOT NULL REFERENCES labels (id) ON DELETE CASCADE,
  PRIMARY KEY (item, label)
) STRICT, WITHOUT ROWID;

-- ───────────── Trackers ─────────────
CREATE TABLE trackers (            -- a project's connection to one tracker; a project that switches keeps the old row
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project INTEGER NOT NULL REFERENCES projects (id),
  provider TEXT NOT NULL CHECK (provider IN ('github', 'linear')),
  place TEXT NOT NULL,                                   -- github:owner/name, or linear:<team id>
  brings_in TEXT NOT NULL CHECK (brings_in IN ('everything', 'mine', 'picked')),
  shares_new INTEGER NOT NULL CHECK (shares_new IN (0, 1)),
  background INTEGER NOT NULL DEFAULT 1 CHECK (background IN (0, 1)),
  seen TEXT NOT NULL DEFAULT '{}',                       -- where the last check stopped (times, ETags); the provider's own shape
  checked_at INTEGER,
  connected_at INTEGER NOT NULL,
  disconnected_at INTEGER
) STRICT;
CREATE UNIQUE INDEX one_tracker ON trackers (project) WHERE disconnected_at IS NULL;

CREATE TABLE remote_items (        -- an issue on a tracker: an item's other copy, or one Piton only knows about
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  tracker INTEGER NOT NULL REFERENCES trackers (id),
  item INTEGER REFERENCES items (id) ON DELETE SET NULL, -- none: only known about
  parent INTEGER REFERENCES items (id) ON DELETE SET NULL,   -- someone else's Task under the user's item
  token TEXT NOT NULL UNIQUE,                            -- Piton's own ID for it, sent with its creation
  remote_id TEXT,                                        -- none until its creation is confirmed
  reference TEXT,                                        -- #12, ENG-12
  url TEXT,
  title TEXT NOT NULL,
  status TEXT,
  assignee TEXT,
  assigned_to_user INTEGER NOT NULL DEFAULT 0 CHECK (assigned_to_user IN (0, 1)),
  author TEXT,
  agreed TEXT NOT NULL DEFAULT '{}',                     -- each field's value both sides last had, as the tracker returned it
  edited TEXT NOT NULL DEFAULT '{}',                     -- when each field was last changed in Piton; decides which change is newer
  remote_changed_at TEXT,
  gone_at INTEGER,                                       -- deleted there, or no longer readable
  push_after INTEGER,                                    -- when to send what differs; none: nothing to send
  push_failures INTEGER NOT NULL DEFAULT 0,
  push_error TEXT,
  UNIQUE (tracker, remote_id),
  CHECK ((remote_id IS NULL) = (reference IS NULL)),
  CHECK (remote_id IS NOT NULL OR item IS NOT NULL),
  CHECK (item IS NULL OR parent IS NULL)                 -- an item's own parent is on the item
) STRICT;
CREATE UNIQUE INDEX one_copy ON remote_items (tracker, item) WHERE item IS NOT NULL;
CREATE INDEX remote_items_push ON remote_items (push_after) WHERE push_after IS NOT NULL;
CREATE INDEX remote_items_reference ON remote_items (reference);

CREATE TABLE remote_comments (
  comment INTEGER NOT NULL REFERENCES comments (id) ON DELETE CASCADE,
  remote_item INTEGER NOT NULL REFERENCES remote_items (id) ON DELETE CASCADE,
  token TEXT NOT NULL UNIQUE,
  remote_id TEXT,
  agreed TEXT NOT NULL DEFAULT '{}',                     -- its text both sides last had, as a pair
  PRIMARY KEY (comment, remote_item),
  UNIQUE (remote_item, remote_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE sync_conflicts (      -- the same text changed on both sides, with lines that clash
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  remote_item INTEGER NOT NULL REFERENCES remote_items (id) ON DELETE CASCADE,
  comment INTEGER REFERENCES comments (id) ON DELETE CASCADE,   -- the clash is in this comment
  field TEXT NOT NULL CHECK (field IN ('title', 'text')),
  agreed TEXT NOT NULL,
  ours TEXT NOT NULL,
  theirs TEXT NOT NULL,
  found_at INTEGER NOT NULL,
  settled_at INTEGER,
  CHECK (comment IS NULL OR field = 'text')
) STRICT;
CREATE UNIQUE INDEX one_open_conflict ON sync_conflicts (remote_item, ifnull(comment, 0), field) WHERE settled_at IS NULL;

CREATE TABLE blockers (            -- the item waits for another item, or for an issue Piton only knows about
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  by_item INTEGER REFERENCES items (id) ON DELETE CASCADE,
  by_remote INTEGER REFERENCES remote_items (id) ON DELETE CASCADE,
  waived_at INTEGER,
  CHECK ((by_item IS NULL) <> (by_remote IS NULL)),
  CHECK (by_item IS NULL OR by_item <> item),
  UNIQUE (item, by_item),
  UNIQUE (item, by_remote)
) STRICT;
CREATE INDEX blockers_by_item ON blockers (by_item);

-- ───────────── Sessions and chats ─────────────
CREATE TABLE chats (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  about TEXT NOT NULL CHECK (about IN ('app', 'project', 'item')),
  project INTEGER REFERENCES projects (id),
  item INTEGER REFERENCES items (id),
  created_at INTEGER NOT NULL,
  started_by INTEGER REFERENCES chats (id) ON DELETE SET NULL,
  retired_at INTEGER,
  gates TEXT, models TEXT, child_events TEXT,
  CHECK ((about = 'app') = (project IS NULL)),
  CHECK ((about = 'item') = (item IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX chat_app ON chats (about) WHERE about = 'app';
CREATE UNIQUE INDEX chat_project ON chats (project) WHERE about = 'project';
CREATE UNIQUE INDEX chat_item ON chats (item) WHERE about = 'item';

CREATE TABLE sessions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,                  -- today's keys carry over
  project INTEGER REFERENCES projects (id),              -- none: the Assistant's
  checkout INTEGER NOT NULL REFERENCES checkouts (id),   -- and through it, the machine
  chat INTEGER REFERENCES chats (id) ON DELETE SET NULL, -- the chat it runs
  item INTEGER REFERENCES items (id) ON DELETE SET NULL, -- the work it's on now
  attempt INTEGER REFERENCES attempts (id) ON DELETE SET NULL,
  title TEXT,
  runtime TEXT NOT NULL CHECK (runtime IN ('sandbox', 'host')),
  state TEXT NOT NULL CHECK (state IN ('creating', 'live', 'failed', 'stopped')),
  state_detail TEXT NOT NULL DEFAULT '{}',               -- the state's own facts: the step, the error
  started_by TEXT NOT NULL CHECK (started_by IN ('user', 'chat', 'session')),
  started_by_chat INTEGER REFERENCES chats (id) ON DELETE SET NULL,
  started_by_session INTEGER REFERENCES sessions (id) ON DELETE SET NULL,
  model TEXT, gates TEXT NOT NULL,
  reviewers TEXT NOT NULL,                               -- the reviewers its reviews use, in order, JSON
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  message_at INTEGER,
  CHECK (attempt IS NULL OR item IS NOT NULL)
) STRICT;
CREATE INDEX sessions_item ON sessions (item);
CREATE INDEX sessions_checkout ON sessions (checkout);

CREATE TABLE subagents (           -- an agent that works for one session, where that session runs, and reports back to it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,                                    -- what it's for: review, and whatever comes later
  name TEXT,
  provider TEXT NOT NULL, model TEXT NOT NULL, thinking TEXT,
  state TEXT NOT NULL CHECK (state IN ('running', 'done', 'failed', 'stopped')),
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  CHECK ((state = 'running') = (ended_at IS NULL))
) STRICT;
CREATE INDEX subagents_session ON subagents (session);

CREATE TABLE conversations (       -- one pi file; a chat has a chain of them
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session INTEGER REFERENCES sessions (id) ON DELETE CASCADE,
  chat INTEGER REFERENCES chats (id) ON DELETE CASCADE,
  subagent INTEGER REFERENCES subagents (id) ON DELETE CASCADE,   -- a subagent's own, when it's kept
  position INTEGER NOT NULL,                             -- in the chat, else in the session
  machine INTEGER NOT NULL REFERENCES machines (id),     -- where pi writes it
  path TEXT NOT NULL,                                    -- there
  copied INTEGER,                                        -- bytes the host has of a runner's file; none: the host's own
  reason TEXT,                                           -- why a chat started it
  started_at INTEGER NOT NULL,
  message_at INTEGER,
  ended_at INTEGER,
  UNIQUE (machine, path),
  CHECK ((subagent IS NOT NULL) = (session IS NULL AND chat IS NULL))
) STRICT;
CREATE INDEX conversations_session ON conversations (session);
CREATE INDEX conversations_chat ON conversations (chat, position);

CREATE TABLE session_items (       -- the items a session took up, in order
  session INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
  position INTEGER NOT NULL,
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  at INTEGER NOT NULL,
  PRIMARY KEY (session, position)
) STRICT, WITHOUT ROWID;

CREATE TABLE drafts (
  key TEXT PRIMARY KEY,
  text TEXT NOT NULL, images TEXT NOT NULL DEFAULT '[]', target TEXT NOT NULL,
  session INTEGER UNIQUE REFERENCES sessions (id) ON DELETE CASCADE,
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  to_chat INTEGER REFERENCES chats (id) ON DELETE CASCADE,
  to_session INTEGER REFERENCES sessions (id) ON DELETE CASCADE,
  sender TEXT NOT NULL, sender_name TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL,
  sent_at INTEGER NOT NULL, delivery TEXT NOT NULL,
  CHECK ((to_chat IS NULL) <> (to_session IS NULL))
) STRICT;

CREATE TABLE merge_queue (         -- who ships into a branch next
  project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  position INTEGER NOT NULL,
  delivery INTEGER NOT NULL UNIQUE REFERENCES deliveries (id) ON DELETE CASCADE,
  state TEXT NOT NULL,
  PRIMARY KEY (project, target, position)
) STRICT, WITHOUT ROWID;

CREATE TABLE previews (            -- mockups and, later, walkthroughs: the work's, or a session's with no work
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER REFERENCES items (id) ON DELETE CASCADE,
  session INTEGER REFERENCES sessions (id) ON DELETE SET NULL,
  title TEXT NOT NULL, seen INTEGER NOT NULL DEFAULT 0, changes INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE UNIQUE INDEX preview_titles ON previews (session, title);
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

-- ───────────── History ─────────────
CREATE TABLE runs (                -- what a run used; one row for each model in it
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  session INTEGER REFERENCES sessions (id) ON DELETE SET NULL,
  item INTEGER REFERENCES items (id) ON DELETE SET NULL,
  attempt INTEGER REFERENCES attempts (id) ON DELETE SET NULL,
  stage TEXT,
  machine INTEGER NOT NULL REFERENCES machines (id),
  account TEXT,                                          -- the login's name, so it reads the same once the account is gone
  subagent INTEGER REFERENCES subagents (id) ON DELETE SET NULL,
  subagent_kind TEXT,                                    -- none: the session's main agent
  provider TEXT NOT NULL, model TEXT NOT NULL, thinking TEXT,
  started_at INTEGER NOT NULL, ended_at INTEGER NOT NULL,
  input INTEGER NOT NULL, output INTEGER NOT NULL, cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL,
  cost REAL,                                             -- US dollars, as pi reports it; none: unknown
  CHECK (subagent IS NULL OR subagent_kind IS NOT NULL)
) STRICT;
CREATE INDEX runs_item ON runs (item);
CREATE TABLE stage_changes (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  item INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
  attempt INTEGER REFERENCES attempts (id) ON DELETE CASCADE,
  was TEXT, became TEXT NOT NULL,
  by TEXT NOT NULL CHECK (by IN ('user', 'agent', 'tracker', 'piton')),
  at INTEGER NOT NULL
) STRICT;
CREATE INDEX stage_changes_item ON stage_changes (item, at);

-- ───────────── The daemon's own state, as today with real references ─────────────
CREATE TABLE devices (id TEXT PRIMARY KEY, address TEXT NOT NULL, registered_at INTEGER NOT NULL) STRICT;
CREATE TABLE unread_sessions (session INTEGER PRIMARY KEY REFERENCES sessions (id) ON DELETE CASCADE, at INTEGER NOT NULL) STRICT;
CREATE TABLE session_flags (session INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE, by TEXT NOT NULL CHECK (by IN ('user', 'agent')), kind TEXT NOT NULL, note TEXT, at INTEGER NOT NULL, PRIMARY KEY (session, by)) STRICT;
CREATE TABLE failed_starts (session INTEGER PRIMARY KEY REFERENCES sessions (id) ON DELETE CASCADE, start TEXT NOT NULL) STRICT;
CREATE TABLE checkout_deletions (checkout INTEGER PRIMARY KEY REFERENCES checkouts (id), aside TEXT NOT NULL UNIQUE, deletion TEXT NOT NULL) STRICT;
CREATE TABLE surviving_processes (machine INTEGER NOT NULL REFERENCES machines (id), pid INTEGER NOT NULL, started INTEGER NOT NULL, session INTEGER NOT NULL, name TEXT NOT NULL, command TEXT, PRIMARY KEY (machine, pid, started)) STRICT;
CREATE TABLE app_runs (id TEXT PRIMARY KEY, checkout INTEGER NOT NULL REFERENCES checkouts (id), spec TEXT NOT NULL, processes TEXT NOT NULL) STRICT;
CREATE TABLE app_run_host_answers (project INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE, name TEXT NOT NULL, definition TEXT NOT NULL, PRIMARY KEY (project, name)) STRICT;

-- Added by #1089 (accounts, scopes): migrations over the first schema.
ALTER TABLE scopes ADD COLUMN uses_default_logins INTEGER NOT NULL DEFAULT 0 CHECK (uses_default_logins IN (0, 1));
ALTER TABLE scopes ADD COLUMN removed_at INTEGER;

CREATE TABLE accounts (            -- a login on one machine, for one scope; never the secret itself
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine INTEGER NOT NULL REFERENCES machines (id),
  scope INTEGER NOT NULL REFERENCES scopes (id),
  service TEXT NOT NULL,                                 -- anthropic, claude-code, github, linear, mcp:<server>
  name TEXT NOT NULL,                                    -- what the user sees: "Client A's Linear"
  kept_in TEXT NOT NULL CHECK (kept_in IN ('pi', 'claude', 'keychain', 'environment', 'fnox')),
  state TEXT NOT NULL CHECK (state IN ('ready', 'expired', 'signed_out')),
  checked_at INTEGER,
  UNIQUE (machine, scope, service)
) STRICT;

-- Added by #1090 (runners).
ALTER TABLE machines ADD COLUMN key TEXT;                -- the runner's public key, from pairing
ALTER TABLE machines ADD COLUMN version TEXT;
ALTER TABLE machines ADD COLUMN seen_at INTEGER;
ALTER TABLE projects ADD COLUMN runs_on INTEGER REFERENCES machines (id);     -- none: the host
CREATE TABLE scope_runners (       -- none for a scope and its parents: the host only
  scope INTEGER NOT NULL REFERENCES scopes (id) ON DELETE CASCADE,
  machine INTEGER NOT NULL REFERENCES machines (id) ON DELETE CASCADE,
  PRIMARY KEY (scope, machine)
) STRICT, WITHOUT ROWID;
