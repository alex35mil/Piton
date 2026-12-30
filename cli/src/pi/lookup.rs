//! One-off lookups with pi's own SDK, before a session runs: a script run with Node in a workspace's launch
//! ([`run_script`]), what an answer is for ([`Key`]), and the answers kept until a file they came from changes
//! ([`Cache`]). What's looked up is `providers`', `models`', and `commands`'.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use crate::launch::{Env, SessionRuntime, oneoff};

/// How long a lookup may take on its own (loading the user's extensions takes seconds); a caller's deadline ends it
/// sooner.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Why a lookup's script gave no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScriptError {
    /// pi's package folder wasn't found from the `pi` this launch runs.
    #[error("pi's package folder wasn't found from {launcher}")]
    NoPackage { launcher: String },
    /// The run failed, or its answer can't be read.
    #[error("{message}")]
    Failed { message: String },
}

impl ScriptError {
    pub(super) fn failed(message: impl ToString) -> Self {
        ScriptError::Failed {
            message: message.to_string(),
        }
    }
}

/// What an answer about a workspace's sessions is for: the same inputs give the same answer while its files don't change.
/// The environment is a digest of the launch's (a key set there makes a provider usable), kept in memory only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub package: PathBuf,
    pub workspace: PathBuf,
    pub runtime: SessionRuntime,
    pub project_trusted: bool,
    pub launch: u64,
}

/// A digest of a launch's environment and pi arguments, so the cache retains neither.
pub fn launch_digest(env: &Env, args: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    env.hash(&mut hasher);
    args.hash(&mut hasher);
    hasher.finish()
}

/// Files and folders with their modification times (none: missing), never their contents.
type Stamps = Vec<(PathBuf, Option<SystemTime>)>;

fn modified(file: &Path) -> Option<SystemTime> {
    std::fs::metadata(file).and_then(|m| m.modified()).ok()
}

/// Answers, each kept while the files it came from are as they were.
#[derive(Debug)]
pub struct Cache<K, V> {
    entries: Mutex<Vec<(K, Stamps, V)>>,
}

impl<K, V> Default for Cache<K, V> {
    fn default() -> Self {
        Cache {
            entries: Mutex::default(),
        }
    }
}

impl<K: PartialEq, V: Clone> Cache<K, V> {
    pub fn get(&self, key: &K) -> Option<V> {
        crate::session::lock(&self.entries)
            .iter()
            .find(|(k, seen, _)| k == key && seen.iter().all(|(file, time)| modified(file) == *time))
            .map(|(_, _, answer)| answer.clone())
    }

    /// Keeps `answer` for `key` as of `files`' current state.
    pub fn put(&self, key: K, files: Vec<PathBuf>, answer: &V) {
        let stamps = files
            .into_iter()
            .map(|file| {
                let time = modified(&file);
                (file, time)
            })
            .collect();
        let mut entries = crate::session::lock(&self.entries);
        entries.retain(|(k, _, _)| *k != key);
        entries.push((key, stamps, answer.clone()));
    }
}

/// pi's package folder for the `pi` that `command` runs with `env`'s `PATH`.
pub fn package(command: &str, env: &Env) -> Result<PathBuf, ScriptError> {
    let launcher = crate::launch::resolve_program(command, env);
    super::catalog::package_folder(Path::new(&launcher)).ok_or(ScriptError::NoPackage { launcher })
}

/// Node for `pi`'s launcher: the one next to it (a bundled one), else `env`'s `PATH`. Never a bare `node`, which the
/// launch would look up in its own `PATH` and could find something else (a test harness, in a test).
fn node(command: &str, env: &Env) -> Result<String, ScriptError> {
    let launcher = crate::launch::resolve_program(command, env);
    let beside = Path::new(&launcher)
        .parent()
        .map(|d| d.join("node"))
        .filter(|n| n.is_file());
    let node = match beside {
        Some(node) => node.to_string_lossy().into_owned(),
        None => crate::launch::resolve_program("node", env),
    };
    match node.contains('/') {
        true => Ok(node),
        false => Err(ScriptError::failed("node isn't on pi's PATH")),
    }
}

/// A script and what it's told: `source` gets pi's package folder, the workspace, whether the project is trusted, then
/// `args`, and `input` on stdin. It prints a marker on a line of its own before its answer ([`answer`]): anything above is
/// what extensions printed while they loaded.
pub(super) struct Script<'a> {
    pub source: &'a str,
    pub args: Vec<String>,
    pub input: String,
}

/// Runs `script` for the pi that `pi_command` starts, in `workspace`'s `launch`, and returns what it printed.
pub(super) async fn run_script(
    launch: &oneoff::Launch,
    tokens: &Arc<crate::agent::Tokens>,
    pi_command: &str,
    package: &Path,
    workspace: &Path,
    project_trusted: bool,
    script: Script<'_>,
) -> Result<String, ScriptError> {
    let mut argv = vec![
        node(pi_command, launch.env())?,
        "--input-type=module".into(),
        "-e".into(),
        script.source.into(),
        "--".into(),
        package.to_string_lossy().into_owned(),
        workspace.to_string_lossy().into_owned(),
        match project_trusted {
            true => "approve",
            false => "no-approve",
        }
        .into(),
    ];
    argv.extend(script.args);
    let out = launch
        .run(tokens, argv, workspace, &script.input, TIMEOUT)
        .await
        .map_err(ScriptError::failed)?;
    if !out.status.success() {
        let stderr = out.stderr.trim();
        return Err(ScriptError::failed(
            stderr.lines().find(|l| l.contains("Error")).unwrap_or(stderr),
        ));
    }
    Ok(out.stdout)
}

/// The answer a script printed after its `marker`.
pub(super) fn answer<T: serde::de::DeserializeOwned>(stdout: &str, marker: &str) -> Result<T, ScriptError> {
    let unreadable = |why: String| {
        ScriptError::failed(format!(
            "unreadable answer ({why}): {}",
            stdout.trim().chars().take(200).collect::<String>()
        ))
    };
    let (_, answer) = stdout
        .rsplit_once(&format!("{marker}\n"))
        .ok_or_else(|| unreadable("no answer line".into()))?;
    serde_json::from_str(answer.trim()).map_err(|e| unreadable(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer holds until one of its files changes, one that wasn't there appearing included.
    #[test]
    fn the_cache_follows_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("models.json");
        let cache = Cache::default();
        cache.put("a", vec![file.clone()], &1);
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"b"), None);
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(cache.get(&"a"), None);
        cache.put("a", vec![file.clone()], &2);
        assert_eq!(cache.get(&"a"), Some(2));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(cache.get(&"a"), None);
    }

    #[test]
    fn an_answer_follows_its_marker() {
        assert_eq!(answer::<Vec<u8>>("noise\nM\n[1]\n", "M"), Ok(vec![1]));
        assert!(matches!(answer::<Vec<u8>>("[1]", "M"), Err(ScriptError::Failed { .. })));
        assert!(matches!(
            answer::<Vec<u8>>("M\nx", "M"),
            Err(ScriptError::Failed { .. })
        ));
    }
}
