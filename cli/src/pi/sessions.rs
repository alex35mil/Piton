//! pi's own session files, read-only: where pi keeps a workspace's sessions, and a summary of each file (its id,
//! working folder, name, first user message, and last change), so a project lists the conversations it had, recorded
//! by Piton or not; and the model a file last chose ([`selection`]). The rules are pi 1.11's, unchanged since 1.5 (`SessionManager.list`, `getDefaultSessionDir`;
//! `docs/session-format.md`).

use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::session::message_text::MessageText;

/// Where pi keeps the sessions of `workspace` (canonical): `PI_CODING_AGENT_SESSION_DIR` in `env`, else the `sessionDir`
/// setting (the project's `.pi/settings.json` when pi trusts the project, then the agent directory's `settings.json`),
/// else `<agent dir>/sessions/--<path>--/`. Returns the folder and whether it's shared by several workspaces (a custom
/// one), whose files are then filtered by their working folder.
pub fn folder(workspace: &Path, env: &crate::launch::Env, home: &Path, project_trusted: bool) -> (PathBuf, bool) {
    let agent_dir = crate::launch::sandbox::agent_dir(
        env.get("PI_CODING_AGENT_DIR")
            .filter(|v| !v.is_empty())
            .map(String::as_str),
        home,
        workspace,
    );
    if let Some(dir) = env.get("PI_CODING_AGENT_SESSION_DIR").filter(|v| !v.is_empty()) {
        return (custom(dir, home, workspace), true);
    }
    let settings = |file: PathBuf| -> Option<String> {
        let text = std::fs::read_to_string(file).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        value
            .get("sessionDir")?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let project = match project_trusted {
        true => settings(workspace.join(".pi/settings.json")),
        false => None,
    };
    if let Some(dir) = project.or_else(|| settings(agent_dir.join("settings.json"))) {
        return (custom(&dir, home, workspace), true);
    }
    (default_folder(&agent_dir, workspace), false)
}

fn custom(dir: &str, home: &Path, workspace: &Path) -> PathBuf {
    workspace.join(crate::config::expand_home(dir, home))
}

/// pi's default folder for `workspace`: its path without the leading `/`, with `/`, `\`, and `:` as `-`, between `--`.
pub fn default_folder(agent_dir: &Path, workspace: &Path) -> PathBuf {
    let path = workspace.to_string_lossy();
    let safe: String = path
        .strip_prefix('/')
        .unwrap_or(&path)
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            other => other,
        })
        .collect();
    agent_dir.join("sessions").join(format!("--{safe}--"))
}

/// The session files of `source`'s checkouts, each with the working folder it recorded: its own and every worker's, the
/// ones of workers deleted since included. pi names a checkout's folder after its path, so a deleted worker's is found by
/// the workers folder it was in.
pub fn checkout_files(
    source: &Path,
    env: &crate::launch::Env,
    home: &Path,
    project_trusted: bool,
) -> Vec<(PathBuf, PathBuf)> {
    let (own, shared) = folder(source, env, home, project_trusted);
    let mut folders = vec![own.clone()];
    if !shared
        && let Some(workers) = crate::project::workers_dir(source)
        && let Some(prefix) = default_folder(Path::new(""), &workers)
            .file_name()
            .and_then(|name| name.to_str()?.strip_suffix("--").map(|name| format!("{name}-")))
        && let Some(Ok(all)) = own.parent().map(std::fs::read_dir)
    {
        folders.extend(
            all.filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
                .map(|entry| entry.path()),
        );
    }
    folders
        .iter()
        .flat_map(|folder| files(folder))
        .filter_map(|(file, _)| {
            let cwd = working_folder(&file)?;
            // Two paths can give one folder name, and a shared folder holds every workspace's.
            (cwd == source || crate::project::worker_name(&cwd, source).is_some()).then_some((file, cwd))
        })
        .collect()
}

/// Whether two paths are one file, also through a link or in other letters, and both are there.
pub fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        (Ok(_) | Err(_), Ok(_) | Err(_)) => false,
    }
}

/// The working folder in `file`'s header; `None` when it isn't a session file.
fn working_folder(file: &Path) -> Option<PathBuf> {
    match named_folder(file) {
        NamedFolder::Folder(folder) => Some(folder),
        NamedFolder::Unwritten | NamedFolder::Unnamed | NamedFolder::Unreadable => None,
    }
}

/// The folder pi works in when it resumes a session file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedFolder {
    Folder(PathBuf),
    /// pi hasn't written the file yet: it works where it's started.
    Unwritten,
    /// An old file's header names none: it works where it's started.
    Unnamed,
    /// It can't be read, or has no header.
    Unreadable,
}

/// What `file`'s header names. As pi reads it: the first line that's JSON is the header, blank and broken ones before it are
/// skipped.
pub fn named_folder(file: &Path) -> NamedFolder {
    let opened = match std::fs::File::open(file) {
        Ok(opened) => opened,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return NamedFolder::Unwritten,
        Err(_) => return NamedFolder::Unreadable,
    };
    let mut empty = true;
    for line in BufReader::new(opened).lines() {
        let Ok(line) = line else {
            return NamedFolder::Unreadable;
        };
        empty &= line.trim().is_empty();
        let Ok(header) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        return match header.get("type").and_then(Value::as_str) {
            Some("session") => match header.get("cwd").and_then(Value::as_str) {
                Some(cwd) if !cwd.is_empty() => NamedFolder::Folder(cwd.into()),
                Some(_) | None => NamedFolder::Unnamed,
            },
            Some(_) | None => NamedFolder::Unreadable,
        };
    }
    match empty {
        true => NamedFolder::Unwritten,
        false => NamedFolder::Unreadable,
    }
}

/// One session file, summarized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub file: PathBuf,
    pub id: String,
    /// The working folder pi recorded; empty for old files.
    pub cwd: PathBuf,
    /// The latest `session_info` name.
    pub name: Option<String>,
    /// The first line of the first user message.
    pub first_message: Option<String>,
    /// Whether the conversation has any user message: a file with none is an empty pi's.
    pub has_messages: bool,
    /// Unix milliseconds of the file's last change.
    pub modified: u64,
}

impl Summary {
    /// The title a list shows: its name, else its first message.
    pub fn title(&self) -> Option<String> {
        self.name.clone().or_else(|| self.first_message.clone())
    }
}

/// The session files in `folder` (`*.jsonl`), newest first by last change, without reading them.
pub fn files(folder: &Path) -> Vec<(PathBuf, u64)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<(PathBuf, u64)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            meta.is_file().then(|| (e.path(), modified))
        })
        .collect();
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    files
}

/// Whether `file` is a pi session file: a `.jsonl` whose first line is pi's session header.
pub fn is_session_file(file: &Path) -> bool {
    let header = || -> Option<bool> {
        if file.extension()? != "jsonl" || !file.symlink_metadata().ok()?.is_file() {
            return Some(false);
        }
        let line = BufReader::new(std::fs::File::open(file).ok()?).lines().next()?.ok()?;
        let header: Value = serde_json::from_str(&line).ok()?;
        Some(header.get("type")?.as_str()? == "session")
    };
    header().unwrap_or(false)
}

/// Reads one session file's summary; `None` when it isn't a pi session file.
pub fn summarize(file: &Path, modified: u64) -> Option<Summary> {
    let reader = BufReader::new(std::fs::File::open(file).ok()?);
    let mut lines = reader.lines();
    let header: Value = serde_json::from_str(&lines.next()?.ok()?).ok()?;
    if header.get("type")?.as_str()? != "session" {
        return None;
    }
    let mut summary = Summary {
        file: file.to_path_buf(),
        id: header.get("id")?.as_str()?.to_string(),
        cwd: PathBuf::from(header.get("cwd").and_then(Value::as_str).unwrap_or_default()),
        name: None,
        first_message: None,
        has_messages: false,
        modified,
    };
    for line in lines.map_while(Result::ok) {
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("session_info") => {
                summary.name = entry
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string);
            }
            Some("message") => {
                let message = entry.get("message");
                if message.and_then(|m| m.get("role")).and_then(Value::as_str) != Some("user") {
                    continue;
                }
                summary.has_messages = true;
                if summary.first_message.is_none() {
                    summary.first_message = message.and_then(|m| m.get("content")).and_then(first_line);
                }
            }
            Some(_) | None => {}
        }
    }
    Some(summary)
}

/// How far back from a file's end [`answer_since`] looks: pi writes little after the answer it was cut off in.
const TAIL: u64 = 1024 * 1024;

/// The agent's message at the end of `file` that started at `since` (Unix ms) or later, as its `message_end` would carry it.
/// A sandboxed pi names the file, so only a regular one is read.
pub fn answer_since(file: &Path, since: i64) -> Option<Value> {
    use std::{
        io::{Read, Seek, SeekFrom},
        os::unix::fs::OpenOptionsExt,
    };
    let mut opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(file)
        .ok()?;
    let found = opened.metadata().ok().filter(|m| m.is_file())?;
    opened.seek(SeekFrom::Start(found.len().saturating_sub(TAIL))).ok()?;
    let mut tail = Vec::new();
    opened.take(TAIL).read_to_end(&mut tail).ok()?;
    tail.split(|byte| *byte == b'\n').rev().find_map(|line| {
        let mut entry: Value = serde_json::from_slice(line).ok()?;
        let message = entry.get_mut("message")?;
        let answer = message.get("role")? == "assistant" && message.get("timestamp")?.as_i64()? >= since;
        answer.then(|| message.take())
    })
}

/// The model and thinking level `file`'s conversation last chose explicitly: the last `model_change` and
/// `thinking_level_change` on its current branch (from its last entry, along `parentId`, as pi opens it). Assistant
/// messages don't count: after pi fell back to another model, they name that one. Each is `None` when the branch has
/// none, and both when the file can't be read.
pub fn selection(file: &Path) -> crate::pi::models::MainModel {
    use crate::pi::models::{MainModel, ModelRef, ThinkingLevel};
    let Ok(text) = std::fs::read_to_string(file) else {
        return MainModel::default();
    };
    let entries: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry.get("type").and_then(Value::as_str) != Some("session"))
        .collect();
    let by_id: std::collections::HashMap<&str, &Value> = entries
        .iter()
        .filter_map(|entry| Some((entry.get("id")?.as_str()?, entry)))
        .collect();
    let mut found = MainModel::default();
    let mut seen = std::collections::HashSet::new();
    let mut at = entries.last();
    while let Some(entry) = at {
        let text = |key: &str| entry.get(key).and_then(Value::as_str);
        match text("type") {
            Some("model_change") if found.model.is_none() => {
                if let (Some(provider), Some(id)) = (text("provider"), text("modelId")) {
                    found.model = Some(ModelRef::new(provider, id));
                }
            }
            Some("thinking_level_change") if found.thinking.is_none() => {
                found.thinking = text("thinkingLevel").and_then(ThinkingLevel::parse);
            }
            Some(_) | None => {}
        }
        if found.model.is_some() && found.thinking.is_some() {
            break;
        }
        at = text("parentId")
            .filter(|parent| seen.insert(*parent))
            .and_then(|parent| by_id.get(parent).copied());
    }
    found
}

/// The first non-empty line of a message's content (a string, or text blocks), its references as their chips read, at most 80
/// characters.
fn first_line(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => return None,
    };
    let line = MessageText::read(&text).first_line()?;
    Some(match line.chars().count() > 80 {
        true => format!("{}…", line.chars().take(79).collect::<String>()),
        false => line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_line_names_a_file_as_its_chip_does() {
        let content = serde_json::json!([{"type": "text", "text": "\nFix [file: cli/src/session/queue.rs]\nnow"}]);
        assert_eq!(first_line(&content).as_deref(), Some("Fix session/queue.rs"));
    }

    #[test]
    fn the_answer_pi_was_cut_off_in_is_at_its_file_s_end() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.jsonl");
        let message = |role: &str, at: i64| serde_json::json!({"type": "message", "message": {"role": role, "timestamp": at, "content": "x".repeat(600_000)}});
        let custom = serde_json::json!({"type": "custom", "data": {}});
        let lines = [
            message("assistant", 10),
            message("user", 15),
            message("assistant", 20),
            custom,
        ];
        std::fs::write(&file, lines.map(|line| format!("{line}\n")).concat()).unwrap();
        let at = |since| answer_since(&file, since).map(|message| message["timestamp"].as_i64().unwrap());
        assert_eq!((at(20), at(12), at(21)), (Some(20), Some(20), None));
        let link = dir.path().join("link.jsonl");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(answer_since(&link, 20), None);
        let pipe = dir.path().join("pipe.jsonl");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert_eq!(answer_since(&pipe, 20), None, "it doesn't wait for a writer");
    }

    #[test]
    fn the_default_folder_is_pi_s() {
        assert_eq!(
            default_folder(Path::new("/a/agent"), Path::new("/Users/me/Projects/app.workers/fix")),
            PathBuf::from("/a/agent/sessions/--Users-me-Projects-app.workers-fix--")
        );
    }

    #[test]
    fn folders_follow_pi_s_order() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = home.join("agent");
        let workspace = home.join("repo");
        std::fs::create_dir_all(workspace.join(".pi")).unwrap();
        std::fs::create_dir_all(&agent).unwrap();
        let mut env: crate::launch::Env = [("PI_CODING_AGENT_DIR".to_string(), agent.display().to_string())].into();
        assert_eq!(
            folder(&workspace, &env, home, true),
            (default_folder(&agent, &workspace), false)
        );
        std::fs::write(agent.join("settings.json"), r#"{"sessionDir": "~/global-sessions"}"#).unwrap();
        assert_eq!(
            folder(&workspace, &env, home, true),
            (home.join("global-sessions"), true)
        );
        std::fs::write(workspace.join(".pi/settings.json"), r#"{"sessionDir": "local"}"#).unwrap();
        assert_eq!(folder(&workspace, &env, home, true), (workspace.join("local"), true));
        // An untrusted project's settings aren't read.
        assert_eq!(
            folder(&workspace, &env, home, false),
            (home.join("global-sessions"), true)
        );
        env.insert("PI_CODING_AGENT_SESSION_DIR".into(), "/env/sessions".into());
        assert_eq!(
            folder(&workspace, &env, home, true),
            (PathBuf::from("/env/sessions"), true)
        );
    }

    #[test]
    fn a_projects_files_include_its_deleted_workers() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agent = home.join("agent");
        let source = home.join("app");
        std::fs::create_dir_all(&source).unwrap();
        let env: crate::launch::Env = [("PI_CODING_AGENT_DIR".to_string(), agent.display().to_string())].into();
        let write = |folder: &Path, name: &str, cwd: &Path| {
            std::fs::create_dir_all(folder).unwrap();
            let header = serde_json::json!({"type": "session", "id": name, "cwd": cwd});
            std::fs::write(folder.join(name), format!("{header}\n")).unwrap();
        };
        // The worker's folder isn't there any more, only what pi kept of it.
        let gone = home.join("app.workers/fix-login");
        write(&default_folder(&agent, &source), "own.jsonl", &source);
        write(&default_folder(&agent, &gone), "gone.jsonl", &gone);
        // Another project whose folder's name starts the same.
        let other = home.join("app.workers-old");
        write(&default_folder(&agent, &other), "other.jsonl", &other);
        let found = |env: &crate::launch::Env| {
            let mut found: Vec<PathBuf> = checkout_files(&source, env, home, false)
                .into_iter()
                .map(|(_, cwd)| cwd)
                .collect();
            found.sort();
            found
        };
        assert_eq!(found(&env), [source.clone(), gone.clone()]);
        // One folder for every workspace: told apart by their working folders.
        let shared = home.join("shared");
        for (name, cwd) in [("a.jsonl", &source), ("b.jsonl", &gone), ("c.jsonl", &other)] {
            write(&shared, name, cwd);
        }
        let mut env = env;
        env.insert("PI_CODING_AGENT_SESSION_DIR".into(), shared.display().to_string());
        assert_eq!(found(&env), [source.clone(), gone.clone()]);
    }

    #[test]
    fn a_files_selection_is_its_branchs_last_explicit_choice() {
        use crate::pi::models::{ModelRef, ThinkingLevel};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("s.jsonl");
        let lines = [
            r#"{"type":"session","version":3,"id":"s","timestamp":"t","cwd":"/w"}"#,
            r#"{"type":"model_change","id":"1","parentId":null,"provider":"claude-code","modelId":"opus"}"#,
            r#"{"type":"thinking_level_change","id":"2","parentId":"1","thinkingLevel":"high"}"#,
            r#"{"type":"model_change","id":"3","parentId":"2","provider":"faux","modelId":"abandoned"}"#,
            // A branch from 2: the change on 3 isn't on it. Its answer names the model pi fell back to.
            r#"{"type":"message","id":"4","parentId":"2","message":{"role":"user","content":"hi"}}"#,
            r#"{"type":"message","id":"5","parentId":"4","message":{"role":"assistant","provider":"anthropic","model":"opus"}}"#,
            "not json",
        ];
        std::fs::write(&file, lines.join("\n")).unwrap();
        let found = selection(&file);
        assert_eq!(found.model, Some(ModelRef::new("claude-code", "opus")));
        assert_eq!(found.thinking, Some(ThinkingLevel::High));
        std::fs::write(&file, [lines[0], lines[4]].join("\n")).unwrap();
        assert_eq!(selection(&file), Default::default());
        assert_eq!(selection(&dir.path().join("missing.jsonl")), Default::default());
    }

    #[test]
    fn files_are_summarized() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("2026_a.jsonl");
        let lines = [
            r#"{"type":"session","version":3,"id":"a","timestamp":"t","cwd":"/w"}"#,
            r#"{"type":"message","id":"1","parentId":null,"timestamp":"t","message":{"role":"system","content":""}}"#,
            r#"{"type":"message","id":"2","parentId":"1","timestamp":"t","message":{"role":"user","content":[{"type":"text","text":"\n  Fix the login bug\nplease"}]}}"#,
            r#"{"type":"session_info","id":"3","parentId":"2","timestamp":"t","name":"Login"}"#,
            "not json",
        ];
        std::fs::write(&file, lines.join("\n")).unwrap();
        let summary = summarize(&file, 9).unwrap();
        assert_eq!(summary.id, "a");
        assert_eq!(summary.cwd, PathBuf::from("/w"));
        assert_eq!(summary.first_message.as_deref(), Some("Fix the login bug"));
        assert_eq!(summary.title().as_deref(), Some("Login"));
        assert!(summary.has_messages);
        let empty = dir.path().join("b.jsonl");
        std::fs::write(&empty, lines[0]).unwrap();
        assert!(!summarize(&empty, 1).unwrap().has_messages);
        let other = dir.path().join("c.jsonl");
        std::fs::write(&other, "{\"type\":\"x\"}").unwrap();
        assert_eq!(summarize(&other, 1), None);
        std::fs::write(dir.path().join("notes.txt"), "").unwrap();
        let listed: Vec<_> = files(dir.path()).into_iter().map(|(f, _)| f).collect();
        assert_eq!(listed.len(), 3);
    }
}
