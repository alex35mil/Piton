//! `search.db`: every known conversation's messages, for searching all sessions at once. A database of its own in the
//! state folder, beside the state database: everything in it is read from pi's files, so it's never migrated, exported,
//! or backed up. One of another version, or one that can't be read, is deleted and built again.
//!
//! One [`Index`] writes, on the daemon's background pass; searches read through connections of their own ([`Reader`]),
//! which never wait for it (WAL). A file is indexed along its active branch, as pi opens it (from its last entry back
//! through the parents); lines added to it since are read alone when they carry that branch on.

use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::Value;

use super::{MessageRef, References, Role, Said, Words, texts};

/// The index's file in the daemon's state folder.
pub const FILE: &str = "search.db";

/// The version of the schema and of what's put in it: raise it with either, and every index is built again.
const VERSION: i64 = 3;

const SCHEMA: &str = "
CREATE TABLE files (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, size INTEGER NOT NULL, modified INTEGER NOT NULL,
    read_to INTEGER NOT NULL, leaf TEXT, name TEXT);
CREATE TABLE messages (id INTEGER PRIMARY KEY, file INTEGER NOT NULL, role TEXT NOT NULL, at INTEGER NOT NULL,
    text TEXT NOT NULL, title TEXT);
CREATE INDEX messages_file ON messages (file);
CREATE VIRTUAL TABLE words USING fts5 (text, content='messages', content_rowid='id',
    tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER messages_added AFTER INSERT ON messages BEGIN
    INSERT INTO words (rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER messages_removed AFTER DELETE ON messages BEGIN
    INSERT INTO words (words, rowid, text) VALUES ('delete', old.id, old.text);
END;";

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("{path}: {source}")]
    Database { path: PathBuf, source: rusqlite::Error },
    #[error("{path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    Permissions(#[from] crate::state::StateError),
}

/// Whose conversation a file is, as far as its text goes: a chat's user messages carry the chat extension's stamp, for
/// the agent only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOf {
    Session,
    Chat,
}

/// What indexing one file did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indexed {
    /// It's as it was.
    Unchanged,
    /// So many new messages were added.
    Added(usize),
    /// It was read whole, new to the index or on another branch: so many messages.
    Whole(usize),
}

/// One message a search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub file: PathBuf,
    pub message: MessageRef,
    /// Its text around the match, on one line.
    pub text: String,
    /// What its conversation is called: pi's name for it, else its first message's first line.
    pub title: Option<String>,
}

/// The index, open for writing.
pub struct Index {
    path: PathBuf,
    conn: Connection,
}

/// What the index keeps about a file.
struct Read {
    size: u64,
    modified: u64,
    /// Where the next unread line starts.
    read_to: u64,
    /// The last entry of the indexed branch.
    leaf: Option<String>,
    /// pi's name for the conversation.
    name: Option<String>,
}

/// The entries of a file from some place on, and where the next unread line starts.
struct Lines {
    entries: Vec<Value>,
    read_to: u64,
}

impl Index {
    /// Opens the index at `path`, making it anew when it isn't there, is another version's, or can't be read.
    pub fn open(path: &Path) -> Result<Index, IndexError> {
        if let Ok(index) = Self::connect(path)
            && index.version().is_ok_and(|version| version == VERSION)
        {
            return Ok(index);
        }
        for suffix in ["", "-wal", "-shm"] {
            let mut file = path.as_os_str().to_os_string();
            file.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(file));
        }
        let index = Self::connect(path)?;
        index
            .conn
            .execute_batch(SCHEMA)
            .and_then(|()| index.conn.pragma_update(None, "user_version", VERSION))
            .map_err(|source| database(path, source))?;
        Ok(index)
    }

    fn connect(path: &Path) -> Result<Index, IndexError> {
        let conn = Connection::open(path).map_err(|source| database(path, source))?;
        crate::state::set_owner_only(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            // It can always be built again: a write needn't reach the disk before the next.
            .and_then(|()| conn.pragma_update(None, "synchronous", "NORMAL"))
            .map_err(|source| database(path, source))?;
        Ok(Index {
            path: path.to_path_buf(),
            conn,
        })
    }

    fn version(&self) -> Result<i64, rusqlite::Error> {
        self.conn.pragma_query_value(None, "user_version", |row| row.get(0))
    }

    /// Whether `file` differs from what was indexed of it. One that isn't there doesn't: there's nothing to read.
    pub fn outdated(&self, file: &Path) -> Result<bool, IndexError> {
        let Some((size, modified)) = stamp(file) else {
            return Ok(false);
        };
        Ok(self
            .known(file)?
            .is_none_or(|(_, read)| (read.size, read.modified) != (size, modified)))
    }

    /// `file`'s row, and what was read of it.
    fn known(&self, file: &Path) -> Result<Option<(i64, Read)>, IndexError> {
        self.conn
            .query_row(
                "SELECT id, size, modified, read_to, leaf, name FROM files WHERE path = ?1",
                params![file.to_string_lossy()],
                |row| {
                    Ok((
                        row.get(0)?,
                        Read {
                            size: row.get::<_, i64>(1)? as u64,
                            modified: row.get::<_, i64>(2)? as u64,
                            read_to: row.get::<_, i64>(3)? as u64,
                            leaf: row.get(4)?,
                            name: row.get(5)?,
                        },
                    ))
                },
            )
            .optional()
            .map_err(|source| database(&self.path, source))
    }

    /// Brings `file` up to date in the index.
    pub fn update(&mut self, file: &Path, of: FileOf) -> Result<Indexed, IndexError> {
        let Some((size, modified)) = stamp(file) else {
            return Ok(Indexed::Unchanged);
        };
        let known = self.known(file)?;
        if let Some((id, before)) = &known {
            if (before.size, before.modified) == (size, modified) {
                return Ok(Indexed::Unchanged);
            }
            if size >= before.read_to {
                let lines = lines(file, before.read_to)?;
                if let Some(leaf) = carried_on(before.leaf.as_deref(), &lines.entries) {
                    let said = messages(lines.entries.iter(), of);
                    let read = Read {
                        size,
                        modified,
                        read_to: lines.read_to,
                        leaf,
                        name: name(&lines.entries).or_else(|| before.name.clone()),
                    };
                    self.store(file, Some(*id), &read, &said, Keep::Messages)?;
                    return Ok(Indexed::Added(said.len()));
                }
            }
        }
        let lines = lines(file, 0)?;
        let branch = branch(&lines.entries);
        let said = messages(branch.iter().copied(), of);
        let read = Read {
            size,
            modified,
            read_to: lines.read_to,
            leaf: branch.last().and_then(|entry| id_of(entry)).map(str::to_string),
            name: name(&lines.entries),
        };
        self.store(file, known.map(|(id, _)| id), &read, &said, Keep::Nothing)?;
        Ok(Indexed::Whole(said.len()))
    }

    /// Saves what was read of `file` (its row is `known`, when it has one) and `said`, in one transaction.
    fn store(
        &mut self,
        file: &Path,
        known: Option<i64>,
        read: &Read,
        messages: &[Indexing],
        keep: Keep,
    ) -> Result<(), IndexError> {
        let path = &self.path;
        let tx = self.conn.transaction().map_err(|source| database(path, source))?;
        let stored = || -> Result<(), rusqlite::Error> {
            tx.execute(
                "INSERT INTO files (id, path, size, modified, read_to, leaf, name) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (path) \
                 DO UPDATE SET size = ?3, modified = ?4, read_to = ?5, leaf = ?6, name = ?7",
                params![
                    known,
                    file.to_string_lossy(),
                    read.size as i64,
                    read.modified as i64,
                    read.read_to as i64,
                    read.leaf,
                    read.name
                ],
            )?;
            let id = known.unwrap_or_else(|| tx.last_insert_rowid());
            match keep {
                Keep::Messages => {}
                Keep::Nothing => {
                    tx.execute("DELETE FROM messages WHERE file = ?1", params![id])?;
                }
            }
            let mut insert =
                tx.prepare_cached("INSERT INTO messages (file, role, at, text, title) VALUES (?1, ?2, ?3, ?4, ?5)")?;
            for Indexing { said, title } in messages {
                insert.execute(params![
                    id,
                    role_name(said.message.role),
                    said.message.at,
                    said.text,
                    title
                ])?;
            }
            Ok(())
        };
        stored().map_err(|source| database(path, source))?;
        tx.commit().map_err(|source| database(path, source))
    }

    /// Drops the files that aren't in `known` any more, and the ones deleted since: how many.
    pub fn keep_only(&mut self, known: &HashSet<PathBuf>) -> Result<usize, IndexError> {
        let files: Vec<(i64, String)> = self
            .conn
            .prepare("SELECT id, path FROM files")
            .and_then(|mut s| {
                s.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .and_then(Iterator::collect)
            })
            .map_err(|source| database(&self.path, source))?;
        let gone: Vec<i64> = files
            .into_iter()
            .filter(|(_, path)| !known.contains(Path::new(path)) || stamp(Path::new(path)).is_none())
            .map(|(id, _)| id)
            .collect();
        for id in &gone {
            self.conn
                .execute("DELETE FROM messages WHERE file = ?1", params![id])
                .and_then(|_| self.conn.execute("DELETE FROM files WHERE id = ?1", params![id]))
                .map_err(|source| database(&self.path, source))?;
        }
        Ok(gone.len())
    }
}

/// What `Index::store` keeps of the messages a file had.
enum Keep {
    Messages,
    Nothing,
}

/// A connection that only reads the index: one per search.
pub struct Reader {
    path: PathBuf,
    conn: Connection,
}

/// Characters no message has, around each match while its text is cut.
const MARK: char = '\u{E000}';
const UNMARK: char = '\u{E001}';

impl Reader {
    pub fn open(path: &Path) -> Result<Reader, IndexError> {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .map(|conn| Reader {
                path: path.to_path_buf(),
                conn,
            })
            .map_err(|source| database(path, source))
    }

    /// The newest `limit` messages with every one of `words`.
    pub fn search(&self, words: &Words, limit: usize) -> Result<Vec<Hit>, IndexError> {
        self.conn
            .prepare(
                "SELECT files.path, messages.role, messages.at, highlight(words, 0, ?3, ?4), \
                 coalesce(files.name, (SELECT first.title FROM messages AS first WHERE first.file = files.id \
                 AND first.role = 'user' ORDER BY first.id LIMIT 1)) FROM words JOIN messages ON messages.id = words.rowid JOIN files ON files.id = messages.file \
                 WHERE words MATCH ?1 ORDER BY messages.at DESC, messages.id DESC LIMIT ?2",
            )
            .and_then(|mut s| {
                s.query_map(
                    params![
                        words.expression(),
                        limit as i64,
                        MARK.to_string(),
                        UNMARK.to_string()
                    ],
                    |row| {
                        Ok(Hit {
                            file: PathBuf::from(row.get::<_, String>(0)?),
                            message: MessageRef {
                                role: role_named(&row.get::<_, String>(1)?),
                                at: row.get(2)?,
                            },
                            text: excerpt(&row.get::<_, String>(3)?),
                            title: row.get(4)?,
                        })
                    },
                )
                .and_then(Iterator::collect)
            })
            .map_err(|source| database(&self.path, source))
    }
}

/// How many of `words` each of `texts` has, in their order, when it has every one: 0 otherwise. They're found as a search of
/// the index finds them, by the same table in memory.
pub(super) fn count<'a>(words: &Words, texts: impl Iterator<Item = &'a str>) -> Result<Vec<usize>, IndexError> {
    let marked = marked(words, texts)?;
    Ok(marked
        .iter()
        .map(|text| text.as_ref().map_or(0, |text| text.matches(MARK).count()))
        .collect())
}

/// The part of each of `texts` around `words`, as a search's results show it, in their order: `None` for one that doesn't
/// have every word.
pub fn excerpts<'a>(words: &Words, texts: impl Iterator<Item = &'a str>) -> Result<Vec<Option<String>>, IndexError> {
    let marked = marked(words, texts)?;
    Ok(marked.iter().map(|text| text.as_deref().map(excerpt)).collect())
}

/// Each of `texts` that has every one of `words`, with its matches marked, in their order: `None` for one that doesn't.
fn marked<'a>(words: &Words, texts: impl Iterator<Item = &'a str>) -> Result<Vec<Option<String>>, IndexError> {
    let marked = || -> rusqlite::Result<Vec<Option<String>>> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        let mut marked = Vec::new();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare("INSERT INTO messages (id, file, role, at, text) VALUES (?1, 0, '', 0, ?2)")?;
            for text in texts {
                insert.execute(params![marked.len() as i64, text])?;
                marked.push(None);
            }
            let mut found = tx.prepare("SELECT rowid, highlight(words, 0, ?2, ?3) FROM words WHERE words MATCH ?1")?;
            let mut rows = found.query(params![words.expression(), MARK.to_string(), UNMARK.to_string()])?;
            while let Some(row) = rows.next()? {
                marked[row.get::<_, i64>(0)? as usize] = Some(row.get::<_, String>(1)?);
            }
        }
        Ok(marked)
    };
    marked().map_err(|source| database(Path::new(":memory:"), source))
}

/// The first line of `text`, as a title: at most 80 characters.
fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(match line.chars().count() > 80 {
        true => format!("{}…", line.chars().take(79).collect::<String>()),
        false => line.to_string(),
    })
}

/// How much of a message a result shows, in characters, and how much of it comes before the match.
const EXCERPT: usize = 200;
const BEFORE: usize = 24;

/// The part of a marked text to show, on one line: from a little before the match with the most matches after it, the
/// first of those.
fn excerpt(marked: &str) -> String {
    let mut text: Vec<char> = Vec::with_capacity(marked.len());
    let mut matches = Vec::new();
    for c in marked.chars() {
        match c {
            MARK => matches.push(text.len()),
            UNMARK => {}
            // One space for any run of them.
            c if c.is_whitespace() => {
                if text.last().is_some_and(|last| *last != ' ') {
                    text.push(' ');
                }
            }
            c => text.push(c),
        }
    }
    let shows = |from: usize| {
        let shown = from..from + EXCERPT - BEFORE;
        matches.iter().filter(|at| shown.contains(at)).count()
    };
    let found = matches
        .iter()
        .copied()
        .max_by_key(|at| (shows(*at), std::cmp::Reverse(*at)))
        .unwrap_or(0);
    // From the start of a word.
    let start = match found.saturating_sub(BEFORE) {
        0 => 0,
        early => (early..found).find(|at| text[at - 1] == ' ').unwrap_or(found),
    };
    let end = (start + EXCERPT).min(text.len());
    let cut: String = text[start..end].iter().collect();
    let before = if start > 0 { "…" } else { "" };
    let after = if end < text.len() { "…" } else { "" };
    format!("{before}{}{after}", cut.trim_end())
}

fn database(path: &Path, source: rusqlite::Error) -> IndexError {
    IndexError::Database {
        path: path.to_path_buf(),
        source,
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Agent => "agent",
    }
}

/// `role_name`'s role: the index holds no other name.
fn role_named(name: &str) -> Role {
    match name {
        "user" => Role::User,
        _ => Role::Agent,
    }
}

/// A file's size and when it last changed, Unix milliseconds; `None` when there's no such file.
pub fn stamp(file: &Path) -> Option<(u64, u64)> {
    let meta = file.metadata().ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    meta.is_file().then_some((meta.len(), modified.as_millis() as u64))
}

/// The entries on `file`'s whole lines from `from` on. A last line with no end yet is pi still writing: read next time.
fn lines(file: &Path, from: u64) -> Result<Lines, IndexError> {
    let failed = |source| IndexError::Read {
        path: file.to_path_buf(),
        source,
    };
    let mut opened = std::fs::File::open(file).map_err(failed)?;
    opened.seek(SeekFrom::Start(from)).map_err(failed)?;
    let mut reader = BufReader::new(opened);
    let mut lines = Lines {
        entries: Vec::new(),
        read_to: from,
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).map_err(failed)?;
        if read == 0 || line.last() != Some(&b'\n') {
            return Ok(lines);
        }
        lines.read_to += read as u64;
        // A line that isn't JSON is skipped, as pi skips it.
        if let Ok(entry) = serde_json::from_slice::<Value>(&line) {
            lines.entries.extend(trimmed(entry));
        }
    }
}

/// What's kept of an entry while its file is read: its place in the tree, and a searched message's text. A tool result's
/// output and an image's data, most of a file, go at once. `None` for the header, which has no place in the tree.
fn trimmed(mut entry: Value) -> Option<Value> {
    let map = entry.as_object_mut()?;
    if map.get("type").and_then(Value::as_str) == Some("session") || !map.get("id").is_some_and(Value::is_string) {
        return None;
    }
    map.retain(|key, _| matches!(key.as_str(), "id" | "parentId" | "type" | "message" | "name"));
    if let Some(Value::Object(message)) = map.get_mut("message") {
        match message.get("role").and_then(Value::as_str) {
            Some("user" | "assistant") => {
                if let Some(Value::Array(blocks)) = message.get_mut("content") {
                    blocks.retain(|block| block.get("type").and_then(Value::as_str) == Some("text"));
                }
            }
            Some(_) | None => message.clear(),
        }
    }
    Some(entry)
}

fn id_of(entry: &Value) -> Option<&str> {
    entry.get("id").and_then(Value::as_str)
}

fn parent_of(entry: &Value) -> Option<&str> {
    entry.get("parentId").and_then(Value::as_str)
}

/// The last name pi was given for the conversation in `entries`.
fn name(entries: &[Value]) -> Option<String> {
    entries
        .iter()
        .rev()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("session_info"))
        .find_map(|entry| entry.get("name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// The last entry once `entries` followed `leaf`, each one's parent the entry before it; `None` when they start another
/// branch.
fn carried_on(leaf: Option<&str>, entries: &[Value]) -> Option<Option<String>> {
    let mut last = leaf;
    for entry in entries {
        if parent_of(entry) != last {
            return None;
        }
        last = id_of(entry);
    }
    Some(last.map(str::to_string))
}

/// The active branch, root first: from the last entry back through the parents, as pi opens a file.
fn branch(entries: &[Value]) -> Vec<&Value> {
    let by_id: HashMap<&str, &Value> = entries.iter().filter_map(|e| Some((id_of(e)?, e))).collect();
    let mut branch = Vec::new();
    let mut seen = HashSet::new();
    let mut at = entries.last();
    while let Some(entry) = at
        && id_of(entry).is_some_and(|id| seen.insert(id))
    {
        branch.push(entry);
        at = parent_of(entry).and_then(|parent| by_id.get(parent).copied());
    }
    branch.reverse();
    branch
}

/// A message as it's put in the index.
struct Indexing {
    said: Said,
    /// What names a conversation that starts with it, as its chips read: a user's message has one.
    title: Option<String>,
}

/// The messages among `entries` that are searched.
fn messages<'a>(entries: impl Iterator<Item = &'a Value>, of: FileOf) -> Vec<Indexing> {
    entries
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("message"))
        .filter_map(|entry| {
            let message = entry.get("message")?;
            let at = message.get("timestamp").and_then(Value::as_i64)?;
            let content = texts(message.get("content")?);
            match (message.get("role").and_then(Value::as_str)?, of) {
                // As the user typed it, which is what the conversation shows.
                ("user", of) => {
                    let typed: Vec<String> = content
                        .into_iter()
                        .map(|text| {
                            let text = match of {
                                FileOf::Session => text.to_string(),
                                FileOf::Chat => crate::chat::stamp::unstamped(text),
                            };
                            crate::session::skill_request::typed(&text).into_owned()
                        })
                        .collect();
                    let typed: Vec<&str> = typed.iter().map(String::as_str).collect();
                    let message = MessageRef { role: Role::User, at };
                    Some(Indexing {
                        said: Said::new(message, &typed, References::Targets)?,
                        title: Said::new(message, &typed, References::Labels).and_then(|said| first_line(&said.text)),
                    })
                }
                ("assistant", FileOf::Session | FileOf::Chat) => {
                    let said = Said::new(MessageRef { role: Role::Agent, at }, &content, References::Targets)?;
                    Some(Indexing { said, title: None })
                }
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        index: Index,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let index = Index::open(&dir.path().join(FILE)).unwrap();
            Fixture { dir, index }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn found(&self, query: &str) -> Vec<(i64, String)> {
            Reader::open(&self.dir.path().join(FILE))
                .unwrap()
                .search(&Words::new(query).unwrap(), 10)
                .unwrap()
                .into_iter()
                .map(|hit| (hit.message.at, hit.text))
                .collect()
        }
    }

    fn header() -> String {
        json!({"type": "session", "version": 3, "id": "s", "cwd": "/p"}).to_string() + "\n"
    }

    fn line(id: &str, parent: Option<&str>, role: &str, text: &str, at: i64) -> String {
        let message = json!({"role": role, "timestamp": at, "content": [{"type": "text", "text": text}]});
        json!({"type": "message", "id": id, "parentId": parent, "message": message}).to_string() + "\n"
    }

    fn append(file: &Path, text: &str) {
        let mut opened = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(file)
            .unwrap();
        opened.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn messages_with_every_word_are_found_newest_first() {
        let mut f = Fixture::new();
        let (a, b) = (f.file("a.jsonl"), f.file("b.jsonl"));
        append(&a, &header());
        append(
            &a,
            &line("1", None, "user", "How do we get signing past the firewall?", 10),
        );
        append(&a, &line("2", Some("1"), "toolResult", "firewall signing", 11));
        append(
            &a,
            &line(
                "3",
                Some("2"),
                "assistant",
                "The **firewall** asks about unsigned builds.",
                12,
            ),
        );
        append(&b, &line("1", None, "user", "Firewall, then sign", 20));
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Whole(2));
        assert_eq!(f.index.update(&b, FileOf::Session).unwrap(), Indexed::Whole(1));
        assert_eq!(
            f.found("firewall sign"),
            [
                (20, "Firewall, then sign".to_string()),
                (10, "How do we get signing past the firewall?".to_string())
            ]
        );
        assert_eq!(f.found("firewall").len(), 3);
        assert_eq!(f.found("wall"), [], "a word from its start");
    }

    #[test]
    fn what_was_added_is_read_alone_and_an_unfinished_line_waits() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        append(&a, &header());
        append(&a, &line("1", None, "user", "alpha", 1));
        f.index.update(&a, FileOf::Session).unwrap();
        assert!(!f.index.outdated(&a).unwrap());
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Unchanged);
        let next = line("2", Some("1"), "assistant", "beta", 2);
        append(&a, &next[..20]);
        assert!(f.index.outdated(&a).unwrap());
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Added(0));
        append(&a, &next[20..]);
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Added(1));
        assert_eq!((f.found("alpha").len(), f.found("beta").len()), (1, 1));
    }

    #[test]
    fn another_branch_replaces_the_one_it_left() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        append(&a, &line("1", None, "user", "alpha", 1));
        append(&a, &line("2", Some("1"), "assistant", "beta", 2));
        f.index.update(&a, FileOf::Session).unwrap();
        append(&a, &line("3", Some("1"), "assistant", "gamma", 3));
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Whole(2));
        assert_eq!(f.found("beta"), []);
        assert_eq!((f.found("alpha").len(), f.found("gamma").len()), (1, 1));
        // Rewritten shorter: read again.
        std::fs::write(&a, line("9", None, "user", "delta", 9)).unwrap();
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Whole(1));
        assert_eq!((f.found("alpha").len(), f.found("delta").len()), (0, 1));
    }

    #[test]
    fn a_result_names_its_conversation() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        append(&a, &line("1", None, "user", "Fix the login\nplease", 1));
        append(&a, &line("2", Some("1"), "assistant", "alpha", 2));
        let title = |f: &Fixture| {
            Reader::open(&f.file(FILE))
                .unwrap()
                .search(&Words::new("alpha").unwrap(), 1)
                .unwrap()[0]
                .title
                .clone()
        };
        f.index.update(&a, FileOf::Session).unwrap();
        assert_eq!(title(&f).as_deref(), Some("Fix the login"));
        let named = json!({"type": "session_info", "id": "3", "parentId": "2", "name": "Login"});
        append(&a, &format!("{named}\n"));
        assert_eq!(f.index.update(&a, FileOf::Session).unwrap(), Indexed::Added(0));
        assert_eq!(title(&f).as_deref(), Some("Login"));
        // Kept as the conversation goes on.
        append(&a, &line("4", Some("3"), "user", "beta", 4));
        f.index.update(&a, FileOf::Session).unwrap();
        assert_eq!(title(&f).as_deref(), Some("Login"));
    }

    /// A file in a message is found by its whole path, and names the conversation as its chip reads.
    #[test]
    fn a_referenced_file_is_found_by_its_path_and_titled_by_its_label() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        append(&a, &line("1", None, "user", "Fix [file: cli/src/session/queue.rs]", 1));
        f.index.update(&a, FileOf::Session).unwrap();
        let hits = Reader::open(&f.file(FILE))
            .unwrap()
            .search(&Words::new("cli/src/session/queue.rs").unwrap(), 1)
            .unwrap();
        assert_eq!(hits[0].title.as_deref(), Some("Fix session/queue.rs"));
    }

    #[test]
    fn files_that_are_gone_are_dropped() {
        let mut f = Fixture::new();
        let (a, b) = (f.file("a.jsonl"), f.file("b.jsonl"));
        append(&a, &line("1", None, "user", "alpha one", 1));
        append(&b, &line("1", None, "user", "alpha two", 2));
        f.index.update(&a, FileOf::Session).unwrap();
        f.index.update(&b, FileOf::Session).unwrap();
        assert_eq!(f.index.keep_only(&HashSet::from([b.clone()])).unwrap(), 1);
        assert_eq!(f.found("alpha"), [(2, "alpha two".to_string())]);
        assert!(!f.index.outdated(&b).unwrap());
        // Still a session's file, and deleted from pi's folder.
        std::fs::remove_file(&b).unwrap();
        assert_eq!(f.index.keep_only(&HashSet::from([b.clone()])).unwrap(), 1);
        assert_eq!(f.found("alpha"), []);
        let missing = f.file("missing");
        assert_eq!(f.index.update(&missing, FileOf::Session).unwrap(), Indexed::Unchanged);
    }

    #[test]
    fn another_versions_index_or_a_broken_one_is_built_again() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        append(&a, &line("1", None, "user", "alpha", 1));
        f.index.update(&a, FileOf::Session).unwrap();
        let path = f.file(FILE);
        // The same version keeps what it has.
        f.index = Index::open(&path).unwrap();
        assert!(!f.index.outdated(&a).unwrap());
        f.index.conn.pragma_update(None, "user_version", VERSION + 1).unwrap();
        assert!(Index::open(&path).unwrap().outdated(&a).unwrap());
        let broken = f.file("broken.db");
        std::fs::write(&broken, "not a database at all, whatever its name says").unwrap();
        assert!(Index::open(&broken).unwrap().outdated(&a).unwrap());
    }

    #[test]
    fn a_chats_stamps_arent_searched() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        let stamped = "[2026-12-01 10:00 +01:00, first message]\nhello";
        append(&a, &line("1", None, "user", stamped, 1));
        f.index.update(&a, FileOf::Chat).unwrap();
        assert_eq!(f.found("hello"), [(1, "hello".to_string())]);
        assert_eq!(f.found("first"), []);
    }

    /// A skill sent in a chat is found as it was typed, not by the line the agent got after the stamp.
    #[test]
    fn a_chats_skill_is_searched_by_its_command() {
        let mut f = Fixture::new();
        let a = f.file("a.jsonl");
        let sent = "[2026-12-01 10:00 +01:00, first message]\nFix login\n\nUse the task skill.";
        append(&a, &line("1", None, "user", sent, 1));
        f.index.update(&a, FileOf::Chat).unwrap();
        assert_eq!(f.found("task"), [(1, "/task Fix login".to_string())]);
        assert_eq!(f.found("skill"), []);
    }

    #[test]
    fn a_result_shows_the_text_around_the_most_matches() {
        assert_eq!(excerpt("a \u{E000}b\u{E001}\n\nc"), "a b c");
        let far = format!(
            "\u{E000}sign\u{E001} {}the \u{E000}firewall\u{E001} blocks \u{E000}signing\u{E001} {}",
            "x ".repeat(200),
            "y ".repeat(200)
        );
        let shown = excerpt(&far);
        assert!(shown.starts_with("…x x"), "{shown}");
        assert!(shown.contains("the firewall blocks signing y"), "{shown}");
        assert!(shown.ends_with("y…"), "{shown}");
    }
}
