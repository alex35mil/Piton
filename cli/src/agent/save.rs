//! `save`: code in pi's process asks the user to save several files at once, protected ones included. One question shows
//! every file's diff, and one answer writes them all, or none.
//!
//! The diffs are made once, as the request arrives, and a yes writes only while every file still is what its diff was
//! made from. A write that fails puts the files already written back. The caller never writes a file itself, and only a
//! client answers.
//!
//! `rpc` clients get the diffs as text, never pi's file review: pi.nvim writes a reviewed file as the user accepts it,
//! which one answer for several files can't be.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    Controls, Protected,
    approval::Asker,
    canonical_target,
    protected::folded,
    write::{Removable, controls_notes, read_file, remove_entry, write_approved},
};
use crate::{
    code::CONTEXT_LINES,
    daemon::Daemon,
    session::{
        SessionCmd, SessionKey,
        file_change::{Before, FileChange, Proposed},
        question::{ChangedFile, Class, Offer, Question, Subject},
    },
};

/// The longest title, in characters.
const TITLE_MAX: usize = 200;

/// The request on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    /// What's asked, in one line of plain text.
    pub title: String,
    pub asker: Asker,
    pub files: Vec<NewContent>,
}

/// A file's whole new content.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewContent {
    /// Absolute.
    pub path: PathBuf,
    pub content: String,
}

/// A save, checked: every file is one the session may ask for, with what it held then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Save {
    pub title: String,
    asker: Asker,
    files: Vec<File>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct File {
    /// The folder it's read and written from, following no symlink below it.
    root: PathBuf,
    /// Where it really is.
    path: PathBuf,
    controls: Controls,
    /// What its diff is made from: none for a new file.
    before: Option<String>,
    content: String,
}

/// What a save came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SaveOutcome {
    /// These were written, in the request's order. The others already had their new content.
    Saved { files: Vec<PathBuf> },
    /// The user denied it, with why when they said: nothing was written.
    Denied {
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The user approved, but these aren't what their diffs were made from any more: nothing was written.
    Changed { files: Vec<PathBuf> },
    /// The user approved, but `file` couldn't be written. The ones written before it were put back, except `left`.
    Failed {
        file: PathBuf,
        reason: String,
        left: Vec<PathBuf>,
    },
    /// Not asked, with why.
    Refused { reason: String },
    /// No answer: it isn't a denial, and nothing was written.
    NotAnswered { reason: String },
}

/// What `save` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SaveResponse {
    Save(SaveOutcome),
    /// The session ended before the user answered.
    Ended,
}

/// Asks `session`'s user, as long as it takes. Dropping the future (the caller stopped waiting) withdraws the question.
pub async fn serve(daemon: &Daemon, session: SessionKey, request: SaveRequest) -> SaveResponse {
    let Some(handle) = daemon.session(session) else {
        return SaveResponse::Ended;
    };
    // Wakes the session when the caller stops waiting, so it closes the question at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    let (reply, outcome) = tokio::sync::oneshot::channel();
    if handle.tx.send(SessionCmd::Save { request, reply }).is_err() {
        return SaveResponse::Ended;
    }
    outcome.await.map_or(SaveResponse::Ended, SaveResponse::Save)
}

impl Save {
    /// `request`, with what its files hold now, or why the session may not ask for it. A file that already has its new
    /// content is left out. Besides its protected files, a session may save the ones in its checkout it may write
    /// itself (`may_write`).
    pub fn plan(
        request: SaveRequest,
        protected: &Protected,
        may_write: impl Fn(&Path) -> bool,
    ) -> Result<Self, String> {
        if request.files.is_empty() {
            return Err("there are no files to save".into());
        }
        // A notification shows the title before the files a yes writes: it can't push them out.
        let title = request.title.trim().to_string();
        if title.is_empty() || title.contains('\n') || title.chars().count() > TITLE_MAX {
            return Err(format!(
                "the title has to be one line of at most {TITLE_MAX} characters"
            ));
        }
        let mut seen: Vec<PathBuf> = Vec::new();
        let mut files = Vec::new();
        for NewContent { path: asked, content } in request.files {
            if !asked.is_absolute() {
                return Err(format!("{} isn't an absolute path", asked.display()));
            }
            let path = canonical_target(&asked);
            let (root, controls) = match protected.check(&path) {
                Some(file) => (file.root, file.controls),
                None if protected.in_checkout(&path) && may_write(&path) => {
                    (protected.checkout.clone(), Controls::Other)
                }
                None => {
                    return Err(format!(
                        "{} is neither a protected file of this session nor one in its checkout that it may write",
                        asked.display()
                    ));
                }
            };
            if seen.contains(&folded(&path)) {
                return Err(format!("{} is there twice", asked.display()));
            }
            seen.push(folded(&path));
            let before = read_file(&root, &path).map_err(|e| format!("can't read {}: {e}", asked.display()))?;
            if before.as_ref() != Some(&content) {
                files.push(File {
                    root,
                    path,
                    controls,
                    before,
                    content,
                });
            }
        }
        Ok(Self {
            title,
            asker: request.asker,
            files,
        })
    }

    /// Whether every file already has its new content: there's nothing to ask.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn question(&self) -> Question {
        let files = self.files.iter().map(|file| ChangedFile {
            notes: controls_notes(&[file.controls]),
            ..ChangedFile::at(&file.path)
        });
        Question {
            class: Class::Approval,
            title: self.title.clone(),
            asker: (&self.asker).into(),
            subject: Some(Subject::Changes { files: files.collect() }),
            notes: Vec::new(),
            details: Vec::new(),
            link: None,
            fields: Vec::new(),
            answers: vec![
                Offer::Once { loses_work: false }.labeled("Save"),
                Offer::Deny { reason: true }.labeled("Deny"),
            ],
        }
    }

    /// Each file's change, in the question's order.
    pub fn changes(&self) -> Vec<Proposed> {
        self.files
            .iter()
            .map(|file| Proposed {
                change: FileChange::Write {
                    path: file.path.clone(),
                    content: file.content.clone(),
                },
                before: match &file.before {
                    Some(before) => Before::Known(before.clone()),
                    None => Before::Absent,
                },
            })
            .collect()
    }

    /// Every diff as text, for the dialogs of `rpc` clients.
    pub fn diffs(&self) -> String {
        self.files.iter().map(File::diff).collect::<Vec<_>>().join("\n")
    }

    /// Writes every file, once the user approved: all of them, or none.
    pub fn write(&self) -> SaveOutcome {
        let changed: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|file| !file.holds(file.before.as_ref()))
            .map(|file| file.path.clone())
            .collect();
        if !changed.is_empty() {
            return SaveOutcome::Changed { files: changed };
        }
        for (at, file) in self.files.iter().enumerate() {
            // Again, just before its own write: the ones before it took a moment.
            let written = match file.holds(file.before.as_ref()) {
                true => write_approved(&file.root, &file.path, &file.content).map_err(|e| Some(e.to_string())),
                false => Err(None),
            };
            let Err(failed) = written else { continue };
            let left: Vec<PathBuf> = self.files[..at]
                .iter()
                .rev()
                .filter(|written| !written.put_back())
                .map(|written| written.path.clone())
                .collect();
            return match failed {
                None if left.is_empty() => SaveOutcome::Changed {
                    files: vec![file.path.clone()],
                },
                failed => SaveOutcome::Failed {
                    file: file.path.clone(),
                    reason: failed.unwrap_or_else(|| "it changed meanwhile".into()),
                    left,
                },
            };
        }
        SaveOutcome::Saved {
            files: self.files.iter().map(|file| file.path.clone()).collect(),
        }
    }
}

impl File {
    /// Whether the file has `text` now, or doesn't exist for none. One that can't be read has neither.
    fn holds(&self, text: Option<&String>) -> bool {
        read_file(&self.root, &self.path).is_ok_and(|now| now.as_ref() == text)
    }

    /// Undoes its write: whether it's as it was. One somebody changed since is theirs.
    fn put_back(&self) -> bool {
        self.holds(Some(&self.content))
            && match &self.before {
                Some(before) => write_approved(&self.root, &self.path, before).is_ok(),
                None => remove_entry(&self.root, &self.path, Removable::File).is_ok(),
            }
    }

    fn diff(&self) -> String {
        let path = self.path.display().to_string();
        let old = match self.before {
            Some(_) => path.as_str(),
            None => "/dev/null",
        };
        similar::TextDiff::from_lines(self.before.as_deref().unwrap_or_default(), &self.content)
            .unified_diff()
            .context_radius(CONTEXT_LINES)
            .header(old, &path)
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        agent::ProtectedFacts,
        session::question::{Note, rpc::every_option},
    };

    /// A repository whose session may write everything in it but `closed/`.
    struct Repo {
        _dir: tempfile::TempDir,
        root: PathBuf,
        protected: Protected,
    }

    impl Repo {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(dir.path()).unwrap();
            let root = base.join("repo");
            for folder in ["repo/.piton", "repo/closed", "dotfiles", "home"] {
                std::fs::create_dir_all(base.join(folder)).unwrap();
            }
            std::fs::write(base.join("dotfiles/local.toml"), "a = 1\n").unwrap();
            symlink(base.join("dotfiles/local.toml"), root.join(".piton/config.local.toml")).unwrap();
            std::fs::write(root.join(".piton/config.toml"), "old = 1\n").unwrap();
            std::fs::write(root.join(".gitignore"), "target\n").unwrap();
            let protected = Protected::new(&ProtectedFacts {
                source: &root,
                checkout: &root,
                levels: &[root.join(".piton")],
                agent_dirs: &[],
                fnox_files: &[],
                global: &base.join("global"),
                home: &base.join("home"),
                excluded: &[],
            });
            Self {
                _dir: dir,
                root,
                protected,
            }
        }

        fn plan(&self, files: &[(&str, &str)]) -> Result<Save, String> {
            let files: Vec<Value> = files
                .iter()
                .map(|(path, content)| json!({"path": self.root.join(path), "content": content}))
                .collect();
            let request = json!({"title": "Save this setup?", "asker": {"kind": "extension"}, "files": files});
            let closed = self.root.join("closed");
            Save::plan(serde_json::from_value(request).unwrap(), &self.protected, |path| {
                !path.starts_with(&closed)
            })
        }

        fn read(&self, path: &str) -> Option<String> {
            std::fs::read_to_string(self.root.join(path)).ok()
        }
    }

    const CONFIG: (&str, &str) = (".piton/config.toml", "new = 1\n");
    const IGNORE: (&str, &str) = (".gitignore", "target\n/.piton/.local\n");
    const WORKFLOW: (&str, &str) = (".github/workflows/intake.yml", "on: pull_request\n");

    #[test]
    fn writes_protected_files_and_others_at_once() {
        let repo = Repo::new();
        let save = repo.plan(&[CONFIG, IGNORE, WORKFLOW]).unwrap();
        let files = [CONFIG, IGNORE, WORKFLOW]
            .map(|(path, _)| repo.root.join(path))
            .to_vec();
        assert_eq!(save.write(), SaveOutcome::Saved { files });
        for (path, content) in [CONFIG, IGNORE, WORKFLOW] {
            assert_eq!(repo.read(path).as_deref(), Some(content));
        }
        assert!(
            repo.plan(&[CONFIG, IGNORE, WORKFLOW]).unwrap().is_empty(),
            "nothing to ask"
        );
    }

    /// What it asks: each file with what it controls, at its real path, and its whole diff. One that has its content
    /// already isn't there.
    #[test]
    fn asks_once_with_every_diff() {
        let repo = Repo::new();
        let save = repo
            .plan(&[
                (".gitignore", "target\n"),
                (".piton/config.local.toml", "a = 2\n"),
                WORKFLOW,
            ])
            .unwrap();
        let question = save.question();
        let Some(Subject::Changes { files }) = &question.subject else {
            panic!("{question:?}")
        };
        let target = repo.root.parent().unwrap().join("dotfiles/local.toml");
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, target.display().to_string(), "where it's written");
        assert_eq!(files[0].notes, [Note::warning("This file can loosen the sandbox.")]);
        assert_eq!((files[1].language.as_deref(), files[1].notes.len()), (Some("yaml"), 0));
        assert_eq!(every_option(&question).len(), 2, "save, or deny");
        let text = save.diffs();
        for part in ["-a = 1\n+a = 2\n", "--- /dev/null\n", "+on: pull_request\n"] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert_eq!(save.changes().len(), 2);
        assert!(matches!(save.write(), SaveOutcome::Saved { .. }));
        assert_eq!(std::fs::read_to_string(target).unwrap(), "a = 2\n");
        let link = repo.root.join(".piton/config.local.toml");
        assert!(
            link.symlink_metadata().unwrap().file_type().is_symlink(),
            "the link stays"
        );
    }

    #[test]
    fn refuses_what_the_session_may_not_ask_for() {
        let repo = Repo::new();
        std::fs::write(repo.root.join("binary"), [0xff, 0xfe]).unwrap();
        symlink(repo.root.join("nowhere"), repo.root.join("dangling")).unwrap();
        for (files, why) in [
            (vec![], "no files"),
            (vec![CONFIG, ("../outside", "x")], "neither"),
            (vec![CONFIG, ("closed/x", "x")], "neither"),
            (vec![IGNORE, ("./.gitignore", "x")], "twice"),
            (vec![("new", "x"), ("NEW", "x")], "twice"),
            (vec![("closed/..", "x")], "neither"),
            (vec![(".github", "x"), ("binary", "x")], "can't read"),
            (vec![("dangling", "x")], "can't read"),
            (vec![(".piton", "x")], "can't read"),
        ] {
            let refused = repo.plan(&files).unwrap_err();
            assert!(refused.contains(why), "{files:?}: {refused}");
        }
        let plan = |title: &str, path: PathBuf| {
            let request = SaveRequest {
                title: title.into(),
                asker: Asker::Extension { reason: None },
                files: vec![NewContent {
                    path,
                    content: String::new(),
                }],
            };
            Save::plan(request, &repo.protected, |_| true)
        };
        assert_eq!(plan("Save?\n\n ", repo.root.join("x")).unwrap().title, "Save?");
        assert!(plan("Save?", "x".into()).is_err(), "not absolute");
        for title in ["", "Save?\nIt's fine.", &"Save ".repeat(50)] {
            assert!(plan(title, repo.root.join("x")).is_err(), "{title}");
        }
    }

    /// A file changed, created, or removed while the user decided: nothing is written.
    #[test]
    fn writes_nothing_once_a_file_changed() {
        for change in [
            (|root| std::fs::write(root.join(".gitignore"), "theirs\n").unwrap()) as fn(&Path),
            |root| std::fs::remove_file(root.join(".gitignore")).unwrap(),
            |root| {
                std::fs::remove_file(root.join(".gitignore")).unwrap();
                symlink("/etc/hosts", root.join(".gitignore")).unwrap();
            },
        ] {
            let repo = Repo::new();
            let save = repo.plan(&[CONFIG, IGNORE]).unwrap();
            change(&repo.root);
            let files = vec![repo.root.join(".gitignore")];
            assert_eq!(save.write(), SaveOutcome::Changed { files });
            assert_eq!(repo.read(".piton/config.toml").as_deref(), Some("old = 1\n"));
        }
        let repo = Repo::new();
        let save = repo.plan(&[CONFIG, ("new", "x")]).unwrap();
        std::fs::write(repo.root.join("new"), "theirs").unwrap();
        assert!(matches!(save.write(), SaveOutcome::Changed { .. }), "somebody made it");
        assert_eq!(repo.read("new").as_deref(), Some("theirs"));
    }

    #[test]
    fn puts_the_written_files_back_when_one_fails() {
        let repo = Repo::new();
        let config = repo.root.join(".piton/config.toml");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        let shut = repo.root.join("shut");
        std::fs::create_dir(&shut).unwrap();
        let save = repo.plan(&[CONFIG, WORKFLOW, ("shut/x", "x"), IGNORE]).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o500)).unwrap();
        let outcome = save.write();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
        let SaveOutcome::Failed { file, left, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!((file, left), (shut.join("x"), vec![]));
        assert_eq!(repo.read(".piton/config.toml").as_deref(), Some("old = 1\n"));
        assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!repo.root.join(".github").exists(), "with the folders it made");
        assert_eq!(repo.read(".gitignore").as_deref(), Some("target\n"));
    }

    /// Somebody changed a file right after it was written: theirs stays.
    #[test]
    fn never_puts_back_over_somebody_elses_change() {
        let repo = Repo::new();
        let save = repo.plan(&[CONFIG]).unwrap();
        assert!(matches!(save.write(), SaveOutcome::Saved { .. }));
        std::fs::write(repo.root.join(CONFIG.0), "theirs\n").unwrap();
        assert!(!save.files[0].put_back());
        assert_eq!(repo.read(CONFIG.0).as_deref(), Some("theirs\n"));
    }

    #[test]
    fn outcomes_on_the_wire() {
        let line = |outcome| serde_json::to_value(SaveResponse::Save(outcome)).unwrap();
        assert_eq!(
            line(SaveOutcome::Saved {
                files: vec!["/w/a".into()]
            }),
            json!({"type": "save", "outcome": "saved", "files": ["/w/a"]})
        );
        assert_eq!(
            line(SaveOutcome::Denied { reason: None }),
            json!({"type": "save", "outcome": "denied"})
        );
        assert_eq!(
            line(SaveOutcome::Failed {
                file: "/w/b".into(),
                reason: "full".into(),
                left: vec![]
            }),
            json!({"type": "save", "outcome": "failed", "file": "/w/b", "reason": "full", "left": []})
        );
    }
}
