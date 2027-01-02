//! Private files: what Piton writes in a project that Git must never pick up, because a commit would publish it. The work
//! files in the source's `.piton/.local/`, and the user's local settings, `.piton/*.local.*`. Everything of Piton's that
//! writes one writes it through [`PrivateFile`], which asks Git first, puts the content where Git can't see it, asks
//! again, and only then gives the file its name. When a check fails or can't tell, nothing is written ([`Exposure`]).
//!
//! - Git itself is asked, so the answer is what it would really stage, by the repository's own rules: the user's global
//!   excludes file doesn't count, since it isn't the repository's.
//! - Nothing is remembered between writes, since the rules can change at any time.
//! - No link is followed on the way.
//! - A missing rule for local settings is added to the repository's own exclude file ([`RuleAdded`]), as project setup
//!   does. The one for `.piton/.local/` is added only when work on an item starts ([`open_work_folder`]); any other write
//!   reports that it's missing.
//! - A file is private for a project ([`For`]): what's in another project's folder is checked too, but nothing is added
//!   to that one's Git.

use std::{
    collections::HashMap,
    ffi::OsStr,
    os::{
        fd::{AsFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

use nix::{
    fcntl::{OFlag, openat, renameat},
    sys::stat::{Mode, fstat, mkdirat},
    unistd::{UnlinkatFlags, unlinkat},
};

use self::trial::{Trial, WayOut};
use super::{
    Relation, SHARED_PATH, git,
    place::{CheckoutPlace, PlaceRefusal},
    validate_relative,
};
use crate::{
    agent::{FileMode, Walk, can_put, read_bytes, read_file, regular_file, shell_word, walk, write_file},
    config::PITON_DIR,
};

/// What keeps local settings out of Git. Project setup adds the same line.
const SETTINGS_RULE: &str = "/.piton/*.local.*";
/// The same for the work files, and for a worker's link to them, which a slash at the end wouldn't cover.
const WORK_FILES_RULE: &str = "/.piton/.local";
/// The folder's name in [`PITON_DIR`].
const LOCAL: &str = ".local";
/// Where Git reads a folder's rules from.
const GIT_IGNORE: &str = ".gitignore";

/// A private file, by its name in its project and where it really is.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct PrivateFile {
    kind: Kind,
    /// The folder its `.piton` is in (canonical).
    base: PathBuf,
    /// `<base>/.piton/…`: the name that makes it private.
    named: PathBuf,
    /// Where its content goes: `named`, or, for settings that are a link, what that leads to.
    target: PathBuf,
}

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
enum Kind {
    /// In `.piton/.local/`.
    WorkFile {
        /// The checkout it's written for: the project's source, or a worker, whose link has to lead here. None for a
        /// project that isn't the one asked for.
        place: Option<Box<CheckoutPlace>>,
        missing_rule: MissingRule,
    },
    /// A worker's `.piton/.local` itself, the link to the source's.
    WorkFilesLink { missing_rule: MissingRule },
    /// `.piton/*.local.*`.
    LocalSettings {
        /// Whether a missing rule may be added: only in the project's own source.
        own: bool,
    },
}

/// What happens when nothing but the rule for work files is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissingRule {
    /// The write is refused, and says which line to add.
    Reported,
    /// It's added: work on an item starts.
    Added,
}

/// A line that Piton adds to a repository's own exclude file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    LocalSettings,
    WorkFiles,
}

impl Rule {
    fn line(self) -> &'static str {
        match self {
            Rule::LocalSettings => SETTINGS_RULE,
            Rule::WorkFiles => WORK_FILES_RULE,
        }
    }

    /// What it keeps out of Git, as the user is told.
    fn about(self) -> &'static str {
        match self {
            Rule::LocalSettings => "your local settings",
            Rule::WorkFiles => "the plans and notes of your work",
        }
    }
}

/// The project a file is written for.
#[derive(Debug, Clone, Copy)]
pub struct For<'a> {
    /// Its source checkout (canonical).
    pub source: &'a Path,
    /// The checkout of the session that asks: the source, or one of its workers.
    pub checkout: &'a Path,
}

/// One write of a private file.
#[derive(Debug, Clone, Copy)]
pub struct Write<'a> {
    pub content: &'a str,
    /// The folder the user's approval holds for: no link is followed from it on. None without one: the project's own.
    pub root: Option<&'a Path>,
    pub over: Over<'a>,
    pub new: NewMode,
}

/// What a write may replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over<'a> {
    Anything,
    /// Only this content, or, for none, no file: somebody's change meanwhile stays.
    Exactly(Option<&'a str>),
}

/// The permissions of a file that wasn't there. One that was keeps its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewMode {
    /// `0644`, as every approved write.
    Readable,
    /// What this process gives new files.
    Umask,
}

/// Why a private file isn't written: Git could pick it up, or nobody can say that it couldn't.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Exposure {
    #[error("the rules of the repository in {} don't ignore {}, so a commit could publish it: {way_out}", repository.display(), path.display())]
    NotIgnored {
        path: PathBuf,
        repository: PathBuf,
        way_out: Box<WayOut>,
    },
    #[error("the bare repository in {} has a folder of the same name as the one {} is in, and doesn't ignore the file there: {way_out}", folder.display(), path.display())]
    NotIgnoredByBare {
        path: PathBuf,
        folder: PathBuf,
        way_out: Box<WayOut>,
    },
    #[error("Git doesn't ignore {}, so a commit could publish it: `{rule}` in {}, line {line}, brings it back; {way_out}", path.display(), file.display())]
    BroughtBack {
        path: PathBuf,
        rule: String,
        file: PathBuf,
        line: String,
        way_out: Box<WayOut>,
    },
    #[error("{} is in Git, so a commit could publish it: {has}", path.display())]
    InGit { path: PathBuf, has: GitHas },
    #[error("{} is a link or has another name on disk, so what's written there could end up elsewhere: make it a folder of its own", path.display())]
    Redirected { path: PathBuf },
    #[error("{} isn't linked to its source's ({}), so what's written there would be lost with the worker: recreate the worker", path.display(), shared.display())]
    NotLinked { path: PathBuf, shared: PathBuf },
    #[error("{} has a Git repository of its own, which could commit it: move that repository elsewhere", path.display())]
    OtherRepository { path: PathBuf },
    #[error("{} decides what Git ignores, so Piton doesn't write it among the work files or as local settings: change it yourself, or remove the settings' link to it", path.display())]
    IgnoreFile { path: PathBuf },
    #[error("{} changed while it was written", path.display())]
    Changed { path: PathBuf },
    #[error("can't add `{}` to {}: {message}; add the line yourself, so that Git ignores {}", rule.line(), file.display(), rule.about())]
    RuleNotAdded { rule: Rule, file: PathBuf, message: String },
    #[error("Git has {}, which isn't on the disk any more, and nobody can tell whether the disk takes it for the same name as {}: commit its deletion, or restore it", other.display(), path.display())]
    PerhapsInGit { path: PathBuf, other: PathBuf },
    #[error("Git has {}, which isn't on the disk, and nobody can tell whether the disk takes it for the same name as {}: {left_out}", other.display(), path.display())]
    PerhapsLeftOut {
        path: PathBuf,
        other: PathBuf,
        left_out: LeftOut,
    },
    #[error("the Git folder in {} isn't one Piton can ask ({message}), and it could pick up files of every project below it: repair it, or move it elsewhere", folder.display())]
    UnknownRepository { folder: PathBuf, message: String },
    #[error("can't tell whether Git ignores {}: {message}", path.display())]
    CantTell { path: PathBuf, message: String },
    #[error(transparent)]
    Place(#[from] PlaceRefusal),
}

/// Where Git has a file. Says how to take it out. A command is whole, as a shell takes it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitHas {
    #[error(
        "take it out with `{command}`, and commit that if it was ever committed. If Git asks for `-f`, that drops only the version that's staged"
    )]
    Index { command: String },
    /// Its removal is staged.
    #[error("its removal is staged and not committed yet, so commit it in {}", folder.display())]
    LastCommit { folder: PathBuf },
    #[error("it's in the last commit of the bare repository in {}, so remove it on the branch that repository's HEAD names, and commit that", folder.display())]
    BareCommit { folder: PathBuf },
}

/// Why a file that Git has isn't in the checkout, on purpose. Says how to bring it back, with the whole command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LeftOut {
    #[error("a sparse checkout leaves it out, so bring it back with `{command}`")]
    Sparse { command: String },
    /// Marked by hand. Ending a sparse checkout would take the mark from every other file too.
    #[error("Git was told to skip it, so bring it back with `{command}`")]
    Skipped { command: String },
}

/// Why a write failed.
#[derive(Debug, thiserror::Error)]
pub enum WriteFailed {
    #[error(transparent)]
    Exposed(#[from] Exposure),
    /// The file isn't what [`Over::Exactly`] says any more.
    #[error("{} was changed meanwhile", path.display())]
    Edited { path: PathBuf },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The line was added, and it failed all the same.
    #[error("{failed}. {added}")]
    AfterRule { added: RuleAdded, failed: Box<WriteFailed> },
}

impl WriteFailed {
    /// The line that was added before it failed, and the failure itself.
    pub fn split(self) -> (Option<RuleAdded>, WriteFailed) {
        match self {
            WriteFailed::AfterRule { added, failed } => (Some(added), *failed),
            failed @ (WriteFailed::Exposed(_) | WriteFailed::Edited { .. } | WriteFailed::Io(_)) => (None, failed),
        }
    }

    pub fn after(self, added: Option<RuleAdded>) -> WriteFailed {
        match added {
            Some(added) => WriteFailed::AfterRule {
                added,
                failed: Box::new(self),
            },
            None => self,
        }
    }
}

/// The line a write added, whatever became of it, and what became of it.
pub fn split(
    written: std::result::Result<Option<RuleAdded>, WriteFailed>,
) -> (Option<RuleAdded>, std::result::Result<(), WriteFailed>) {
    match written {
        Ok(added) => (added, Ok(())),
        Err(failed) => {
            let (added, failed) = failed.split();
            (added, Err(failed))
        }
    }
}

impl From<nix::errno::Errno> for WriteFailed {
    fn from(e: nix::errno::Errno) -> Self {
        WriteFailed::Io(e.into())
    }
}

/// The line that keeps private files out of Git was added, which the user is told: it changes a file in their `.git`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "the user is told"]
pub struct RuleAdded {
    pub rule: Rule,
    /// The repository's exclude file.
    pub file: PathBuf,
}

impl std::fmt::Display for RuleAdded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Added `{}` to {}, so that Git ignores {}.",
            self.rule.line(),
            self.file.display(),
            self.rule.about()
        )
    }
}

type Result<T> = std::result::Result<T, Exposure>;

impl PrivateFile {
    /// The work file `relative` (in `.piton/.local/`) of `place`'s project, for a session in that checkout. It's in the
    /// source, where a worker's link leads too.
    pub fn work_file(place: &CheckoutPlace, relative: &str) -> Result<Self> {
        let named = place.source().join(SHARED_PATH).join(relative);
        validate_relative(relative).map_err(|reason| Exposure::CantTell {
            path: named.clone(),
            message: format!("the name {reason}"),
        })?;
        if is_ignore_file(&named) {
            return Err(Exposure::IgnoreFile { path: named });
        }
        Ok(Self {
            kind: Kind::WorkFile {
                place: Some(Box::new(place.clone())),
                missing_rule: MissingRule::Reported,
            },
            base: place.source().to_path_buf(),
            target: named.clone(),
            named,
        })
    }

    /// The private file that's asked for as `asked` and is really at `target`; none when it isn't one. It's private by
    /// either name, or by a link in the settings that leads to it. `target` is where it was found already ([`resolved`]), and
    /// what was approved: it's kept as it is, and refused when it leads anywhere else by now, in other letters too.
    pub fn of(project: For<'_>, asked: &Path, target: &Path) -> Result<Option<Self>> {
        if resolved(target)? != target {
            return Err(Exposure::Changed { path: target.into() });
        }
        let found = Self::classified(project, asked, target.to_path_buf())?;
        match found {
            // It could show itself, or the files beside it.
            Some(_) if is_ignore_file(target) => Err(Exposure::IgnoreFile { path: target.into() }),
            found => Ok(found),
        }
    }

    fn classified(project: For<'_>, asked: &Path, target: PathBuf) -> Result<Option<Self>> {
        let own = project.source.join(PITON_DIR);
        // The work files' folder where a link leads: the check refuses what's written there.
        let local = own.join(LOCAL);
        let shared = std::fs::canonicalize(&local).unwrap_or_else(|_| in_real_folder(&local));
        if shared != local
            && let Ok(rest) = target.strip_prefix(&shared)
        {
            return Ok(Some(Self {
                kind: Kind::WorkFile {
                    place: None,
                    missing_rule: MissingRule::Reported,
                },
                base: project.source.to_path_buf(),
                named: local.join(rest),
                target,
            }));
        }
        // Asked for as a work file, it has to be exactly that one.
        let by_name = Self::named(project, asked, &target)?;
        if let Some(Self {
            kind: Kind::WorkFile { .. },
            ..
        }) = by_name
        {
            return Ok(by_name);
        }
        // Settings that lead to a work file don't make it less of one.
        let by_target = Self::named(project, &target, &target)?;
        if let Some(Self {
            kind: Kind::WorkFile { .. },
            ..
        }) = by_target
        {
            return Ok(by_target);
        }
        if let Some(file) = by_name.or(by_target) {
            return Ok(Some(file));
        }
        let led = settings_of(project.source)?
            .into_iter()
            .find(|led| led.target == target);
        if let Some(led) = led {
            return Ok(Some(Self::settings(project, &led.folder, &led.name, target)));
        }
        // One that isn't there yet, in a `.piton` that is itself a link.
        let Some(name) = target.file_name().filter(|name| is_local_settings(name)) else {
            return Ok(None);
        };
        let folder = settings_folders(project.source)
            .find(|folder| std::fs::canonicalize(folder).is_ok_and(|real| Some(real.as_path()) == target.parent()));
        Ok(folder.map(|folder| Self::settings(project, &folder, &folder.join(name), target.clone())))
    }

    fn named(project: For<'_>, name: &Path, target: &Path) -> Result<Option<Self>> {
        let parts: Vec<&OsStr> = name.iter().collect();
        for (at, _) in parts
            .iter()
            .enumerate()
            .filter(|(_, part)| part.eq_ignore_ascii_case(PITON_DIR))
        {
            // Links above it are followed; `.piton` itself can be one.
            let base = in_real_folder(&parts[..=at].iter().collect::<PathBuf>());
            let base = base.parent().unwrap_or(&base).to_path_buf();
            let named = base.join(parts[at..].iter().collect::<PathBuf>());
            // One above the project is another's, which the project is kept in.
            let above = |root: &Path| root != base && root.starts_with(&base) && named.starts_with(root);
            if above(project.source) || above(project.checkout) {
                continue;
            }
            match &parts[at + 1..] {
                [local, rest @ ..] if local.eq_ignore_ascii_case(LOCAL) && !rest.is_empty() => {
                    let own = base == project.source || base == project.checkout;
                    let named = match own {
                        true => project.source.join(SHARED_PATH).join(rest.iter().collect::<PathBuf>()),
                        false => named,
                    };
                    // A worker has no folder of its own: what's written there would be lost with it.
                    if own && project.checkout != project.source && *target != named {
                        return Err(Exposure::NotLinked {
                            path: project.checkout.join(SHARED_PATH),
                            shared: project.source.join(SHARED_PATH),
                        });
                    }
                    return Ok(Some(Self {
                        kind: Kind::WorkFile {
                            place: own.then(|| project.place()).transpose()?.map(Box::new),
                            missing_rule: MissingRule::Reported,
                        },
                        base: if own { project.source.to_path_buf() } else { base },
                        named,
                        target: target.to_path_buf(),
                    }));
                }
                [file] if is_local_settings(file) => {
                    let folder = base.join(parts[at]);
                    return Ok(Some(Self::settings(project, &folder, &named, target.to_path_buf())));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// Local settings called `named`, in the `.piton` that's `folder`.
    fn settings(project: For<'_>, folder: &Path, named: &Path, target: PathBuf) -> Self {
        let base = folder.parent().unwrap_or(folder).to_path_buf();
        Self {
            kind: Kind::LocalSettings {
                own: base == project.source,
            },
            base,
            named: named.to_path_buf(),
            target,
        }
    }

    /// Writes it, atomically, or refuses with nothing written.
    pub fn write(&self, write: Write<'_>) -> std::result::Result<Option<RuleAdded>, WriteFailed> {
        self.write_with(write, &mut |_| {})
    }

    /// `meanwhile` runs once the content is on disk, with its path, before the last look: what tests change there is what
    /// anyone could.
    fn write_with(
        &self,
        write: Write<'_>,
        meanwhile: &mut dyn FnMut(&Path),
    ) -> std::result::Result<Option<RuleAdded>, WriteFailed> {
        // Everything that can refuse is looked at before the first change, the rule.
        let needs_rule = self.needs_rule()?;
        self.look(&write)?;
        let added = if needs_rule { self.add_rule()? } else { None };
        match self.put(write, meanwhile) {
            Ok(()) => Ok(added),
            Err(failed) => Err(failed.after(added)),
        }
    }

    /// Refuses what [`PrivateFile::put`] would, as far as that can be told now. Changes nothing.
    fn look(&self, write: &Write<'_>) -> std::result::Result<(), WriteFailed> {
        let root = write.root.map_or_else(|| self.root(), Path::to_path_buf);
        if let Some((name, dirs)) = walk(&root, &self.target, Walk::Existing)?
            && let Some(dir) = dirs.last()
        {
            regular_file(dir, &name, &self.target)?;
        }
        self.still(write.over, &root)?;
        Ok(can_put(&self.target)?)
    }

    /// Whether the file is what `over` says.
    fn still(&self, over: Over<'_>, root: &Path) -> std::result::Result<(), WriteFailed> {
        match over {
            Over::Anything => Ok(()),
            Over::Exactly(before) => {
                let now = read_bytes(root, &self.target)?.map(|(content, _)| content);
                match now.as_deref() == before.map(str::as_bytes) {
                    true => Ok(()),
                    false => Err(WriteFailed::Edited {
                        path: self.target.clone(),
                    }),
                }
            }
        }
    }

    fn put(&self, write: Write<'_>, meanwhile: &mut dyn FnMut(&Path)) -> std::result::Result<(), WriteFailed> {
        let changed = || Exposure::Changed {
            path: self.target.clone(),
        };
        let root = write.root.map_or_else(|| self.root(), Path::to_path_buf);
        let (name, dirs) = walk(&root, &self.target, Walk::Create)?.ok_or_else(changed)?;
        let dir = dirs.last().ok_or_else(changed)?;
        let mode = regular_file(dir, &name, &self.target)?;
        let unseen = Unseen::create(dir, &name, write.content.as_bytes(), mode.ok_or(write.new))?;
        if let Some(parent) = self.target.parent() {
            meanwhile(&parent.join(&unseen.folder).join(GIT).join(&name));
        }
        self.check()?;
        if !self.leads_to(dir) || !unseen.holds(write.content.as_bytes()) {
            return Err(changed().into());
        }
        // Last: Git took a while to answer.
        self.still(write.over, &root)?;
        renameat(unseen.git.as_fd(), name.as_os_str(), dir.as_fd(), name.as_os_str())?;
        Ok(())
    }

    /// Whether the folder that was opened is still the one at the path, with no link in it.
    fn leads_to(&self, dir: &OwnedFd) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Some(parent) = self.target.parent() else {
            return false;
        };
        let same_name = std::fs::canonicalize(parent).is_ok_and(|real| real == parent);
        let (Ok(opened), Ok(there)) = (fstat(dir), std::fs::metadata(parent)) else {
            return false;
        };
        same_name && opened.st_ino == there.ino() && opened.st_dev as u64 == there.dev()
    }

    /// The folder the walk to the target starts from without an approved one: links above it are the user's own.
    fn root(&self) -> PathBuf {
        if self.target == self.named && self.base.is_dir() {
            return self.base.clone();
        }
        let existing = self.target.ancestors().skip(1).find(|folder| folder.is_dir());
        existing.unwrap_or(Path::new("/")).to_path_buf()
    }

    /// Checks it, and adds the missing rule for local settings: right before a write, or before a file is renamed to it.
    pub fn prepare(&self) -> std::result::Result<Option<RuleAdded>, WriteFailed> {
        match self.needs_rule()? {
            true => self.add_rule(),
            false => Ok(None),
        }
    }

    fn add_rule(&self) -> std::result::Result<Option<RuleAdded>, WriteFailed> {
        let repository = Repository::at(&self.base)?.ok_or_else(|| cant_tell(&self.base, "its Git folder is gone"))?;
        let added = repository.ignore(self.rule())?;
        match self.check() {
            Ok(()) => Ok(added),
            Err(e) => Err(WriteFailed::from(e).after(added)),
        }
    }

    /// Whether the rule for local settings is all that's missing, which [`PrivateFile::prepare`] adds: everything else is
    /// checked too. Changes nothing.
    pub fn needs_rule(&self) -> Result<bool> {
        Ok(self.lacks_rule()?.is_some())
    }

    /// Whether Git can't pick it up, as everything is right now.
    fn check(&self) -> Result<()> {
        match self.lacks_rule()? {
            None => Ok(()),
            Some(not_ignored) => Err(not_ignored),
        }
    }

    /// Why Git could pick it up; or, when only a rule is missing that may be added and would help, that.
    fn lacks_rule(&self) -> Result<Option<Exposure>> {
        match &self.kind {
            Kind::WorkFile { .. } => self.lacks_rule_with(&[]),
            Kind::WorkFilesLink { .. } => {
                self.own_folders()?;
                self.unseen_by_git(&[&self.named], &self.named)
            }
            Kind::LocalSettings { .. } => {
                let folder = self.base.join(PITON_DIR);
                let mut lacks = None;
                // Git never looks through a link: only what it leads to can be picked up, there.
                if !is_link(&folder)? {
                    self.own_folders()?;
                    lacks = self.unseen_by_git(&[&self.named], &self.named)?;
                }
                match self.target == self.named {
                    true => Ok(lacks),
                    false => Ok(lacks.or(self.unseen_by_git(&[&self.target], &self.target)?)),
                }
            }
        }
    }

    /// [`PrivateFile::lacks_rule`] for this work file and `others` of the same checkout, all asked about at once: what Git says
    /// of `.piton/.local/` holds for everything in it.
    fn lacks_rule_with(&self, others: &[PrivateFile]) -> Result<Option<Exposure>> {
        if let Kind::WorkFile { place: Some(place), .. } = &self.kind {
            place.confirm()?;
            match place.relation() {
                Relation::Source => {}
                Relation::Worker { .. } => self.linked(place)?,
            }
        }
        let files = || std::iter::once(self).chain(others);
        for file in files() {
            if file.target != file.named {
                return Err(Exposure::Redirected {
                    path: file.named.clone(),
                });
            }
            file.own_folders()?;
        }
        let local = self.base.join(SHARED_PATH);
        let folder = local.join("");
        let mut paths = vec![folder.as_path()];
        paths.extend(files().map(|file| file.named.as_path()));
        self.unseen_by_git(&paths, &local)
    }

    /// The clone's `.piton/.local` leads to the source's: an agent there reads and writes the same files.
    fn linked(&self, clone: &CheckoutPlace) -> Result<()> {
        let own = clone.checkout().join(PITON_DIR);
        if is_link(&own)? {
            return Err(Exposure::Redirected { path: own });
        }
        let link = clone.checkout().join(SHARED_PATH);
        let shared = self.base.join(SHARED_PATH);
        let leads = is_link(&link)? && std::fs::canonicalize(&link).is_ok_and(|to| to == shared && to.is_dir());
        if !leads {
            return Err(Exposure::NotLinked { path: link, shared });
        }
        // The link itself is a file to the clone's Git: a commit of it would publish where the source is.
        match Self::link_of(clone, MissingRule::Reported).lacks_rule()? {
            None => Ok(()),
            Some(not_ignored) => Err(not_ignored),
        }
    }

    /// A worker's link to the source's work files, as a file of its own.
    fn link_of(clone: &CheckoutPlace, missing_rule: MissingRule) -> Self {
        let link = clone.checkout().join(SHARED_PATH);
        Self {
            kind: Kind::WorkFilesLink { missing_rule },
            base: clone.checkout().to_path_buf(),
            target: link.clone(),
            named: link,
        }
    }

    /// Every folder from `.piton` to the file is one of its own: no link, exactly this name, and no other repository.
    /// Missing ones are made later.
    fn own_folders(&self) -> Result<()> {
        let folders = self.named.ancestors().skip(1).take_while(|f| *f != self.base);
        for folder in folders {
            match std::fs::symlink_metadata(folder) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Err(Exposure::Redirected { path: folder.into() }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(cant_tell(folder, e)),
            }
            // The name as it is on disk: with other letters, Git's rules may not be about it.
            if std::fs::canonicalize(folder).map_err(|e| cant_tell(folder, e))? != folder {
                return Err(Exposure::Redirected { path: folder.into() });
            }
            if exists(&folder.join(GIT))? || is_git_directory(folder)? {
                return Err(Exposure::OtherRepository { path: folder.into() });
            }
        }
        Ok(())
    }

    /// Git ignores each of `paths` by the repository's own rules, and doesn't have `kept`: a file, or anything in a folder.
    /// One around another checkout looks inside that only when it has files there from before: then its rules count too.
    /// The answer is a missing rule that may be added ([`PrivateFile::add_rule`]): the rest is checked all the same.
    fn unseen_by_git(&self, paths: &[&Path], kept: &Path) -> Result<Option<Exposure>> {
        let mut lacks = None;
        let folder = paths[0].parent().unwrap_or(&self.base);
        let mut inner: Option<PathBuf> = None;
        for repository in Repository::around(folder)? {
            let names = repository.names()?;
            if let Some((path, has)) = names.find(&repository, kept, Within::OrItself)? {
                return Err(Exposure::InGit { path, has });
            }
            let looks = match &inner {
                None => true,
                Some(inner) => names.find(&repository, inner, Within::Only)?.is_some(),
            };
            if looks && let Some(reason) = repository.ignores(paths)? {
                if !self.may_add_rule(paths, &repository)
                    || !Trial::new(&repository, paths)?.ignores_by(self.rule(), paths)?
                {
                    return Err(reason);
                }
                lacks = Some(reason);
            }
            match repository.layout {
                Layout::Checkout => inner = Some(repository.top),
                Layout::Bare => {}
            }
        }
        Ok(lacks)
    }
}

impl PrivateFile {
    /// The rule that keeps it out of Git.
    fn rule(&self) -> Rule {
        match self.kind {
            Kind::LocalSettings { .. } => Rule::LocalSettings,
            Kind::WorkFile { .. } | Kind::WorkFilesLink { .. } => Rule::WorkFiles,
        }
    }

    /// Whether the rule may be added for `paths`: only to the checkout's own repository, for the settings of the project's own
    /// source, or as work on an item starts.
    fn may_add_rule(&self, paths: &[&Path], repository: &Repository) -> bool {
        let may = match &self.kind {
            Kind::LocalSettings { own } => *own && paths == [self.named.as_path()],
            Kind::WorkFile { missing_rule, .. } | Kind::WorkFilesLink { missing_rule } => match missing_rule {
                MissingRule::Added => true,
                MissingRule::Reported => false,
            },
        };
        may && repository.top == self.base
    }
}

/// Where the file at `path` really is, in the disk's own letters. One that's a link stays itself.
pub fn resolved(path: &Path) -> Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => std::fs::canonicalize(path).map_err(|e| cant_tell(path, e)),
        Ok(_) | Err(_) => Ok(in_real_folder(path)),
    }
}

/// Whether Git reads its rules from `path`.
pub fn is_ignore_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(".gitignore"))
}

/// A local settings file that applies to a project, and where it really is.
pub struct Settings {
    /// The `.piton` it's in, as it's named: the project's, or that of a folder above it.
    folder: PathBuf,
    pub name: PathBuf,
    pub target: PathBuf,
}

/// The `.piton` folders whose settings apply to the project at `source`: its own, and those of the folders above it.
fn settings_folders(source: &Path) -> impl Iterator<Item = PathBuf> {
    source.ancestors().map(|above| above.join(PITON_DIR))
}

/// Every local settings file that applies to the project at `source`, by its name and by where its links lead: the one place
/// that says what's private because of a link.
fn settings_of(source: &Path) -> Result<Vec<Settings>> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let mut found = Vec::new();
    for folder in settings_folders(source) {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => continue,
            Err(e) => return Err(cant_tell(&folder, e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| cant_tell(&folder, e))?;
            if !is_local_settings(&entry.file_name()) {
                continue;
            }
            let name = entry.path();
            let target = match std::fs::canonicalize(&name) {
                Ok(target) => target,
                // A link to a file that isn't there yet.
                Err(e) if e.kind() == NotFound => {
                    let to = std::fs::read_link(&name).map_err(|e| cant_tell(&name, e))?;
                    in_real_folder(&folder.join(to))
                }
                Err(e) => return Err(cant_tell(&name, e)),
            };
            found.push(Settings {
                folder: folder.clone(),
                name,
                target,
            });
        }
    }
    Ok(found)
}

/// Whether `path` is one of Git's own files: in a folder called `.git`, or in the one `checkout`'s Git keeps elsewhere. The
/// files of a checkout that itself lies in such a folder, as worktrees of a bare repository can, are the checkout's.
pub fn is_gits_own(checkout: &Path, path: &Path) -> Result<bool> {
    let mut gits: Vec<PathBuf> = path
        .ancestors()
        .filter(|folder| folder.file_name().is_some_and(|name| name.eq_ignore_ascii_case(GIT)))
        .map(Path::to_path_buf)
        .collect();
    let mut checkouts = Vec::new();
    for repository in Repository::around(checkout)? {
        let folders = repository.git(&["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"])?;
        for folder in folders.lines() {
            gits.push(std::fs::canonicalize(folder).map_err(|e| cant_tell(Path::new(folder), e))?);
        }
        match repository.layout {
            Layout::Checkout => checkouts.push(repository.top),
            Layout::Bare => {}
        }
    }
    let holds = |top: &Path, git: &Path| top.starts_with(git) && path.starts_with(top);
    for git in gits.iter().filter(|git| path.starts_with(git)) {
        if checkouts.iter().any(|top| holds(top, git)) {
            continue;
        }
        // Another worktree of the repository can be in there too.
        if !in_a_worktree(path)?.is_some_and(|top| holds(&top, git)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The linked worktree `path` is in, when its repository has it as one. None when that can't be told: it's Git's own then.
fn in_a_worktree(path: &Path) -> Result<Option<PathBuf>> {
    let Ok(around) = Repository::around(path.parent().unwrap_or(path)) else {
        return Ok(None);
    };
    for repository in around {
        let folders = repository.git(&["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"])?;
        let real = |folder: &str| std::fs::canonicalize(folder).map_err(|e| cant_tell(Path::new(folder), e));
        if let [git_dir, common] = folders.lines().collect::<Vec<_>>()[..]
            && repository.layout == Layout::Checkout
            && repository.is_own(&real(git_dir)?, &real(common)?)?
        {
            return Ok(Some(repository.top));
        }
    }
    Ok(None)
}

/// The first local settings of the project at `source` that lead to a file in its own checkout, or its `.piton` that does and
/// has work files: a clone of the checkout would have a copy of what's there, under a name nobody knows to be private.
pub fn linked_inside(source: &Path) -> Result<Option<Settings>> {
    let folder = source.join(PITON_DIR);
    if is_link(&folder)? {
        let target = std::fs::canonicalize(&folder).map_err(|e| cant_tell(&folder, e))?;
        if target.starts_with(source) && exists(&target.join(LOCAL))? {
            return Ok(Some(Settings {
                name: folder.clone(),
                folder,
                target,
            }));
        }
    }
    let mut settings = settings_of(source)?.into_iter();
    // Piton reads no settings from a folder.
    let inside = |led: &Settings| led.target.starts_with(source) && led.target != led.name && !led.target.is_dir();
    Ok(settings.find(inside))
}

/// Whether `name` is a folder that [`Unseen`] makes.
fn is_unseen(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let numbers = name.strip_prefix(UNSEEN).and_then(|rest| rest.split_once('-'));
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    numbers.is_some_and(|(process, count)| number(process) && number(count))
}

impl For<'_> {
    /// The checkout that asks, looked at now.
    fn place(self) -> Result<CheckoutPlace> {
        let place = match self.checkout == self.source {
            true => CheckoutPlace::kept_source(self.source)?,
            false => {
                let name = self.checkout.file_name().unwrap_or_default().to_string_lossy();
                CheckoutPlace::kept_worker(self.source, &name)?
            }
        };
        Ok(place)
    }
}

/// Whether `name`, directly in a `.piton`, is a local settings file.
pub fn is_local_settings(name: &OsStr) -> bool {
    name.to_string_lossy().to_lowercase().contains(".local.")
}

/// Whether `name`, directly in a `.piton`, is one of a project's private entries: a worker's clone gets no copy.
pub fn is_private(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(LOCAL) || is_local_settings(name) || is_unseen(name)
}

/// Why Git doesn't bring a checkout up to another commit: that's the user's to do, with a look at their private files.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UsersTurn {
    #[error(
        "the update changes {path}, a name that's kept for your own files. If it isn't meant to be in Git, remove it on the remote"
    )]
    Named { path: String },
    #[error("{SHARED_PATH} is a link, and Piton updates only with an ordinary folder there. Make it one")]
    Linked,
    #[error(transparent)]
    CantTell(Box<Exposure>),
}

/// Whether Git may change `paths`, as it names them, in `checkout`: none concerns a private file ([`concerns`]), and the
/// work files are in the checkout's own folder. By names alone, so it holds whatever is on the disk.
pub fn may_change<'a>(checkout: &Path, paths: impl IntoIterator<Item = &'a str>) -> std::result::Result<(), UsersTurn> {
    if let Some(path) = paths.into_iter().find(|path| concerns(path)) {
        return Err(UsersTurn::Named { path: path.into() });
    }
    match is_link(&checkout.join(SHARED_PATH)) {
        Ok(false) => Ok(()),
        Ok(true) => Err(UsersTurn::Linked),
        Err(e) => Err(UsersTurn::CantTell(Box::new(e))),
    }
}

/// Whether `path`, as Git names it in a checkout, is a private file of it, or above or below one.
fn concerns(path: &str) -> bool {
    let mut names = path.split('/').map(OsStr::new);
    names.next().is_some_and(|name| name.eq_ignore_ascii_case(PITON_DIR)) && names.next().is_none_or(is_private)
}

/// How the folders of [`Unseen`] start, before the process and a count.
const UNSEEN: &str = ".piton-";

/// The name Git reserves: it never adds anything in a folder called so, wherever that is.
const GIT: &str = ".git";

/// A file's content on disk, where Git can't see it, until the file gets its name: `<folder>/.git/<name>` beside it.
/// Inside `.piton/` the sandbox closes it to agents too, so what the user approved can't be changed there. Removed when
/// it's dropped.
struct Unseen<'a> {
    dir: &'a OwnedFd,
    name: &'a OsStr,
    folder: String,
    made: OwnedFd,
    git: OwnedFd,
    /// Kept open: the file that was written.
    file: std::fs::File,
}

impl<'a> Unseen<'a> {
    /// `mode`: the file's own, or how a new one gets it.
    fn create(
        dir: &'a OwnedFd,
        name: &'a OsStr,
        content: &[u8],
        mode: std::result::Result<Mode, NewMode>,
    ) -> std::io::Result<Self> {
        use std::{io::Write, os::unix::fs::PermissionsExt};
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = format!("{UNSEEN}{}-{n}", std::process::id());
        let directory = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let private = Mode::from_bits_truncate(0o700);
        mkdirat(dir.as_fd(), folder.as_str(), private)?;
        let opened = || -> std::io::Result<(OwnedFd, OwnedFd, std::fs::File)> {
            let made = openat(dir.as_fd(), folder.as_str(), directory, Mode::empty())?;
            mkdirat(made.as_fd(), GIT, private)?;
            let git = openat(made.as_fd(), GIT, directory, Mode::empty())?;
            let new = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
            // Nobody else gets into the folder above, whatever this one allows. The umask applies here.
            let file = std::fs::File::from(openat(git.as_fd(), name, new, Mode::from_bits_truncate(0o666))?);
            Ok((made, git, file))
        };
        let (made, git, file) = opened().inspect_err(|_| {
            // At most the two folders, both empty.
            if let Ok(made) = openat(dir.as_fd(), folder.as_str(), directory, Mode::empty()) {
                let _ = unlinkat(made.as_fd(), GIT, UnlinkatFlags::RemoveDir);
            }
            let _ = unlinkat(dir.as_fd(), folder.as_str(), UnlinkatFlags::RemoveDir);
        })?;
        let mut unseen = Self {
            dir,
            name,
            folder,
            made,
            git,
            file,
        };
        unseen.file.write_all(content)?;
        let exactly = match mode {
            Ok(own) => Some(u32::from(own.bits())),
            Err(NewMode::Readable) => Some(0o644),
            Err(NewMode::Umask) => None,
        };
        if let Some(bits) = exactly {
            unseen.file.set_permissions(std::fs::Permissions::from_mode(bits))?;
        }
        unseen.file.sync_all()?;
        Ok(unseen)
    }

    /// Whether the file with the name is still the one that was written, with `content`.
    fn holds(&self, content: &[u8]) -> bool {
        use std::io::Read;
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        let Ok(there) = openat(self.git.as_fd(), self.name, flags, Mode::empty()) else {
            return false;
        };
        let same = match (fstat(&there), fstat(&self.file)) {
            (Ok(there), Ok(written)) => (there.st_dev, there.st_ino) == (written.st_dev, written.st_ino),
            (Err(_), _) | (_, Err(_)) => false,
        };
        let mut now = Vec::new();
        same && std::fs::File::from(there).read_to_end(&mut now).is_ok() && now == content
    }
}

impl Drop for Unseen<'_> {
    fn drop(&mut self) {
        // The file is gone once it has its name.
        let _ = unlinkat(self.git.as_fd(), self.name, UnlinkatFlags::NoRemoveDir);
        let _ = unlinkat(self.made.as_fd(), GIT, UnlinkatFlags::RemoveDir);
        let _ = unlinkat(self.dir.as_fd(), self.folder.as_str(), UnlinkatFlags::RemoveDir);
    }
}

/// A repository at a folder, whose Git could pick up files below it.
struct Repository {
    /// The folder its names start from.
    top: PathBuf,
    git_dir: PathBuf,
    layout: Layout,
}

/// Where Git reads rules from when it's asked, besides the repository's own exclude file and its index.
struct Rules<'a> {
    /// The folder that stands for the repository's: itself, or a [`Trial`]'s.
    work_tree: &'a Path,
    /// One more file, which every other rule counts over.
    excludes: Option<&'a Path>,
}

/// The layouts of a repository that are known. Any other is refused ([`Exposure::UnknownRepository`]), never interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Git works on the files of exactly this folder: a repository's own folder, a linked worktree, or a submodule.
    Checkout,
    /// Without files of its own, such as one that worktrees are kept beside or in. It's asked as if its folder held them.
    Bare,
}

impl Repository {
    /// Every one around `folder`, which may not exist yet, nearest first. None when there is none: nothing to pick anything
    /// up.
    fn around(folder: &Path) -> Result<Vec<Repository>> {
        let found = folder.ancestors().map(Self::at);
        found.filter_map(Result::transpose).collect()
    }

    /// The one whose Git folder is in `top`, or is `top`.
    fn at(top: &Path) -> Result<Option<Repository>> {
        let dot_git = top.join(GIT);
        let (has_one, is_one) = (exists(&dot_git)?, is_git_directory(top)?);
        let unknown = |message: String| Exposure::UnknownRepository {
            folder: top.to_path_buf(),
            message,
        };
        let real = |path: &Path| std::fs::canonicalize(path).map_err(|e| unknown(e.to_string()));
        let env: &[(&str, &Path)] = match (has_one, is_one) {
            (false, false) => return Ok(None),
            // The folder above has it.
            (false, true)
                if top
                    .parent()
                    .is_some_and(|above| real(&above.join(GIT)).ok() == real(top).ok()) =>
            {
                return Ok(None);
            }
            (true, true) => return Err(unknown("it's one itself, and has another".into())),
            (true, false) => &[],
            (false, true) => &[("GIT_DIR", top)],
        };
        let ask = |args: &[&str]| {
            let command = git::named(top, args, env).map_err(unknown)?;
            git::answer(command, b"").map_err(unknown)
        };
        // A bare one answers the first two, and fails at the third.
        let out = ask(&[
            "rev-parse",
            "--is-bare-repository",
            "--absolute-git-dir",
            "--show-toplevel",
        ])?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let lines: Vec<&str> = text.lines().collect();
        let (git_dir, layout) = match (out.status.success(), lines.as_slice()) {
            (true, ["false", git_dir, works_on]) if has_one => {
                if real(Path::new(works_on))? != real(top)? {
                    return Err(unknown(format!("it works on {works_on}")));
                }
                (*git_dir, Layout::Checkout)
            }
            (false, ["true", git_dir]) => {
                match ask(&["config", "--get", "core.worktree"])?.status.code() {
                    Some(1) => {}
                    _ => return Err(unknown("it's bare, and names a folder of files".into())),
                }
                (*git_dir, Layout::Bare)
            }
            (true, _) => return Err(unknown("it's in a layout Piton doesn't know".into())),
            (false, _) => return Err(unknown(String::from_utf8_lossy(&out.stderr).trim().to_string())),
        };
        let git_dir = real(Path::new(git_dir))?;
        // Git looks further up when it doesn't take a `.git` folder for one.
        let own = if is_one { top } else { &dot_git };
        if own.is_dir() && real(own)? != git_dir {
            return Err(unknown("Git doesn't take it for one".into()));
        }
        Ok(Some(Repository {
            top: top.to_path_buf(),
            git_dir,
            layout,
        }))
    }

    /// Git's answer here, with nothing of the repository's running and no exit code taken for an answer.
    fn git(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.git_bytes(args)?).into_owned())
    }

    fn git_bytes(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.output(args)?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(cant_tell(&self.top, String::from_utf8_lossy(&out.stderr).trim())),
        }
    }

    fn output(&self, args: &[&str]) -> Result<std::process::Output> {
        let here = Rules {
            work_tree: &self.top,
            excludes: None,
        };
        self.output_by(&here, args)
    }

    fn output_by(&self, rules: &Rules<'_>, args: &[&str]) -> Result<std::process::Output> {
        let excludes = match rules.excludes {
            Some(file) => format!("core.excludesFile={}", file.display()),
            None => "core.excludesFile=".to_string(),
        };
        let mut all = vec!["-c", &excludes];
        all.extend(args);
        let env: [(&str, &Path); 2] = [("GIT_DIR", &self.git_dir), ("GIT_WORK_TREE", rules.work_tree)];
        let mut command = git::named(rules.work_tree, &all, &env).map_err(|e| cant_tell(&self.top, e))?;
        for name in PATHSPEC_ENVIRONMENT {
            command.env_remove(name);
        }
        git::answer(command, b"").map_err(|e| cant_tell(&self.top, e))
    }

    /// `path` as Git names it here.
    fn relative(&self, path: &Path) -> Result<String> {
        let relative = path.strip_prefix(&self.top).ok().and_then(Path::to_str);
        let relative = relative.ok_or_else(|| cant_tell(path, "its name isn't plain text"))?;
        // A folder that may not exist yet is asked about as one.
        Ok(format!("{relative}{}", if is_folder_name(path) { "/" } else { "" }))
    }

    /// None when each of `paths` is ignored, or why one isn't.
    fn ignores(&self, paths: &[&Path]) -> Result<Option<Exposure>> {
        let here = Rules {
            work_tree: &self.top,
            excludes: None,
        };
        let mut ignored = self.ignored(&here, paths)? == paths.len();
        // Git can't tell that a folder that isn't there yet is one, and some rules are about folders only.
        for path in paths.iter().filter(|path| is_folder_name(path)) {
            ignored = ignored && (exists(path)? || Trial::new(self, paths)?.ignores(paths)?);
        }
        match ignored {
            true => Ok(None),
            false => Trial::new(self, paths)?.reason(paths).map(Some),
        }
    }

    /// How many of `paths` Git ignores, by the rules it has when it adds files: with its index, where some of them can be.
    fn ignored(&self, rules: &Rules<'_>, paths: &[&Path]) -> Result<usize> {
        let out = self.check_ignore(rules, &[], paths)?;
        match out.status.code() {
            // One line for each, with a line break in a name quoted.
            Some(0) => Ok(out.stdout.iter().filter(|byte| **byte == b'\n').count()),
            Some(1) => Ok(0),
            _ => Err(cant_tell(paths[0], String::from_utf8_lossy(&out.stderr).trim())),
        }
    }

    /// Git's answer about `paths`. They're arguments: only there, Git puts a letter and its accent together as it does when it
    /// adds files.
    fn check_ignore(&self, rules: &Rules<'_>, options: &[&str], paths: &[&Path]) -> Result<std::process::Output> {
        let names = paths
            .iter()
            .map(|path| Ok(format!("./{}", self.relative(path)?)))
            .collect::<Result<Vec<_>>>()?;
        let mut args = vec!["-c", "core.quotePath=false", "check-ignore"];
        args.extend(options);
        args.push("--");
        args.extend(names.iter().map(String::as_str));
        self.output_by(rules, &args)
    }

    /// Why the checkout leaves out the file `path`, which the index has. None when it isn't left out on purpose.
    fn leaves_out(&self, path: &Path) -> Result<Option<LeftOut>> {
        let left_out = format!("S {}", self.relative(path)?);
        // The whole list: asked about one path, Git can add an object to a repository with a sparse index.
        let listed = self.git_bytes(&["ls-files", "--cached", "-t", "-z"])?;
        if !listed
            .split(|byte| *byte == 0)
            .any(|entry| entry == left_out.as_bytes())
        {
            return Ok(None);
        }
        let sparse = self.git(&[
            "config",
            "--type=bool",
            "--default=false",
            "--get",
            "core.sparseCheckout",
        ])?;
        Ok(Some(match sparse.trim_end() {
            "true" => LeftOut::Sparse {
                command: self.command(&["sparse-checkout", "disable"]),
            },
            _ => {
                let name = self.relative(path)?;
                let unmarked = self.command(&["update-index", "--no-skip-worktree", "--", &name]);
                // It takes the name as it is, and never writes over a file that's there again.
                let back = self.command(&["checkout-index", "--", &name]);
                LeftOut::Skipped {
                    command: format!("{unmarked} && {back}"),
                }
            }
        }))
    }

    /// `git <args>` for this repository, for the user's shell in any folder, whatever repository its variables name.
    fn command(&self, args: &[&str]) -> String {
        let top = self.top.to_string_lossy();
        let mut words = vec!["env".to_string()];
        words.extend(
            git::NAMES_ANOTHER
                .iter()
                .flat_map(|name| ["-u".to_string(), name.to_string()]),
        );
        words.push("git".to_string());
        match self.layout {
            Layout::Checkout => {}
            Layout::Bare => {
                words.push(format!("--git-dir={}", self.git_dir.display()));
                words.push(format!("--work-tree={top}"));
            }
        }
        words.extend(["-C".to_string(), top.into_owned()]);
        words.extend(args.iter().map(|arg| arg.to_string()));
        words.iter().map(|word| shell_word(word)).collect::<Vec<_>>().join(" ")
    }

    /// Every name the index has, and what the last commit has and the index hasn't: until that's committed, it's still
    /// there, and a reset brings it back.
    fn names(&self) -> Result<Names> {
        let mut names = self.git_bytes(&["ls-files", "--cached", "-z"])?;
        let in_index = names.iter().filter(|byte| **byte == 0).count();
        names.extend(self.git_bytes(&[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
            "-z",
        ])?);
        Ok(Names { names, in_index })
    }

    /// Adds the line of `rule` to the repository's exclude file, which only this checkout reads and no commit has. None when
    /// it's there already. The rest of the file stays. No link is followed, and no other repository's file is
    /// written.
    fn ignore(&self, rule: Rule) -> Result<Option<RuleAdded>> {
        let paths = self.git(&["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"])?;
        let lines: Vec<&str> = paths.lines().collect();
        let [git_dir, common] = lines[..] else {
            return Err(cant_tell(&self.top, "Git names no exclude file"));
        };
        let own = Path::new(common).join("info/exclude");
        let not_added = |message: String| Exposure::RuleNotAdded {
            rule,
            file: own.clone(),
            message,
        };
        let failed = |e: std::io::Error| not_added(e.to_string());
        let (git_dir, common) = (
            std::fs::canonicalize(git_dir).map_err(failed)?,
            std::fs::canonicalize(common).map_err(failed)?,
        );
        if !self.is_own(&git_dir, &common)? {
            return Err(not_added("it's another repository's".into()));
        }
        let own_file = common.join("info/exclude");
        let before = read_file(&common, &own_file).map_err(failed)?.unwrap_or_default();
        if before.lines().any(|line| line == rule.line()) {
            return Ok(None);
        }
        let line_break = if before.is_empty() || before.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let after = format!("{before}{line_break}{}\n", rule.line());
        write_file(&common, &own_file, after.as_bytes(), FileMode::Keep).map_err(failed)?;
        Ok(Some(RuleAdded { rule, file: own_file }))
    }

    /// Whether these Git folders are this checkout's: its own `.git`, or, for a linked worktree and a submodule, folders
    /// that name this checkout themselves. A `.git` file alone can name any repository's.
    fn is_own(&self, git_dir: &Path, common: &Path) -> Result<bool> {
        let dot_git = self.top.join(GIT);
        if git_dir == dot_git {
            return Ok(common == dot_git);
        }
        if git_dir.parent() == Some(&common.join("worktrees")) {
            let back = read_file(git_dir, &git_dir.join("gitdir")).map_err(|e| cant_tell(git_dir, e))?;
            let back = back.map(|back| git_dir.join(back.trim_end_matches('\n')));
            return Ok(back.is_some_and(|back| std::fs::canonicalize(back).is_ok_and(|back| back == dot_git)));
        }
        if git_dir != common {
            return Ok(false);
        }
        let config = git_dir.join("config").to_string_lossy().into_owned();
        let out = self.output(&["config", "--file", &config, "--get", "core.worktree"])?;
        let tree = git_dir.join(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n'));
        Ok(out.status.success() && std::fs::canonicalize(tree).is_ok_and(|tree| tree == self.top))
    }
}

/// The names a repository has.
struct Names {
    /// Each ended by a zero byte: the index's, then the last commit's others.
    names: Vec<u8>,
    /// How many are the index's.
    in_index: usize,
}

/// Which names count for a folder: those in it, or one that's the folder itself too, such as another repository's commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    Only,
    OrItself,
}

impl Names {
    /// The first that's `path` or in it, as the disk takes names, and where Git has it. Refuses when nobody can tell about one.
    fn find(&self, repository: &Repository, path: &Path, within: Within) -> Result<Option<(PathBuf, GitHas)>> {
        let relative = repository.relative(path)?;
        let mut disk = DiskNames::new(&repository.top, &relative);
        let mut unclear = None;
        let names = self.names.split(|byte| *byte == 0).filter(|name| !name.is_empty());
        for (at, name) in names.enumerate() {
            let there = || repository.top.join(OsStr::from_bytes(name));
            match disk.is_in(name, within)? {
                Same::No => {}
                Same::Yes => {
                    let has = match (at < self.in_index, repository.layout) {
                        (true, Layout::Checkout | Layout::Bare) => {
                            let name = String::from_utf8_lossy(name);
                            let remove = ["--literal-pathspecs", "rm", "--cached", "--sparse", "--", &*name];
                            GitHas::Index {
                                command: repository.command(&remove),
                            }
                        }
                        (false, Layout::Checkout) => GitHas::LastCommit {
                            folder: repository.top.clone(),
                        },
                        (false, Layout::Bare) => GitHas::BareCommit {
                            folder: repository.top.clone(),
                        },
                    };
                    return Ok(Some((there(), has)));
                }
                Same::Unclear => unclear = unclear.or_else(|| Some(there())),
            }
        }
        match unclear {
            None => Ok(None),
            Some(other) => {
                let path = path.to_path_buf();
                Err(match repository.leaves_out(&other)? {
                    Some(left_out) => Exposure::PerhapsLeftOut { path, other, left_out },
                    None => Exposure::PerhapsInGit { path, other },
                })
            }
        }
    }
}

/// Whether two names are one file to the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Same {
    Yes,
    No,
    /// Neither is there, and not both are plain letters.
    Unclear,
}

/// Compares names with one path, folder by folder. Which letters are the same is the disk's to say: it folds more of them
/// than Git does.
struct DiskNames<'a> {
    /// Each part of the path, and the folder it's in.
    parts: Vec<(PathBuf, &'a [u8])>,
    /// What the disk said, by the part's place and the other name.
    asked: HashMap<(usize, Vec<u8>), Same>,
}

impl<'a> DiskNames<'a> {
    fn new(top: &Path, relative: &'a str) -> Self {
        let mut folder = top.to_path_buf();
        let parts = relative.split('/').filter(|part| !part.is_empty()).map(|part| {
            let here = folder.clone();
            folder.push(part);
            (here, part.as_bytes())
        });
        Self {
            parts: parts.collect(),
            asked: HashMap::new(),
        }
    }

    /// Whether `name` is in the path, or is it.
    fn is_in(&mut self, name: &[u8], within: Within) -> Result<Same> {
        let mut answer = Same::Yes;
        let mut others = name.split(|byte| *byte == b'/');
        for at in 0..self.parts.len() {
            let Some(other) = others.next() else {
                return Ok(Same::No);
            };
            match self.same(at, other)? {
                Same::Yes => {}
                Same::No => return Ok(Same::No),
                Same::Unclear => answer = Same::Unclear,
            }
        }
        match within {
            Within::Only if others.next().is_none() => Ok(Same::No),
            Within::Only | Within::OrItself => Ok(answer),
        }
    }

    fn same(&mut self, at: usize, other: &[u8]) -> Result<Same> {
        let (folder, part) = &self.parts[at];
        if *part == other {
            return Ok(Same::Yes);
        }
        if part.is_ascii() && other.is_ascii() {
            return Ok(match part.eq_ignore_ascii_case(other) {
                true => Same::Yes,
                false => Same::No,
            });
        }
        let key = (at, other.to_vec());
        if let Some(known) = self.asked.get(&key) {
            return Ok(*known);
        }
        let there = |name: &[u8]| identity(&folder.join(OsStr::from_bytes(name)));
        let answer = match (there(part)?, there(other)?) {
            (None, None) => Same::Unclear,
            (Some(one), Some(two)) if one == two => Same::Yes,
            (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) => Same::No,
        };
        self.asked.insert(key, answer);
        Ok(answer)
    }
}

/// Which file or folder is at `path`, a link itself. None when nothing is, or the disk can't have such a name.
fn identity(path: &Path) -> Result<Option<(u64, u64)>> {
    use std::{
        io::ErrorKind::{InvalidFilename, NotADirectory, NotFound},
        os::unix::fs::MetadataExt,
    };
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some((meta.dev(), meta.ino()))),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory | InvalidFilename) => Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::EILSEQ) => Ok(None),
        Err(e) => Err(cant_tell(path, e)),
    }
}

/// Whether `folder` looks like a Git directory itself, as a bare repository or what a `.git` holds.
fn is_git_directory(folder: &Path) -> Result<bool> {
    if !exists(&folder.join("HEAD"))? {
        return Ok(false);
    }
    for part in ["objects", "refs", "commondir"] {
        if exists(&folder.join(part))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What would make Git read a pathspec another way. What would send it to another repository is `git::command`'s.
const PATHSPEC_ENVIRONMENT: [&str; 4] = [
    "GIT_GLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_LITERAL_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
];

/// `path` with the links in its folder followed, as far as that exists; its own name stays.
fn in_real_folder(path: &Path) -> PathBuf {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return path.to_path_buf();
    };
    let existing = folder
        .ancestors()
        .find_map(|there| Some((there, std::fs::canonicalize(there).ok()?)));
    match existing.and_then(|(there, real)| Some(real.join(folder.strip_prefix(there).ok()?))) {
        // Joining nothing adds a slash.
        Some(real) => real.components().collect::<PathBuf>().join(name),
        None => path.to_path_buf(),
    }
}

fn cant_tell(path: &Path, message: impl std::fmt::Display) -> Exposure {
    Exposure::CantTell {
        path: path.to_path_buf(),
        message: message.to_string(),
    }
}

/// Whether `path` names a folder, by the slash at its end.
fn is_folder_name(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(b"/")
}

/// Whether something is at `path`, a link too; an error when that can't be told.
fn exists(path: &Path) -> Result<bool> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => Ok(false),
        Err(e) => Err(cant_tell(path, e)),
    }
}

fn is_link(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_symlink()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(cant_tell(path, e)),
    }
}

mod trial;
mod work_folder;

pub use self::work_folder::{WorkFileWrite, check_work_name, open_work_folder, write_work_files};

#[cfg(test)]
pub(crate) mod tests;
