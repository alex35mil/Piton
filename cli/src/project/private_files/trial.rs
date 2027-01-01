//! A trial of a repository's ignore rules: its ignore files on the way to some paths, copied into a temporary folder where
//! those paths' folders are all there. Git is asked there what it would say once they're made, which rule decides, and
//! whether one more line would help. The repository itself isn't touched.
//!
//! A trial never allows a write by itself: what the repository says is asked too ([`Repository::ignores`]).

use std::{
    fmt,
    path::{Path, PathBuf},
};

use super::{
    Exposure, GIT_IGNORE, LOCAL, Layout, LeftOut, Repository, Result, Rules, SETTINGS_RULE, cant_tell, is_folder_name,
    is_local_settings,
};
use crate::{agent::read_bytes, config::PITON_DIR};

/// What makes Git ignore a file that it doesn't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WayOut {
    /// This line at the end of that ignore file: tried.
    Line { line: String, file: PathBuf, place: Place },
    /// None of the lines that were tried.
    NoLine,
}

/// Where the ignore file of a [`WayOut`] is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// On the disk, or it can be made there.
    Here,
    /// Only in Git's index.
    LeftOut(LeftOut),
}

impl fmt::Display for WayOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WayOut::Line {
                line,
                file,
                place: Place::Here,
            } => write!(f, "add `{line}` at the end of {}", file.display()),
            WayOut::Line {
                line,
                file,
                place: Place::LeftOut(left_out),
            } => write!(
                f,
                "{} isn't on the disk: {left_out}, and add `{line}` at its end",
                file.display()
            ),
            WayOut::NoLine => write!(f, "none of the lines Piton tried in an ignore file changes that"),
        }
    }
}

/// A rule that brings something back.
struct BroughtBack {
    rule: String,
    file: PathBuf,
    line: String,
}

pub(super) struct Trial<'a> {
    repository: &'a Repository,
    /// Stands for the repository's top folder.
    root: PathBuf,
}

impl<'a> Trial<'a> {
    pub(super) fn new(repository: &'a Repository, paths: &[&Path]) -> Result<Self> {
        let failed = |e: std::io::Error| cant_tell(&repository.top, format!("its rules can't be tried: {e}"));
        let made = nix::unistd::mkdtemp(&std::env::temp_dir().join("piton-rules-XXXXXX"));
        let mut trial = Self {
            repository,
            root: made.map_err(|e| failed(e.into()))?,
        };
        trial.root = std::fs::canonicalize(&trial.root).map_err(failed)?;
        for path in paths {
            let name = repository.relative(path)?;
            let name = Path::new(&name);
            let folder = match is_folder_name(path) {
                true => name,
                false => name.parent().unwrap_or(Path::new("")),
            };
            std::fs::create_dir_all(trial.root.join(folder)).map_err(failed)?;
            for folder in folder.ancestors() {
                if let OnDisk::File(rules) = on_disk(repository, folder)? {
                    trial.put(folder, &rules).map_err(failed)?;
                }
            }
        }
        Ok(trial)
    }

    /// Whether Git ignores each of `paths` here.
    pub(super) fn ignores(&self, paths: &[&Path]) -> Result<bool> {
        self.ignores_with(paths, None)
    }

    /// The same with [`SETTINGS_RULE`] where every other rule counts over it. So it would help wherever it's added.
    pub(super) fn ignores_by_settings_rule(&self, paths: &[&Path]) -> Result<bool> {
        self.ignores_with(paths, Some(SETTINGS_RULE))
    }

    fn ignores_with(&self, paths: &[&Path], excluded: Option<&str>) -> Result<bool> {
        let file = self.root.join("piton-exclude");
        if let Some(line) = excluded {
            std::fs::write(&file, format!("{line}\n")).map_err(|e| cant_tell(&file, e))?;
        }
        let rules = Rules {
            work_tree: &self.root,
            excludes: excluded.map(|_| file.as_path()),
        };
        Ok(self.repository.ignored(&rules, paths)? == paths.len())
    }

    /// Why Git doesn't ignore one of `paths`, and what would change that.
    pub(super) fn reason(&self, paths: &[&Path]) -> Result<Exposure> {
        let mut refused = None;
        for path in paths {
            if !self.ignores(&[path])? {
                refused = Some(*path);
                break;
            }
        }
        let path = refused.ok_or_else(|| cant_tell(paths[0], "Git's answers differ"))?;
        let (gits_name, brought_back) = self.brought_back(path)?;
        let way_out = Box::new(self.way_out(path, paths, &gits_name)?);
        let path = path.to_path_buf();
        Ok(match (brought_back, self.repository.layout) {
            (Some(BroughtBack { rule, file, line }), Layout::Checkout | Layout::Bare) => Exposure::BroughtBack {
                path,
                rule,
                file,
                line,
                way_out,
            },
            (None, Layout::Checkout) => Exposure::NotIgnored {
                path,
                repository: self.repository.top.clone(),
                way_out,
            },
            (None, Layout::Bare) => Exposure::NotIgnoredByBare {
                path,
                folder: self.repository.top.clone(),
                way_out,
            },
        })
    }

    /// `path` as Git names it when it adds files, and the rule that brings it back, or the nearest folder above that one does.
    fn brought_back(&self, path: &Path) -> Result<(String, Option<BroughtBack>)> {
        let name = self.repository.relative(path)?;
        let name = name.trim_end_matches('/');
        let asked: Vec<PathBuf> = Path::new(name)
            .ancestors()
            .filter(|above| !above.as_os_str().is_empty())
            .map(|above| self.repository.top.join(above))
            .collect();
        let asked: Vec<&Path> = asked.iter().map(PathBuf::as_path).collect();
        let rules = Rules {
            work_tree: &self.root,
            excludes: None,
        };
        let out = self
            .repository
            .check_ignore(&rules, &["--verbose", "--non-matching"], &asked)?;
        // For each: `<file>:<line>:<rule>`, a tab, and the path; the first three empty without a rule.
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let answers: Vec<(&str, &str)> = text.lines().filter_map(|line| line.rsplit_once('\t')).collect();
        if !matches!(out.status.code(), Some(0 | 1)) || answers.len() != asked.len() {
            return Err(cant_tell(path, String::from_utf8_lossy(&out.stderr).trim()));
        }
        let gits_name = answers[0].1.strip_prefix("./").unwrap_or(name).to_string();
        let found = answers.iter().find_map(|(about, _)| bringing_back(about));
        let brought_back = found.map(|(file, line, rule)| {
            let file = Path::new(file);
            let inside = file.strip_prefix(&self.root).unwrap_or(file);
            BroughtBack {
                rule: rule.to_string(),
                // Joining an absolute one gives that.
                file: self.repository.top.join(inside),
                line: line.to_string(),
            }
        });
        Ok((gits_name, brought_back))
    }

    /// The first line that makes Git ignore all of `paths`, each tried: in the top ignore file (for a bare repository, its
    /// exclude file, the only one it has), or in the one of the folder, which counts over all above it.
    fn way_out(&self, path: &Path, paths: &[&Path], gits_name: &str) -> Result<WayOut> {
        let own_name = self.repository.relative(path)?;
        for name in [gits_name, own_name.trim_end_matches('/')] {
            let (folder, patterns) = patterns(name);
            for pattern in patterns {
                let below = match folder.is_empty() {
                    true => format!("/{pattern}"),
                    false => format!("/{}/{pattern}", literal(&folder)),
                };
                let at_the_top = match self.repository.layout {
                    Layout::Checkout => self.in_ignore_file("", &below, paths)?,
                    Layout::Bare => self.ignores_with(paths, Some(&below))?.then(|| WayOut::Line {
                        line: below.clone(),
                        file: self.repository.git_dir.join("info/exclude"),
                        place: Place::Here,
                    }),
                };
                if let Some(way_out) = at_the_top {
                    return Ok(way_out);
                }
                if let Some(way_out) = self.in_ignore_file(&folder, &format!("/{pattern}"), paths)? {
                    return Ok(way_out);
                }
            }
        }
        Ok(WayOut::NoLine)
    }

    /// `line` at the end of the ignore file in `folder`, when that helps.
    fn in_ignore_file(&self, folder: &str, line: &str, paths: &[&Path]) -> Result<Option<WayOut>> {
        let folder = Path::new(folder);
        let file = self.repository.top.join(folder).join(GIT_IGNORE);
        let (before, place) = match on_disk(self.repository, folder)? {
            OnDisk::File(rules) => (rules, Place::Here),
            OnDisk::Missing => match self.repository.leaves_out(&file)? {
                Some(left_out) => {
                    let blob = format!(":{}", self.repository.relative(&file)?);
                    let rules = self.repository.git_bytes(&["cat-file", "blob", &blob])?;
                    (rules, Place::LeftOut(left_out))
                }
                None => (Vec::new(), Place::Here),
            },
            // Git reads none there.
            OnDisk::Other => return Ok(None),
        };
        let mut after = before.clone();
        if !after.is_empty() && !after.ends_with(b"\n") {
            after.push(b'\n');
        }
        after.extend_from_slice(format!("{line}\n").as_bytes());
        let failed = |e| cant_tell(&file, e);
        self.put(folder, &after).map_err(failed)?;
        let helps = self.ignores(paths)?;
        // As it was, for the next one.
        match (&place, before.is_empty()) {
            (Place::Here, false) => self.put(folder, &before).map_err(failed)?,
            (Place::Here, true) | (Place::LeftOut(_), _) => {
                std::fs::remove_file(self.root.join(folder).join(GIT_IGNORE)).map_err(failed)?;
            }
        }
        Ok(helps.then(|| WayOut::Line {
            line: line.to_string(),
            file,
            place,
        }))
    }

    fn put(&self, folder: &Path, rules: &[u8]) -> std::io::Result<()> {
        std::fs::write(self.root.join(folder).join(GIT_IGNORE), rules)
    }
}

impl Drop for Trial<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// What's at an ignore file's place.
enum OnDisk {
    File(Vec<u8>),
    Missing,
    /// A link or a folder, which Git doesn't read rules from.
    Other,
}

fn on_disk(repository: &Repository, folder: &Path) -> Result<OnDisk> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let file = repository.top.join(folder).join(GIT_IGNORE);
    match std::fs::symlink_metadata(&file) {
        Ok(there) if there.is_file() => {
            let read = read_bytes(&repository.top, &file).map_err(|e| cant_tell(&file, e))?;
            Ok(read.map_or(OnDisk::Missing, |(rules, _)| OnDisk::File(rules)))
        }
        Ok(_) => Ok(OnDisk::Other),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => Ok(OnDisk::Missing),
        Err(e) => Err(cant_tell(&file, e)),
    }
}

/// The folder a line for `name` belongs in, and the patterns to try there: the work files' folder as a whole, all local
/// settings, or the file itself.
fn patterns(name: &str) -> (String, Vec<String>) {
    let parts: Vec<&str> = name.split('/').collect();
    let work_files = parts.windows(2).position(|pair| pair == [PITON_DIR, LOCAL]);
    if let Some(at) = work_files {
        return (parts[..=at].join("/"), vec![LOCAL.to_string()]);
    }
    let (file, folder) = parts
        .split_last()
        .map_or((name, &[][..]), |(file, folder)| (*file, folder));
    let mut patterns = vec![literal(file)];
    if folder.last() == Some(&PITON_DIR) && is_local_settings(file.as_ref()) {
        patterns.insert(0, "*.local.*".to_string());
    }
    (folder.join("/"), patterns)
}

/// `name` as a rule that's about nothing else.
fn literal(name: &str) -> String {
    let mut rule = String::new();
    for letter in name.chars() {
        if matches!(letter, '*' | '?' | '[' | '\\') {
            rule.push('\\');
        }
        rule.push(letter);
    }
    // Git drops a space at the end.
    match rule.strip_suffix(' ') {
        Some(start) => format!("{start}\\ "),
        None => rule,
    }
}

/// The file, line, and rule in `<file>:<line>:<rule>`, when the rule brings something back. The file's name can have colons.
fn bringing_back(about: &str) -> Option<(&str, &str, &str)> {
    about.match_indices(':').find_map(|(at, _)| {
        let (line, rule) = about[at + 1..].split_once(':')?;
        let is_line = !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit());
        (is_line && rule.starts_with('!')).then_some((&about[..at], line, rule))
    })
}
