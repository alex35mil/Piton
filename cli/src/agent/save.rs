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
    write::{Removable, can_put, controls_notes, private_file, read_file, remove_entry, write_approved},
};
use crate::{
    code::CONTEXT_LINES,
    daemon::Daemon,
    project::private_files::{Exposure, Over, PrivateFile, RuleAdded, WriteFailed, is_gits_own, is_ignore_file, split},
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
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct Save {
    pub title: String,
    asker: Asker,
    files: Vec<File>,
}

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
struct File {
    /// The folder it's read and written from, following no symlink below it.
    root: PathBuf,
    /// Where it really is.
    path: PathBuf,
    controls: Controls,
    /// Set for one Git must never pick up.
    private: Option<PrivateFile>,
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
            let around = |one: &PathBuf| one.starts_with(folded(&path)) || folded(&path).starts_with(one);
            if seen.iter().any(around) {
                return Err(format!("{} can't be a file and a folder in one save", asked.display()));
            }
            seen.push(folded(&path));
            let private = private_file(protected, &asked, &path)?;
            let before = read_file(&root, &path).map_err(|e| format!("can't read {}: {e}", asked.display()))?;
            if before.as_ref() != Some(&content) {
                files.push(File {
                    root,
                    path,
                    controls,
                    private,
                    before,
                    content,
                });
            }
        }
        // What decides about a private file never changes in the same save, except by rules that only hide more.
        if files.iter().any(|file| file.private.is_some()) {
            for file in &files {
                let decides = file.private.is_none() && is_ignore_file(&file.path);
                let top = file.path == protected.checkout.join(".gitignore");
                if decides && !(top && only_hides_more(file.before.as_deref().unwrap_or_default(), &file.content)) {
                    return Err(format!(
                        "save {} first, by itself, and then the files Git must not pick up: in one save, only new lines at the end \
                         of the checkout's own .gitignore that hide more can come with them",
                        file.path.display()
                    ));
                }
                if is_gits_own(&protected.checkout, &file.path).map_err(|e| e.to_string())? {
                    return Err(format!(
                        "{} is one of Git's own files: save it first, by itself, and then the files Git must not pick up",
                        file.path.display()
                    ));
                }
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

    /// Writes every file, once the user approved: all of them, or none. With the rule that was added so that Git ignores
    /// the user's local settings, also when a file after it failed.
    ///
    /// Whatever can refuse it is looked at before the first change. The rules a private file is checked with stay: a save that could show one
    /// is refused in [`Save::plan`].
    pub fn write(&self) -> (SaveOutcome, Option<RuleAdded>) {
        let mut added = None;
        (self.write_all(&mut added, &mut |_| {}), added)
    }

    /// `meanwhile` runs right before each file's own write, with its path: what tests change there is what anyone could.
    fn write_all(&self, added: &mut Option<RuleAdded>, meanwhile: &mut dyn FnMut(&Path)) -> SaveOutcome {
        let changed: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|file| !file.holds(file.before.as_ref()))
            .map(|file| file.path.clone())
            .collect();
        if !changed.is_empty() {
            return SaveOutcome::Changed { files: changed };
        }
        let (private, others): (Vec<&File>, Vec<&File>) = self.files.iter().partition(|file| file.private.is_some());
        // All are checked before the first rule is added: a refused save changes nothing, Git's exclude file included.
        let mut lacking = Vec::new();
        for (file, checked) in private.iter().filter_map(|file| Some((file, file.private.as_ref()?))) {
            match checked.needs_rule() {
                Ok(false) => {}
                Ok(true) => lacking.push((file, checked)),
                Err(e) => {
                    let rules = others.iter().find(|file| is_ignore_file(&file.path));
                    let reason = match (&e, rules) {
                        (Exposure::NotIgnored { .. } | Exposure::BroughtBack { .. }, Some(rules)) => format!(
                            "{e}. A rule in this save doesn't count yet: save {} first, by itself, and then this file",
                            rules.path.display()
                        ),
                        _ => e.to_string(),
                    };
                    return SaveOutcome::Failed {
                        file: file.path.clone(),
                        reason,
                        left: Vec::new(),
                    };
                }
            }
        }
        for file in &self.files {
            if let Err(e) = can_put(&file.path) {
                return SaveOutcome::Failed {
                    file: file.path.clone(),
                    reason: e.to_string(),
                    left: Vec::new(),
                };
            }
        }
        for (file, checked) in lacking {
            let (rule, prepared) = split(checked.prepare());
            *added = added.take().or(rule);
            if let Err(e) = prepared {
                return SaveOutcome::Failed {
                    file: file.path.clone(),
                    reason: e.to_string(),
                    left: Vec::new(),
                };
            }
        }
        let order: Vec<&File> = others.into_iter().chain(private).collect();
        for (at, file) in order.iter().enumerate() {
            // Again, just before its own write: the ones before it took a moment.
            let written = match file.holds(file.before.as_ref()) {
                true => {
                    meanwhile(&file.path);
                    let (rule, written) = split(file.put(&file.content, file.before.as_deref()));
                    *added = added.take().or(rule);
                    written.map_err(|e| match e {
                        WriteFailed::Edited { .. } => None,
                        e @ (WriteFailed::Exposed(_) | WriteFailed::Io(_) | WriteFailed::AfterRule { .. }) => {
                            Some(e.to_string())
                        }
                    })
                }
                false => Err(None),
            };
            let Err(failed) = written else { continue };
            let left: Vec<PathBuf> = order[..at]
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

/// Whether an ignore file that held `before` hides all it did, and maybe more, with `after`: lines added at its end, none of
/// which brings anything back. A byte order mark is refused: Git skips one, so a `!` could follow it.
fn only_hides_more(before: &str, after: &str) -> bool {
    let Some(added) = after.strip_prefix(before) else {
        return false;
    };
    let on_its_own_line = before.is_empty() || before.ends_with('\n') || added.starts_with('\n');
    on_its_own_line && !added.contains('\u{feff}') && !added.lines().any(|line| line.starts_with('!'))
}

impl File {
    /// Whether the file has `text` now, or doesn't exist for none. One that can't be read has neither.
    fn holds(&self, text: Option<&String>) -> bool {
        read_file(&self.root, &self.path).is_ok_and(|now| now.as_ref() == text)
    }

    /// Gives it `content`, over what it has.
    fn put(&self, content: &str, over: Option<&str>) -> Result<Option<RuleAdded>, WriteFailed> {
        let private = self.private.as_ref();
        write_approved(&self.root, &self.path, private, content, Over::Exactly(over))
    }

    /// Undoes its write: whether it's as it was. One somebody changed since is theirs.
    fn put_back(&self) -> bool {
        self.holds(Some(&self.content))
            && match &self.before {
                Some(before) => self.put(before, Some(&self.content)).is_ok(),
                None => remove_entry(&self.root, &self.path, Removable::File).is_ok(),
            }
    }

    fn diff(&self) -> String {
        diff(&self.path, self.before.as_deref(), &self.content)
    }
}

/// The change of the file at `path` as text, for a client that only answers and never writes.
pub fn diff(path: &Path, before: Option<&str>, content: &str) -> String {
    let path = path.display().to_string();
    let old = match before {
        Some(_) => path.as_str(),
        None => "/dev/null",
    };
    similar::TextDiff::from_lines(before.unwrap_or_default(), content)
        .unified_diff()
        .context_radius(CONTEXT_LINES)
        .header(old, &path)
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use serde_json::{Value, json};

    use super::*;
    use crate::{
        agent::ProtectedFacts,
        project::private_files::tests::{Meanwhile, everything},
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
        assert_eq!(save.write().0, SaveOutcome::Saved { files });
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
        assert!(matches!(save.write().0, SaveOutcome::Saved { .. }));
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
            assert_eq!(save.write().0, SaveOutcome::Changed { files });
            assert_eq!(repo.read(".piton/config.toml").as_deref(), Some("old = 1\n"));
        }
        let repo = Repo::new();
        let save = repo.plan(&[CONFIG, ("new", "x")]).unwrap();
        std::fs::write(repo.root.join("new"), "theirs").unwrap();
        assert!(
            matches!(save.write().0, SaveOutcome::Changed { .. }),
            "somebody made it"
        );
        assert_eq!(repo.read("new").as_deref(), Some("theirs"));
    }

    /// A file that's locked, as in Finder, as long as this lives.
    struct Locked(PathBuf);

    impl Locked {
        fn new(file: &Path) -> Self {
            Self::flag(file, "uchg");
            Self(file.to_path_buf())
        }

        fn flag(file: &Path, flag: &str) {
            let done = std::process::Command::new("chflags").arg(flag).arg(file).status();
            assert!(done.is_ok_and(|status| status.success()));
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            Self::flag(&self.0, "nouchg");
        }
    }

    /// Writes it, with `stuck` locked only once its own write is next: everything was fine when the save looked.
    fn stuck_at(save: &Save, stuck: &Path) -> SaveOutcome {
        let mut locked = None;
        save.write_all(&mut None, &mut |path| {
            if path == stuck {
                locked = Some(Locked::new(stuck));
            }
        })
    }

    #[test]
    fn puts_the_written_files_back_when_one_fails() {
        let repo = Repo::new();
        let config = repo.root.join(".piton/config.toml");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        let stuck = repo.root.join("stuck");
        std::fs::write(&stuck, "theirs").unwrap();
        let save = repo.plan(&[CONFIG, WORKFLOW, ("stuck", "x"), IGNORE]).unwrap();
        let outcome = stuck_at(&save, &stuck);
        let SaveOutcome::Failed { file, left, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!((file, left), (stuck, vec![]));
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
        assert!(matches!(save.write().0, SaveOutcome::Saved { .. }));
        std::fs::write(repo.root.join(CONFIG.0), "theirs\n").unwrap();
        assert!(!save.files[0].put_back());
        assert_eq!(repo.read(CONFIG.0).as_deref(), Some("theirs\n"));
    }

    /// A repository with Git, whose settings are its own file.
    fn with_git() -> Repo {
        let repo = Repo::new();
        std::fs::remove_file(repo.root.join(".piton/config.local.toml")).unwrap();
        git(&repo, &["init", "-q"]);
        repo
    }

    fn git(repo: &Repo, args: &[&str]) -> String {
        run_git(&repo.root, args)
    }

    fn run_git(at: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(at)
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    const SETTINGS: (&str, &str) = (".piton/config.local.toml", "a = 2\n");
    const PLAN: (&str, &str) = (".piton/.local/work/P-1/plan.md", "a plan\n");

    /// An ignore file comes with a private one only when it can't show it: new lines at the end of the top one.
    #[test]
    fn a_private_file_is_saved_with_no_rules_that_could_show_it() {
        let rules = "/.piton/.local\n/.piton/*.local.*\n";
        let more = format!("{rules}/more\n");
        for (file, content, safe) in [
            (".gitignore", more.as_str(), true),
            (".gitignore", &format!("{rules}!/.piton/*.local.*\n"), false),
            (".gitignore", &format!("{rules}/more\n!/.piton/*.local.*\n"), false),
            (".gitignore", &format!("/more\n{rules}"), false),
            (".gitignore", "/.piton/.local\n", false),
            (".piton/.gitignore", "/more\n", false),
            ("apps/.gitignore", "/more\n", false),
        ] {
            for private in [SETTINGS, PLAN] {
                for swapped in [false, true] {
                    let repo = with_git();
                    std::fs::write(repo.root.join(".gitignore"), rules).unwrap();
                    let mut files = [private, (file, content)];
                    if swapped {
                        files.reverse();
                    }
                    match repo.plan(&files) {
                        Ok(save) => {
                            assert!(safe, "{file}: {content}");
                            assert!(matches!(save.write().0, SaveOutcome::Saved { .. }));
                            assert_eq!(repo.read(private.0).as_deref(), Some(private.1));
                        }
                        Err(refused) => {
                            assert!(
                                !safe && refused.contains(".gitignore first, by itself"),
                                "{file}: {refused}"
                            );
                            assert_eq!(repo.read(private.0), None);
                            assert_eq!(repo.read(".gitignore").as_deref(), Some(rules));
                        }
                    }
                    git(&repo, &["add", "-A"]);
                    assert!(!git(&repo, &["ls-files"]).contains("local"));
                }
            }
        }
        assert!(only_hides_more("", "/a\n") && only_hides_more("a", "a\nb") && only_hides_more("a\n", "a\n"));
        for (before, after) in [("a", "ab"), ("", "\u{feff}!a"), ("a\n", "a\n\n!b"), ("", "!a")] {
            assert!(!only_hides_more(before, after), "{after:?}");
        }
    }

    /// What a private file held before never comes into Git's reach either: putting one back goes the way it was written.
    #[test]
    fn what_a_private_file_held_stays_out_of_git_too() {
        let old = "an old secret\n";
        let object = |repo: &Repo, text: &str| {
            std::fs::write(repo.root.join("../text"), text).unwrap();
            let hash = git(repo, &["hash-object", "../text"]);
            let there = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo.root)
                .args(["cat-file", "-e", hash.trim()])
                .output();
            there.unwrap().status.success()
        };
        // Somebody stages everything there is, all the time.
        let staging = |repo: &Repo, during: &dyn Fn()| {
            let _beside = Meanwhile::runs("git add -A", &repo.root, repo.root.join("../stop"));
            during();
        };
        let rules = "/.piton/.local\n/.piton/config.local.toml\n/.piton/mcp.local.json\n";
        // The first is written, the second can't be: the first is put back.
        let repo = with_git();
        std::fs::write(repo.root.join(".gitignore"), rules).unwrap();
        std::fs::write(repo.root.join(SETTINGS.0), old).unwrap();
        let stuck = repo.root.join(".piton/.local/stuck");
        std::fs::create_dir_all(stuck.parent().unwrap()).unwrap();
        std::fs::write(&stuck, "theirs").unwrap();
        let save = repo.plan(&[SETTINGS, (".piton/.local/stuck", "x")]).unwrap();
        staging(&repo, &|| {
            let outcome = stuck_at(&save, &stuck);
            assert!(
                matches!(&outcome, SaveOutcome::Failed { left, .. } if left.is_empty()),
                "{outcome:?}"
            );
        });
        assert_eq!(repo.read(SETTINGS.0).as_deref(), Some(old));
        assert!(!object(&repo, old) && !object(&repo, SETTINGS.1));
    }

    /// The agent changes the folder right after the save was allowed: what's asked about is never another file.
    #[test]
    fn a_folder_swapped_while_planning_refuses() {
        let repo = with_git();
        let folder = repo.root.join("notes");
        std::fs::create_dir(&folder).unwrap();
        let request = SaveRequest {
            title: "Save?".into(),
            asker: Asker::Extension { reason: None },
            files: vec![NewContent {
                path: folder.join("config.local.toml"),
                content: "a = 1\n".into(),
            }],
        };
        let swap = |_: &Path| {
            std::fs::remove_dir(&folder).unwrap();
            symlink(repo.root.join(".piton"), &folder).unwrap();
            true
        };
        assert!(Save::plan(request, &repo.protected, swap).is_err());
        assert_eq!(repo.read(SETTINGS.0), None);
    }

    /// What project setup saves, in one go: shared and personal settings, and the work files' rule at the end of a
    /// `.gitignore` that may not end in a line break, or not be there.
    #[test]
    fn a_setup_is_saved_in_one_go() {
        for before in [Some("target"), Some("target\n"), Some(""), None] {
            let repo = with_git();
            match before {
                Some(text) => std::fs::write(repo.root.join(".gitignore"), text).unwrap(),
                None => std::fs::remove_file(repo.root.join(".gitignore")).unwrap(),
            }
            let text = before.unwrap_or_default();
            let gap = if text.is_empty() || text.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            let after = format!("{text}{gap}/.piton/.local\n");
            let (outcome, added) = repo.plan(&[CONFIG, SETTINGS, (".gitignore", &after)]).unwrap().write();
            assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{before:?}: {outcome:?}");
            assert!(added.is_some());
            assert_eq!(repo.read(".gitignore"), Some(after));
            assert_eq!(repo.read(SETTINGS.0).as_deref(), Some(SETTINGS.1));
        }
    }

    /// The same in a worktree that lies in its bare repository: what's in the checkout isn't Git's own there.
    #[test]
    fn a_setup_is_saved_in_a_worktree_in_its_bare_repository() {
        let repo = with_git();
        let base = repo.root.parent().unwrap();
        run_git(&repo.root, &["config", "user.email", "t@t"]);
        run_git(&repo.root, &["config", "user.name", "t"]);
        run_git(&repo.root, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let bare = base.join("project.git");
        run_git(base, &["clone", "-q", "--bare", "repo", "project.git"]);
        run_git(&bare, &["worktree", "add", "-q", "-b", "work", "main"]);
        let root = bare.join("main");
        std::fs::create_dir(root.join(".piton")).unwrap();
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
        let plan = |files: &[(&str, &str)]| {
            let files = files.iter().map(|(path, content)| NewContent {
                path: root.join(path),
                content: content.to_string(),
            });
            let request = SaveRequest {
                title: "Save this setup?".into(),
                asker: Asker::Extension { reason: None },
                files: files.collect(),
            };
            Save::plan(request, &protected, |_| true)
        };
        let (outcome, added) = plan(&[CONFIG, SETTINGS, IGNORE]).unwrap().write();
        assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{outcome:?}");
        assert_eq!(added.map(|added| added.file), Some(bare.join("info/exclude")));
        run_git(&root, &["add", "-A"]);
        assert_eq!(run_git(&root, &["ls-files"]), ".gitignore\n.piton/config.toml\n");
        // What is Git's own stays so.
        let refused = plan(&[SETTINGS, ("../info/exclude", "x\n")]);
        assert!(refused.is_err());
        // Settings of another worktree there that are a link to a file in this one.
        run_git(&bare, &["worktree", "add", "-q", "-b", "other", "topic"]);
        let topic = bare.join("topic");
        std::fs::create_dir_all(topic.join(".piton")).unwrap();
        std::fs::write(root.join("mine.toml"), "a = 1\n").unwrap();
        std::fs::write(bare.join("info/exclude"), "/mine.toml\n").unwrap();
        symlink(root.join("mine.toml"), topic.join(SETTINGS.0)).unwrap();
        let protected = Protected::new(&ProtectedFacts {
            source: &topic,
            checkout: &topic,
            levels: &[topic.join(".piton")],
            agent_dirs: &[],
            fnox_files: &[],
            global: &base.join("global"),
            home: &base.join("home"),
            excluded: &[],
        });
        let request = SaveRequest {
            title: "Save?".into(),
            asker: Asker::Extension { reason: None },
            files: vec![NewContent {
                path: topic.join(SETTINGS.0),
                content: SETTINGS.1.into(),
            }],
        };
        let (outcome, _) = Save::plan(request, &protected, |_| true).unwrap().write();
        assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{outcome:?}");
        assert_eq!(std::fs::read_to_string(root.join("mine.toml")).unwrap(), SETTINGS.1);
        run_git(&root, &["add", "-A"]);
        assert!(!run_git(&root, &["ls-files"]).contains("mine"));
    }

    /// An ignore file that's one of the local settings, by a link, isn't written.
    #[test]
    fn settings_that_are_an_ignore_file_are_refused() {
        let repo = with_git();
        std::fs::write(repo.root.join(".piton/.gitignore"), "x\n").unwrap();
        symlink(repo.root.join(".piton/.gitignore"), repo.root.join(".piton/x.local.md")).unwrap();
        for path in [".piton/.gitignore", ".piton/x.local.md"] {
            let refused = repo.plan(&[(path, "y\n")]).unwrap_err();
            assert!(refused.contains("decides what Git ignores"), "{refused}");
        }
    }

    /// An ignore file among the work files counts as soon as a rule brings its folder back: it's never saved there.
    #[test]
    fn an_ignore_file_among_the_work_files_is_refused() {
        let repo = with_git();
        let work = repo.root.join(".piton/.local/work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(repo.root.join(".gitignore"), "/.piton/.local/*\n!/.piton/.local/work\n").unwrap();
        std::fs::write(work.join(".gitignore"), ".gitignore\nplan.md\n").unwrap();
        std::fs::write(work.join("plan.md"), "old").unwrap();
        let plan = (".piton/.local/work/plan.md", "new");
        let shows = (".piton/.local/work/.gitignore", "!plan.md\n");
        for files in [&[plan, shows][..], &[shows, plan], &[shows]] {
            let refused = repo.plan(files).unwrap_err();
            assert!(
                refused.contains("work/.gitignore decides what Git ignores"),
                "{refused}"
            );
        }
        git(&repo, &["add", "-A"]);
        assert!(!git(&repo, &["ls-files"]).contains("local"));
        assert_eq!(repo.read(plan.0).as_deref(), Some("old"));
    }

    /// A refused save leaves Git's exclude file as it was too, whatever comes first.
    #[test]
    fn a_refused_save_adds_no_rule() {
        let rule = (".gitignore", "target\n/.piton/.local\n");
        for files in [[SETTINGS, PLAN, rule], [PLAN, SETTINGS, rule], [rule, SETTINGS, PLAN]] {
            let repo = with_git();
            let before = repo.read(".git/info/exclude");
            let (outcome, added) = repo.plan(&files).unwrap().write();
            assert!(matches!(outcome, SaveOutcome::Failed { .. }), "{outcome:?}");
            assert_eq!((added, repo.read(".git/info/exclude")), (None, before));
            assert_eq!((repo.read(SETTINGS.0), repo.read(PLAN.0)), (None, None));
        }
    }

    /// Each way a save is refused once it's approved: every file is as before, Git's exclude file too. The settings have no
    /// rule yet, so it would be the first change.
    #[test]
    fn a_refused_save_changes_nothing() {
        type Before = fn(&Repo);
        const SHARED: (&str, &str) = ("notes.txt", "x\n");
        const MCP: (&str, &str) = (".piton/mcp.local.json", "{}");
        type Refusal<'a> = (&'a str, &'a [(&'a str, &'a str)], Before, Before);
        /// The local settings lead into a dotfiles repository, as when the session started.
        fn linked(repo: &Repo) -> PathBuf {
            let dotfiles = repo.root.parent().unwrap().join("dotfiles");
            symlink(dotfiles.join("local.toml"), repo.root.join(SETTINGS.0)).unwrap();
            run_git(&dotfiles, &["init", "-q"]);
            dotfiles
        }
        let refusals: [Refusal; 9] = [
            (
                "a work file without its rule",
                &[SHARED, SETTINGS, PLAN],
                |_| {},
                |_| {},
            ),
            (
                "linked settings that are in Git",
                &[SHARED, MCP, SETTINGS],
                |repo| {
                    let dotfiles = linked(repo);
                    run_git(&dotfiles, &["add", "local.toml"]);
                },
                |_| {},
            ),
            (
                "linked settings nothing ignores",
                &[MCP, SHARED, SETTINGS],
                |repo| drop(linked(repo)),
                |_| {},
            ),
            (
                "a repository around that has files of the project",
                &[SHARED, SETTINGS],
                |repo| {
                    let base = repo.root.parent().unwrap();
                    std::fs::rename(repo.root.join(".git"), base.join("git")).unwrap();
                    run_git(base, &["init", "-q"]);
                    run_git(base, &["add", "repo"]);
                    std::fs::rename(base.join("git"), repo.root.join(".git")).unwrap();
                },
                |_| {},
            ),
            (
                "settings that are staged",
                &[SHARED, MCP, SETTINGS],
                |repo| {
                    std::fs::write(repo.root.join(SETTINGS.0), "old").unwrap();
                    git(repo, &["add", "-f", SETTINGS.0]);
                },
                |_| {},
            ),
            (
                "a rule that brings them back",
                &[SHARED, SETTINGS],
                |repo| std::fs::write(repo.root.join(".gitignore"), "!*.local.*\n").unwrap(),
                |_| {},
            ),
            (
                "a file somebody changed meanwhile",
                &[SETTINGS, SHARED],
                |_| {},
                |repo| std::fs::write(repo.root.join(SHARED.0), "theirs").unwrap(),
            ),
            (
                "a folder that can't be written",
                &[SETTINGS, ("shut/x", "x")],
                |repo| std::fs::create_dir(repo.root.join("shut")).unwrap(),
                |repo| {
                    let shut = repo.root.join("shut");
                    std::fs::set_permissions(shut, std::fs::Permissions::from_mode(0o500)).unwrap();
                },
            ),
            (
                "an exclude file that's a link",
                &[SHARED, SETTINGS],
                |repo| {
                    let exclude = repo.root.join(".git/info/exclude");
                    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
                    let _ = std::fs::remove_file(&exclude);
                    symlink(repo.root.join("../dotfiles/local.toml"), exclude).unwrap();
                },
                |_| {},
            ),
        ];
        for (what, files, prepare, meanwhile) in refusals {
            let repo = with_git();
            prepare(&repo);
            let save = repo.plan(files).unwrap_or_else(|e| panic!("{what}: {e}"));
            meanwhile(&repo);
            let base = repo.root.parent().unwrap();
            let before = everything(base);
            let (outcome, added) = save.write();
            assert!(
                matches!(&outcome, SaveOutcome::Failed { left, .. } if left.is_empty())
                    || matches!(outcome, SaveOutcome::Changed { .. }),
                "{what}: {outcome:?}"
            );
            assert_eq!(added, None, "{what}");
            assert_eq!(everything(base), before, "{what}");
        }
        // A file that's locked already.
        let repo = with_git();
        std::fs::write(repo.root.join(SHARED.0), "theirs").unwrap();
        let save = repo.plan(&[SETTINGS, SHARED]).unwrap();
        let before = everything(&repo.root);
        let locked = Locked::new(&repo.root.join(SHARED.0));
        let (outcome, added) = save.write();
        drop(locked);
        assert!(
            matches!(&outcome, SaveOutcome::Failed { reason, .. } if reason.contains("is locked")),
            "{outcome:?}"
        );
        assert_eq!((added, everything(&repo.root)), (None, before));
        // Refused before anyone is asked.
        let repo = with_git();
        let before = everything(&repo.root);
        for files in [
            &[SETTINGS, (".gitignore", "!*.local.*\n")][..],
            &[SETTINGS, (".git/info/exclude", "x\n")],
            &[SETTINGS, ("a", "x"), ("a/b", "x")],
            &[SETTINGS, (".piton/.local/.gitignore", "x\n")],
        ] {
            assert!(repo.plan(files).is_err(), "{files:?}");
            assert_eq!(everything(&repo.root), before);
        }
    }

    /// A project kept among the work files, and Git's own rules in the same save.
    #[test]
    fn what_is_below_the_work_files_is_one() {
        let repo = with_git();
        let nested = (".piton/.local/work/P-1/scratch/b/.piton/config.toml", "a = 1\n");
        let (outcome, _) = repo.plan(&[nested]).unwrap().write();
        assert!(matches!(outcome, SaveOutcome::Failed { .. }), "{outcome:?}");
        assert_eq!(repo.read(nested.0), None);
        let refused = repo.plan(&[SETTINGS, (".git/info/exclude", "!*.toml\n")]).unwrap_err();
        assert!(
            refused.contains(".git/info/exclude is one of Git's own files: save it first"),
            "{refused}"
        );
    }

    /// Settings get the rule they need, and the user is told; a work file only says which is missing.
    #[test]
    fn a_missing_rule_is_added_for_settings_only() {
        let repo = with_git();
        let (outcome, added) = repo.plan(&[PLAN]).unwrap().write();
        assert!(
            matches!(&outcome, SaveOutcome::Failed { reason, .. } if reason.contains("/.piton/.local")),
            "{outcome:?}"
        );
        assert_eq!((repo.read(PLAN.0), added), (None, None));
        let (outcome, added) = repo.plan(&[SETTINGS]).unwrap().write();
        assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{outcome:?}");
        assert_eq!(added.map(|added| added.file), Some(repo.root.join(".git/info/exclude")));
        // Its rule has to be there first, as setup's is.
        let rule = (".gitignore", "target\n/.piton/.local\n");
        let (outcome, _) = repo.plan(&[PLAN, rule]).unwrap().write();
        assert!(
            matches!(&outcome, SaveOutcome::Failed { reason, .. } if reason.contains(".gitignore first, by itself")),
            "{outcome:?}"
        );
        assert_eq!(
            repo.read(".gitignore").as_deref(),
            Some("target\n"),
            "nothing is written"
        );
        for files in [&[rule][..], &[PLAN]] {
            let (outcome, _) = repo.plan(files).unwrap().write();
            assert!(matches!(outcome, SaveOutcome::Saved { .. }), "{outcome:?}");
        }
        git(&repo, &["add", "-A"]);
        assert!(!git(&repo, &["ls-files"]).contains("local"));
    }

    /// A linked file is private by its link, also when it's asked for where it really is.
    #[test]
    fn a_linked_file_keeps_its_name() {
        let repo = Repo::new();
        let dotfiles = repo.root.parent().unwrap().join("dotfiles");
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&dotfiles)
            .args(["init", "-q"])
            .status();
        assert!(done.unwrap().success());
        for path in [SETTINGS.0, "../dotfiles/local.toml"] {
            let save = repo.plan(&[(path, "a = 2\n")]).unwrap();
            assert!(save.files[0].private.is_some(), "{path}");
            let (outcome, _) = save.write();
            assert!(matches!(outcome, SaveOutcome::Failed { .. }), "{path}: {outcome:?}");
            assert_eq!(std::fs::read_to_string(dotfiles.join("local.toml")).unwrap(), "a = 1\n");
        }
    }

    /// A folder above the project has its settings through a link: they're private where they really are.
    #[test]
    fn settings_of_a_linked_level_above_are_private() {
        let repo = with_git();
        let base = repo.root.parent().unwrap();
        let settings = base.join("dotfiles/settings");
        std::fs::create_dir(&settings).unwrap();
        let file = settings.join("mcp.local.json");
        std::fs::write(&file, "{}").unwrap();
        for args in [&["init", "-q"][..], &["add", "-A"]] {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(base.join("dotfiles"))
                .args(args)
                .status();
            assert!(done.unwrap().success());
        }
        symlink(&settings, base.join(".piton")).unwrap();
        let protected = Protected::new(&ProtectedFacts {
            source: &repo.root,
            checkout: &repo.root,
            levels: &[repo.root.join(".piton"), base.join(".piton")],
            agent_dirs: &[],
            fnox_files: &[],
            global: &base.join("global"),
            home: &base.join("home"),
            excluded: &[],
        });
        for asked in [file.clone(), base.join(".piton/mcp.local.json")] {
            let request = SaveRequest {
                title: "Save?".into(),
                asker: Asker::Extension { reason: None },
                files: vec![NewContent {
                    path: asked.clone(),
                    content: "{\"a\": 1}".into(),
                }],
            };
            let save = Save::plan(request, &protected, |_| true).unwrap();
            assert!(save.files[0].private.is_some(), "{asked:?}");
            assert!(matches!(save.write().0, SaveOutcome::Failed { .. }), "{asked:?}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        }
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
