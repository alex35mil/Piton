//! Whether everything in a project's shared folder is open to every session of the project ([`shared_folder_is_open`]). The
//! daemon asks before it reads files that sessions wrote there (`work_files`), since no sandbox holds it back. It never
//! reads around something the user closed: when anything there is closed, or nobody can tell at a glance, it reads nothing.
//!
//! - **A `"deny"` in `[sandbox.filesystem]` for the shared folder or something in it** closes it to the daemon as a whole.
//!   One for a folder above it leaves it open, as it does for a session.
//! - **A `"deny"` whose path has a link or `..` in it, or can't be looked at,** does the same, wherever it leads. So does one
//!   that names a folder around the shared one in another spelling. Piton doesn't work out what they close: it says which line
//!   to change.
//!
//! Which folder a path names is asked of the disk, by its identity there ([`Shared`]), and never decided by the text: a disk
//! takes more spellings for one name than letters in another case. The caller makes sure that the folders on the way stay as they are
//! meanwhile (`work_files::read`).
//!
//! The credential paths every sandbox closes (`policy::nono_denies`) aren't the user's to change, and in many homes they're
//! links into a dotfiles repository. So links in them stop nothing, unless one leads into the shared folder or to a folder
//! around it. No session can bring that about: it can't change those paths, and what it could move from there into the
//! shared folder it could read by itself.

use std::{
    collections::VecDeque,
    ffi::OsString,
    io::ErrorKind::{NotADirectory, NotFound},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use super::{SandboxError, policy, resolve::expand_grant};
use crate::{
    config::{ConfigError, FileAccess, KeptGrants, LOCAL_DIR, Paths, resolve_launch},
    launch::Env,
    project::place::CheckoutPlace,
};

/// Why the daemon reads nothing in a project's shared folder.
#[derive(Debug, thiserror::Error)]
pub enum SharedFolderClosed {
    /// Only the file is named. What's wrong in it may be a line of it, and this is told to a session, which may not be able to
    /// read that file.
    #[error(
        "the settings file {} can't be used, so Piton reads no work files in this project. `piton config check` says what's \
         wrong with it",
        file.display()
    )]
    Config { file: PathBuf },
    #[error(transparent)]
    Entry(#[from] SandboxError),
    #[error("{line}, {why}, so Piton reads no work files in this project. {}", why.remedy())]
    Deny { line: DenyLine, why: DenyDoubt },
    #[error(
        "{} holds logins and leads to {}, in or around the project's shared folder, so Piton reads no work files in this \
         project. Move them elsewhere",
        path.display(),
        leads_to.display()
    )]
    Credentials { path: PathBuf, leads_to: PathBuf },
}

/// A `"deny"` as the user finds it: the entry as written, and its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyLine {
    pub entry: String,
    pub file: PathBuf,
}

impl From<ConfigError> for SharedFolderClosed {
    fn from(error: ConfigError) -> Self {
        let file = match error {
            ConfigError::Read { path, .. }
            | ConfigError::Invalid { path, .. }
            | ConfigError::ProjectOnly { path, .. }
            | ConfigError::GlobalOnly { path, .. }
            | ConfigError::LocalOnly { path, .. }
            | ConfigError::NotInProjectConfig { path, .. }
            | ConfigError::NotTheUsersOwn { path, .. }
            | ConfigError::Conflict { path, .. } => path,
            ConfigError::GitNotRun(not_run) => not_run.file,
        };
        SharedFolderClosed::Config { file }
    }
}

impl std::fmt::Display for DenyLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "\"{}\" = \"deny\" in {}", self.entry, self.file.display())
    }
}

/// What about a `"deny"` stops the reading.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DenyDoubt {
    #[error("closes something in the project's shared folder")]
    Inside,
    #[error("goes through the link {}", link.display())]
    Link {
        link: PathBuf,
        /// Where the entry leads now, when it leads anywhere: only to show.
        real: Option<PathBuf>,
    },
    #[error("has `..` in its path")]
    Parent,
    #[error("names the variable ${var}, which isn't set for the daemon")]
    Unset { var: String },
    /// What the variable holds isn't said: this is told to a session.
    #[error("doesn't come to a full path")]
    NotAbsolute,
    #[error("names a folder of this project in another spelling")]
    Spelling { usual: PathBuf },
    #[error("can't be checked ({}: {message})", at.display())]
    Unreadable { at: PathBuf, message: String },
}

impl DenyDoubt {
    fn remedy(&self) -> String {
        match self {
            DenyDoubt::Inside => "Keep what's private outside that folder, and remove the line".into(),
            DenyDoubt::Link { real: Some(real), .. } => {
                format!("Write the real folder there instead: \"{}\" = \"deny\"", real.display())
            }
            DenyDoubt::Link { real: None, .. } => {
                "The link leads nowhere: write the real folder, or remove the line".into()
            }
            DenyDoubt::Parent => "Write the path without it".into(),
            DenyDoubt::Unset { .. } => "Set it where the daemon gets its environment, or write the path out".into(),
            DenyDoubt::NotAbsolute => "Write the whole path, from `/` or `~`".into(),
            DenyDoubt::Spelling { usual } => format!("Write it as \"{}\"", usual.display()),
            DenyDoubt::Unreadable { .. } => "Make it readable, or remove the line".into(),
        }
    }
}

/// Whether every session can read all of the shared folder of `place`'s project, as the configuration is now. A committed
/// entry counts like the user's own. `env` is the daemon's environment, for entries that name a variable.
pub fn shared_folder_is_open(place: &CheckoutPlace, paths: &Paths, env: &Env) -> Result<(), SharedFolderClosed> {
    let config = resolve_launch(&place.workspace(), paths, &KeptGrants::none())?;
    let shared = Shared::of(&config.source);
    for (key, entry) in &config.sandbox.filesystem {
        match entry.value {
            FileAccess::Read | FileAccess::Write => continue,
            FileAccess::Deny => {}
        }
        let why = match expand_grant(key.as_str(), &paths.home, env) {
            Ok(path) => doubt(&path, &shared),
            Err(SandboxError::UnsetVariable { var, .. }) => Some(DenyDoubt::Unset { var }),
            // The last three are a launch's own: expanding an entry never gives them.
            Err(
                SandboxError::NotAbsolute { .. }
                | SandboxError::AgentDir { .. }
                | SandboxError::Widening { .. }
                | SandboxError::UnknownGitDir { .. },
            ) => Some(DenyDoubt::NotAbsolute),
        };
        if let Some(why) = why {
            let line = DenyLine {
                entry: key.as_str().into(),
                file: entry.file.clone(),
            };
            return Err(SharedFolderClosed::Deny { line, why });
        }
    }
    for (path, _) in policy::nono_denies() {
        let path = expand_grant(&path, &paths.home, env)?;
        // Not followed any further once it's in the shared folder, where a session can swap what's there.
        let outside = |link: &Path| shared.relation(link) != Relation::Inside;
        let leads_to = match walk(&path, outside) {
            Ok(Walked::To(real) | Walked::StoppedAt { rest: real, .. }) => real,
            // It leads nowhere the daemon could read either.
            Err(_) => continue,
        };
        let concerns = match shared.relation(&leads_to) {
            Relation::Inside => true,
            Relation::Around { .. } => leads_to != path,
            Relation::Elsewhere => false,
        };
        if concerns {
            return Err(SharedFolderClosed::Credentials { path, leads_to });
        }
    }
    Ok(())
}

/// What about a `"deny"` for `path` stops the reading; none when it plainly closes nothing in `shared`.
fn doubt(path: &Path, shared: &Shared) -> Option<DenyDoubt> {
    if path.components().any(|component| component == Component::ParentDir) {
        return Some(DenyDoubt::Parent);
    }
    match walk(path, |_| false) {
        Ok(Walked::To(_)) => {}
        Ok(Walked::StoppedAt { link, .. }) => {
            return Some(DenyDoubt::Link {
                link,
                real: std::fs::canonicalize(path).ok(),
            });
        }
        Err((at, message)) => return Some(DenyDoubt::Unreadable { at, message }),
    }
    match shared.relation(path) {
        Relation::Inside => Some(DenyDoubt::Inside),
        Relation::Around { usual } if same_text(path, &usual) => None,
        Relation::Around { usual } => Some(DenyDoubt::Spelling { usual }),
        Relation::Elsewhere => None,
    }
}

/// A project's shared folder, with every folder on its way: each path from `/` down to it, and which one it is on disk. One
/// that isn't there has none.
struct Shared {
    way: Vec<(PathBuf, Option<Identity>)>,
}

/// Which file or folder it is on disk: its volume and number, whatever it's called.
type Identity = (u64, u64);

/// Where a path is, as seen from the shared folder.
#[derive(Debug, PartialEq, Eq)]
enum Relation {
    /// It's the shared folder, or in it.
    Inside,
    /// It's a folder the shared one is in, whose path is usually written `usual`.
    Around {
        usual: PathBuf,
    },
    Elsewhere,
}

impl Shared {
    fn of(source: &Path) -> Self {
        let folder = source.join(LOCAL_DIR);
        let mut way: Vec<_> = folder
            .ancestors()
            .map(|path| (path.to_path_buf(), on_disk(path)))
            .collect();
        way.reverse();
        Self { way }
    }

    /// Where `path` is. The last folder on it that's also on the shared one's way decides, by what it is on disk. Below that,
    /// where one of the two isn't there, names are compared: `.piton` and `.local`, which have no spelling but their case.
    fn relation(&self, path: &Path) -> Relation {
        let mut found = None;
        for (left, folder) in path.ancestors().enumerate() {
            let Some(identity) = on_disk(folder) else { continue };
            if let Some(at) = self.way.iter().position(|(_, other)| *other == Some(identity)) {
                found = Some((at, left));
                break;
            }
        }
        let Some((at, left)) = found else {
            return Relation::Elsewhere;
        };
        let names = |path: &Path| -> Vec<OsString> { path.iter().map(OsString::from).collect() };
        let below = names(path).split_off(path.iter().count() - left);
        let (shared, _) = &self.way[self.way.len() - 1];
        let expected = names(shared).split_off(at + 1);
        let same = below.iter().zip(&expected).all(|(a, b)| a.eq_ignore_ascii_case(b));
        match (same, below.len() < expected.len()) {
            (false, _) => Relation::Elsewhere,
            (true, false) => Relation::Inside,
            (true, true) => Relation::Around {
                usual: self.way[at + below.len()].0.clone(),
            },
        }
    }
}

fn on_disk(path: &Path) -> Option<Identity> {
    let found = std::fs::symlink_metadata(path).ok()?;
    Some((found.dev(), found.ino()))
}

/// Whether two paths are written alike, but for the case of plain letters.
fn same_text(a: &Path, b: &Path) -> bool {
    a.iter().count() == b.iter().count() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Where a path leads.
enum Walked {
    /// Through no link, or only through some that could be followed. What isn't there is kept as written.
    To(PathBuf),
    /// At `link`, which wasn't followed. `rest` is the link with the rest of the path.
    StoppedAt { link: PathBuf, rest: PathBuf },
}

/// More links than any real path has: a loop.
const MAX_LINKS: usize = 40;

/// Goes along `path` (absolute) one name at a time and follows a link when `may_follow` says so. An error is what couldn't
/// be looked at, and why.
fn walk(path: &Path, may_follow: impl Fn(&Path) -> bool) -> Result<Walked, (PathBuf, String)> {
    let mut left = names(path);
    let mut current = PathBuf::from("/");
    let mut followed = 0;
    while let Some(name) = left.pop_front() {
        if name == ".." {
            current.pop();
            continue;
        }
        current.push(name);
        let failed = |e: std::io::Error| (current.clone(), e.to_string());
        let found = match std::fs::symlink_metadata(&current) {
            Ok(found) => found,
            // Nor is anything below it. That's looked at all the same, for a `..`.
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => continue,
            Err(e) => return Err(failed(e)),
        };
        if !found.file_type().is_symlink() {
            continue;
        }
        if !may_follow(&current) {
            let mut rest = current.clone();
            rest.extend(left);
            return Ok(Walked::StoppedAt { link: current, rest });
        }
        followed += 1;
        if followed > MAX_LINKS {
            return Err((current, "too many links".into()));
        }
        let target = std::fs::read_link(&current).map_err(failed)?;
        current.pop();
        if target.is_absolute() {
            current = PathBuf::from("/");
        }
        let mut ahead = names(&target);
        ahead.append(&mut left);
        left = ahead;
    }
    Ok(Walked::To(current))
}

fn names(path: &Path) -> VecDeque<OsString> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some(OsString::from("..")),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        home: PathBuf,
        repo: PathBuf,
    }

    impl Fixture {
        /// The user's own `config.toml`, and the repository's committed one: their `[sandbox.filesystem]` lines.
        fn new(global: &str, committed: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = std::fs::canonicalize(dir.path()).unwrap();
            let repo = home.join("p/caf\u{e9}");
            std::fs::create_dir_all(home.join("config")).unwrap();
            std::fs::create_dir_all(repo.join(LOCAL_DIR).join("work/P-1")).unwrap();
            let table = |lines: &str| format!("[sandbox.filesystem]\n{lines}\n");
            std::fs::write(home.join("config/config.toml"), table(global)).unwrap();
            std::fs::write(repo.join(".piton/config.toml"), table(committed)).unwrap();
            Self { _dir: dir, home, repo }
        }

        fn asked(&self) -> Result<(), SharedFolderClosed> {
            let paths = Paths {
                home: self.home.clone(),
                global: self.home.join("config"),
            };
            let place = CheckoutPlace::kept_source(&self.repo).unwrap();
            shared_folder_is_open(&place, &paths, &Env::default())
        }

        fn doubt(&self) -> DenyDoubt {
            match self.asked() {
                Err(SharedFolderClosed::Deny { why, .. }) => why,
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_deny_in_the_shared_folder_closes_it() {
        for inside in [
            "~/p/café/.piton/.local",
            "~/p/café/.piton/.local/work/P-1/private",
            "~/p/café/.PITON/.local/not/there",
            // The accent as a letter and a mark.
            "~/p/cafe\u{301}/.piton/.local/x",
            "~/P/CAFÉ/.piton/.local/work/P-1/x",
        ] {
            let line = format!("\"{inside}\" = \"deny\"");
            assert_eq!(Fixture::new(&line, "").doubt(), DenyDoubt::Inside, "{inside}");
            assert_eq!(
                Fixture::new("", &line).doubt(),
                DenyDoubt::Inside,
                "{inside}, committed"
            );
            // No other entry changes that.
            let opened = format!("{line}\n\"{inside}/a\" = \"read\"\n\"~/p/café/.piton/.local/work\" = \"write\"");
            assert_eq!(Fixture::new(&opened, "").doubt(), DenyDoubt::Inside, "{inside}, opened");
        }
    }

    /// A deny counts from every file a project's settings are read from, whosever it is.
    #[test]
    fn a_deny_in_any_settings_file_counts() {
        for file in [
            "config/config.local.toml",
            "p/.piton/config.toml",
            "p/café/.piton/config.local.toml",
        ] {
            let f = Fixture::new("", "");
            assert!(f.asked().is_ok(), "{file}");
            let file = f.home.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "[sandbox.filesystem]\n\"~/p/café/.piton/.local/x\" = \"deny\"\n").unwrap();
            assert_eq!(f.doubt(), DenyDoubt::Inside, "{}", file.display());
        }
    }

    #[test]
    fn a_deny_elsewhere_leaves_it_open() {
        for elsewhere in [
            "~/p",
            "~/p/café",
            "~/p/café/.piton/.localx",
            "~/p/café/src",
            "~/secrets",
            "/usr",
        ] {
            assert!(
                Fixture::new(&format!("\"{elsewhere}\" = \"deny\""), "").asked().is_ok(),
                "{elsewhere}"
            );
        }
        // Only a deny is looked at: an entry that opens may go through a link.
        let f = Fixture::new("\"~/link\" = \"read\"", "");
        symlink("/usr", f.home.join("link")).unwrap();
        assert!(f.asked().is_ok());
    }

    /// Spellings a disk takes for one name, and Rust's lower case doesn't.
    #[test]
    fn a_deny_in_a_spelling_only_the_disk_knows_counts() {
        for (on_disk, written) in [
            ("ΟΔΟΣ1", "οδοσ1"),
            ("ΟΔΟΣ1", "οδος1"),
            ("straße", "STRASSE"),
            ("ﬁn", "fin"),
        ] {
            let project = |lines: &str| {
                let mut f = Fixture::new(lines, "");
                let repo = f.home.join("p").join(on_disk);
                std::fs::rename(&f.repo, &repo).unwrap();
                f.repo = repo;
                f
            };
            let f = project(&format!("\"~/p/{written}/.piton/.local/work/P-1/private\" = \"deny\""));
            if !f.home.join("p").join(written).exists() {
                // This disk tells the two apart, so the entry is for another folder.
                continue;
            }
            assert_eq!(f.doubt(), DenyDoubt::Inside, "{written}");
            // Around the shared folder, a session's sandbox may take it for closed: it's to be written as usual.
            let f = project(&format!("\"~/p/{written}\" = \"deny\""));
            let usual = f.repo.clone();
            assert_eq!(f.doubt(), DenyDoubt::Spelling { usual }, "{written}");
        }
    }

    /// The same folder by another way that has no link in it.
    #[test]
    fn a_deny_by_another_way_to_the_folder_counts() {
        let f = Fixture::new("", "");
        let other = |path: &Path| format!("/System/Volumes/Data{}", path.display());
        if !Path::new(&other(&f.repo)).exists() {
            return;
        }
        let deny = |path: &str| {
            let text = format!("[sandbox.filesystem]\n\"{path}\" = \"deny\"\n");
            std::fs::write(f.home.join("config/config.toml"), text).unwrap();
            f.doubt()
        };
        assert_eq!(deny(&other(&f.repo.join(LOCAL_DIR).join("work"))), DenyDoubt::Inside);
        assert_eq!(deny(&other(&f.repo)), DenyDoubt::Spelling { usual: f.repo.clone() });
    }

    #[test]
    fn a_link_on_the_way_closes_it_wherever_it_leads() {
        for (entry, link) in [
            ("~/link", "link"),
            ("~/links/deeper/link/token", "links/deeper/link"),
            ("~/p/café/link", "p/café/link"),
        ] {
            let f = Fixture::new(&format!("\"{entry}\" = \"deny\""), "");
            assert!(f.asked().is_ok(), "{entry}: nothing is there yet");
            let link = f.home.join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            for target in [f.repo.join(LOCAL_DIR), "/usr".into(), "/nowhere".into(), link.clone()] {
                symlink(&target, &link).unwrap();
                let why = f.doubt();
                assert!(
                    matches!(&why, DenyDoubt::Link { link: found, .. } if *found == link),
                    "{entry}: {why:?}"
                );
                std::fs::remove_file(&link).unwrap();
            }
        }
        // The system's own too.
        assert!(matches!(
            Fixture::new("\"/var/x\" = \"deny\"", "").doubt(),
            DenyDoubt::Link { .. }
        ));
    }

    #[test]
    fn a_path_that_can_t_be_judged_closes_it() {
        let parent = Fixture::new("\"~/p/café/.piton/.local/..\" = \"deny\"", "");
        assert_eq!(parent.doubt(), DenyDoubt::Parent);
        let shut = Fixture::new("\"~/shut/x\" = \"deny\"", "");
        let folder = shut.home.join("shut");
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let why = shut.doubt();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(why, DenyDoubt::Unreadable { .. }), "{why:?}");
        let broken = Fixture::new("= nonsense", "");
        assert!(matches!(broken.asked(), Err(SharedFolderClosed::Config { .. })));
    }

    /// It names the line, its file, and what to do, but never what the variable holds.
    #[test]
    fn an_entry_with_a_variable_that_can_t_be_used_says_so() {
        for (value, problem) in [
            (
                None,
                "names the variable $PITON_X, which isn't set for the daemon, so Piton reads no work files in this project. \
                 Set it where the daemon gets its environment, or write the path out",
            ),
            (
                Some("MARKER"),
                "doesn't come to a full path, so Piton reads no work files in this project. Write the whole path, from `/` \
                 or `~`",
            ),
        ] {
            let f = Fixture::new("\"$PITON_X/x\" = \"deny\"", "");
            let paths = Paths {
                home: f.home.clone(),
                global: f.home.join("config"),
            };
            let env: Env = value
                .map(|v| ("PITON_X".to_string(), v.to_string()))
                .into_iter()
                .collect();
            let place = CheckoutPlace::kept_source(&f.repo).unwrap();
            let said = shared_folder_is_open(&place, &paths, &env).unwrap_err().to_string();
            let file = f.home.join("config/config.toml");
            assert_eq!(
                said,
                format!("\"$PITON_X/x\" = \"deny\" in {}, {problem}", file.display())
            );
        }
    }

    /// Nothing of a settings file is in the message but its path: neither a line that isn't TOML, nor a key or a value.
    #[test]
    fn the_message_quotes_nothing_from_a_settings_file() {
        for text in [
            "marker = MARKER",
            "MARKER",
            "MARKER = 1",
            "[MARKER]\nx = 1",
            "[sandbox]\nprofile = \"MARKER\"",
            "[sandbox.filesystem]\n\"/x\" = \"MARKER\"",
        ] {
            for file in [
                "config/config.toml",
                "p/café/.piton/config.toml",
                "p/café/.piton/config.local.toml",
            ] {
                let f = Fixture::new("", "");
                let file = f.home.join(file);
                std::fs::write(&file, text).unwrap();
                match f.asked() {
                    // A key it doesn't know may only be a warning.
                    Ok(()) => assert!(!text.starts_with("marker ="), "{text}"),
                    Err(refused) => {
                        let said = refused.to_string();
                        assert!(!said.to_lowercase().contains("marker"), "{said}");
                        assert!(said.contains(&file.display().to_string()), "{said}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_message_says_which_line_to_change_and_to_what() {
        let f = Fixture::new("\"~/secrets\" = \"deny\"", "");
        let (link, real) = (f.home.join("secrets"), f.home.join("elsewhere"));
        std::fs::create_dir(&real).unwrap();
        symlink(&real, &link).unwrap();
        let start = format!(
            "\"~/secrets\" = \"deny\" in {}, goes through the link {}, so Piton reads no work files in this project. ",
            f.home.join("config/config.toml").display(),
            link.display()
        );
        let expected = format!(
            "{start}Write the real folder there instead: \"{}\" = \"deny\"",
            real.display()
        );
        assert_eq!(f.asked().unwrap_err().to_string(), expected);
        // One that leads nowhere has no real folder to name.
        std::fs::remove_file(&link).unwrap();
        symlink(&link, &link).unwrap();
        let expected = format!("{start}The link leads nowhere: write the real folder, or remove the line");
        assert_eq!(f.asked().unwrap_err().to_string(), expected);
    }

    /// Dotfiles: `.ssh` and `.config` are links into a repository, also when that repository is the project itself.
    #[test]
    fn a_home_of_links_leaves_it_open() {
        for dotfiles in ["dotfiles", "p/café"] {
            let f = Fixture::new("", "");
            for folder in [".ssh", ".config", ".aws", ".gnupg"] {
                let kept = f.home.join(dotfiles).join(folder);
                std::fs::create_dir_all(&kept).unwrap();
                symlink(&kept, f.home.join(folder)).unwrap();
            }
            assert!(f.asked().is_ok(), "{dotfiles}");
        }
    }

    #[test]
    fn logins_that_lead_into_it_or_around_it_close_it() {
        for target in ["p/café/.piton/.local/logins", "p/café/.piton", "p"] {
            let f = Fixture::new("", "");
            symlink(f.home.join(target), f.home.join(".ssh")).unwrap();
            assert!(
                matches!(f.asked(), Err(SharedFolderClosed::Credentials { .. })),
                "{target}"
            );
        }
        // A session has something else in their place right now.
        let f = Fixture::new("", "");
        let logins = f.repo.join(LOCAL_DIR).join("logins");
        symlink(&logins, f.home.join(".ssh")).unwrap();
        symlink("/usr", &logins).unwrap();
        assert!(matches!(f.asked(), Err(SharedFolderClosed::Credentials { .. })));
    }
}
