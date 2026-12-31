//! A seed: what the dev instance starts with, as a TOML data file an agent writes for the change it made. Parsing
//! checks everything, so a seed that loads can be written; nothing is replaced for one that doesn't.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{launch::SessionRuntime, project};

/// The most sessions a seed makes, its repeats counted.
const MAX_SESSIONS: usize = 1_000;
/// The most turns in all its conversations, repeats counted.
const MAX_TURNS: usize = 20_000;
/// The most live sessions: each is a running pi.
const MAX_LIVE: usize = 24;

#[derive(Debug, thiserror::Error)]
pub enum SeedError {
    #[error("no seed named {name:?} (looked for {})", path.display())]
    Unknown { name: String, path: PathBuf },
    #[error("can't read {}: {source}", path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("{}: {source}", path.display())]
    Parse { path: PathBuf, source: toml::de::Error },
}

/// What a dev instance starts with.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "SeedFile")]
pub struct Seed {
    pub projects: Vec<Project>,
}

/// A scratch project: a Git repository with one commit of `files`, but for `.piton/*.local.*`, which are the user's own.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub name: String,
    pub files: BTreeMap<String, String>,
    pub sessions: Vec<Session>,
}

/// A session, `repeat` times.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Session {
    pub title: String,
    pub checkout: Checkout,
    pub runtime: SessionRuntime,
    pub repeat: usize,
    pub state: State,
}

/// Where a session runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Checkout {
    Source,
    Worker { name: String },
}

/// What a session is doing when the app opens.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum State {
    /// Its pi isn't running; its conversation, which ended `minutes_ago`, is there and resumes.
    Stopped { minutes_ago: u64, turns: Vec<Turn> },
    /// Its pi runs on the scripted model, which got `prompt`.
    Live { prompt: String },
}

/// One exchange, `repeat` times.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub user: String,
    /// A command the agent ran before it answered.
    #[serde(default)]
    pub tool: Option<Tool>,
    pub assistant: String,
    #[serde(default = "once")]
    pub repeat: usize,
}

/// A bash call and its result.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub command: String,
    pub output: String,
    #[serde(default)]
    pub failed: bool,
}

/// The file as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedFile {
    #[serde(default)]
    projects: Vec<ProjectFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    name: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
    #[serde(default)]
    sessions: Vec<SessionFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionFile {
    title: String,
    worker: Option<String>,
    runtime: Option<SessionRuntime>,
    #[serde(default = "once")]
    repeat: usize,
    minutes_ago: Option<u64>,
    turns: Option<Vec<Turn>>,
    live: Option<String>,
}

fn once() -> usize {
    1
}

/// `name` as a folder's name: it must be its own slug, so it's one plain path component.
fn folder_name(what: &str, name: &str) -> Result<(), String> {
    match project::name::slug(name) {
        Some(slug) if slug.as_str() == name => Ok(()),
        Some(slug) => Err(format!("{what} {name:?} can't name a folder; use {:?}", slug.as_str())),
        None => Err(format!("{what} {name:?} can't name a folder")),
    }
}

impl TryFrom<SeedFile> for Seed {
    type Error = String;

    fn try_from(file: SeedFile) -> Result<Self, String> {
        if file.projects.is_empty() {
            return Err("a seed needs at least one [[projects]]".into());
        }
        let mut names = BTreeSet::new();
        let (mut sessions, mut turns, mut live) = (0usize, 0usize, 0usize);
        let mut projects = Vec::new();
        for project in file.projects {
            folder_name("project", &project.name)?;
            if !names.insert(project.name.clone()) {
                return Err(format!("two projects are named {:?}", project.name));
            }
            for path in project.files.keys() {
                project::validate_relative(path).map_err(|why| format!("file {path:?} {why}"))?;
                if path.split('/').any(|part| part.eq_ignore_ascii_case(".git")) {
                    return Err(format!("file {path:?} is inside .git"));
                }
            }
            let checked: Vec<Session> = project
                .sessions
                .into_iter()
                .map(Session::try_from)
                .collect::<Result<_, _>>()?;
            for session in &checked {
                sessions = sessions.saturating_add(session.repeat);
                match &session.state {
                    State::Live { .. } => live = live.saturating_add(session.repeat),
                    State::Stopped { turns: own, .. } => {
                        let own = own.iter().fold(0usize, |sum, turn| sum.saturating_add(turn.repeat));
                        turns = turns.saturating_add(own.saturating_mul(session.repeat));
                    }
                }
            }
            projects.push(Project {
                name: project.name,
                files: project.files,
                sessions: checked,
            });
        }
        for (what, count, max) in [
            ("sessions", sessions, MAX_SESSIONS),
            ("turns", turns, MAX_TURNS),
            ("live sessions", live, MAX_LIVE),
        ] {
            if count > max {
                return Err(format!("{count} {what}; a seed may make {max}"));
            }
        }
        Ok(Seed { projects })
    }
}

impl TryFrom<SessionFile> for Session {
    type Error = String;

    fn try_from(file: SessionFile) -> Result<Self, String> {
        let title = file.title;
        if title.trim().is_empty() {
            return Err("a session needs a title".into());
        }
        let checkout = match file.worker {
            None => Checkout::Source,
            Some(name) => {
                folder_name("worker", &name)?;
                Checkout::Worker { name }
            }
        };
        let state = match (file.turns, file.live, file.minutes_ago) {
            (Some(turns), None, minutes_ago) => {
                if turns.is_empty() {
                    return Err(format!("session {title:?} needs at least one turn"));
                }
                State::Stopped {
                    minutes_ago: minutes_ago.unwrap_or(0),
                    turns,
                }
            }
            (None, Some(prompt), None) => {
                if prompt.trim().is_empty() {
                    return Err(format!("session {title:?} has an empty `live` prompt"));
                }
                State::Live { prompt }
            }
            (None, Some(_), Some(_)) => {
                return Err(format!("session {title:?} is live: `minutes_ago` is for a stopped one"));
            }
            (Some(_), Some(_), _) | (None, None, _) => {
                return Err(format!(
                    "session {title:?} needs either `turns` (stopped, with that conversation) or `live` (running, with \
                     that prompt)"
                ));
            }
        };
        Ok(Session {
            title,
            checkout,
            runtime: file.runtime.unwrap_or(SessionRuntime::Sandbox),
            repeat: file.repeat,
            state,
        })
    }
}

impl Seed {
    /// What an instance started without a seed has: one empty project, so a session can be started at once.
    pub fn empty() -> Self {
        Seed {
            projects: vec![Project {
                name: "scratch".into(),
                files: BTreeMap::new(),
                sessions: Vec::new(),
            }],
        }
    }

    /// Loads `seed`: a committed seed's name (`many-sessions`, from the folder `committed`), or a file's path.
    pub fn load(seed: &str, committed: &Path) -> Result<Self, SeedError> {
        let named = !seed.contains('/') && !seed.ends_with(".toml");
        let path = match named {
            true => committed.join(format!("{seed}.toml")),
            false => PathBuf::from(seed),
        };
        if named && !path.is_file() {
            return Err(SeedError::Unknown {
                name: seed.into(),
                path,
            });
        }
        let text = std::fs::read_to_string(&path).map_err(|source| SeedError::Read {
            path: path.clone(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| SeedError::Parse { path, source })
    }

    /// Its sessions, repeats counted.
    pub fn session_count(&self) -> usize {
        self.projects.iter().flat_map(|p| &p.sessions).map(|s| s.repeat).sum()
    }

    /// Its sessions the apps' sidebar leaves out: stopped threads, which only the project's History lists.
    pub fn history_only_count(&self) -> usize {
        self.projects
            .iter()
            .flat_map(|p| &p.sessions)
            .filter(|s| match (&s.checkout, &s.state) {
                (Checkout::Source, State::Stopped { .. }) => true,
                (Checkout::Source, State::Live { .. }) | (Checkout::Worker { .. }, _) => false,
            })
            .map(|s| s.repeat)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> String {
        toml::from_str::<Seed>(text).expect_err(text).to_string()
    }

    fn session(rest: &str) -> String {
        format!("[[projects]]\nname = \"app\"\n[[projects.sessions]]\ntitle = \"T\"\n{rest}\n")
    }

    #[test]
    fn a_seed_reads_its_projects_and_sessions() {
        let seed: Seed = toml::from_str(
            r##"
            [[projects]]
            name = "app"
            files = { "src/main.rs" = "fn main() {}" }

            [[projects.sessions]]
            title = "Fix login"
            worker = "fix-login"
            minutes_ago = 5
            turns = [
                { user = "Fix it", tool = { command = "ls", output = "a" }, assistant = "Done", repeat = 3 },
            ]

            [[projects.sessions]]
            title = "Waiting"
            runtime = "host"
            live = "ask"
            "##,
        )
        .unwrap();
        let [project] = seed.projects.as_slice() else {
            panic!("one project")
        };
        assert_eq!(project.files["src/main.rs"], "fn main() {}");
        assert_eq!(
            project.sessions[0].checkout,
            Checkout::Worker {
                name: "fix-login".into()
            }
        );
        assert_eq!(project.sessions[0].runtime, SessionRuntime::Sandbox);
        assert_eq!(project.sessions[1].state, State::Live { prompt: "ask".into() });
        assert_eq!(project.sessions[1].runtime, SessionRuntime::Host);
        assert_eq!(seed.session_count(), 2);
    }

    #[test]
    fn invalid_seeds_are_refused_with_why() {
        assert!(refused("").contains("at least one"));
        assert!(refused("[[projects]]\nname = \"app\"\ncolour = 1\n").contains("colour"));
        assert!(refused("[[projects]]\nname = \"../x\"\n").contains("can't name a folder"));
        assert!(refused("[[projects]]\nname = \"a\"\n[[projects]]\nname = \"a\"\n").contains("two projects"));
        for path in ["../x", "/etc/x", "a//b", ".git/hooks/x", "sub/.GIT/config"] {
            let text = format!("[[projects]]\nname = \"a\"\nfiles = {{ \"{path}\" = \"\" }}\n");
            assert!(refused(&text).contains("file"), "{path}");
        }
        assert!(refused(&session("")).contains("either `turns`"));
        assert!(
            refused(&session(
                "live = \"ask\"\nturns = [{ user = \"a\", assistant = \"b\" }]"
            ))
            .contains("either")
        );
        assert!(refused(&session("live = \"ask\"\nminutes_ago = 1")).contains("minutes_ago"));
        assert!(refused(&session("turns = []")).contains("at least one turn"));
        assert!(refused(&session("live = \"ask\"\nworker = \"a/b\"")).contains("can't name a folder"));
        assert!(refused(&session("turns = [{ user = \"a\", assistant = \"b\", model = \"x\" }]")).contains("model"));
    }

    #[test]
    fn counts_are_bounded_repeats_included() {
        let turns = |n: usize| format!("turns = [{{ user = \"a\", assistant = \"b\", repeat = {n} }}]");
        assert!(refused(&session(&format!("repeat = 1001\n{}", turns(1)))).contains("sessions"));
        assert!(refused(&session(&format!("repeat = 3\n{}", turns(10_000)))).contains("turns"));
        assert!(refused(&session("repeat = 25\nlive = \"ask\"")).contains("live"));
        assert!(refused(&session(&format!("repeat = 2\n{}", turns(i64::MAX as usize)))).contains("turns"));
    }

    /// Every committed seed loads with this build.
    #[test]
    fn the_committed_seeds_load() {
        let folder = super::super::committed_seeds();
        let mut count = 0;
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let seed = Seed::load(&name, &folder).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(seed.history_only_count(), 0, "{name}: every session is in the sidebar");
            count += 1;
        }
        assert!(count > 0);
        assert!(matches!(Seed::load("nope", &folder), Err(SeedError::Unknown { .. })));
    }
}
