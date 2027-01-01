//! Finding the programs the depot runs: Git, what Git starts to reach a remote, `ssh`, and credential helpers. Whoever may
//! change one of them gets the login, so each is found once, by its full path, and refused when agents may write it, a link
//! on the way to it, or a folder one of these is in.

use std::{
    collections::VecDeque,
    ffi::OsString,
    path::{Component, Path, PathBuf},
};

use super::{DepotRefusal, check_closed};
use crate::{agent::canonical_target, launch::Env};

/// The first program called `name` in the absolute folders of `env`'s `PATH`; a path stands for itself.
pub fn first(name: &str, env: &Env) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name)).filter(|file| file.is_absolute() && runs(file));
    }
    let path = env.get("PATH").map(String::as_str).unwrap_or_default();
    path.split(':')
        .filter(|folder| folder.starts_with('/'))
        .map(|folder| Path::new(folder).join(name))
        .find(|file| runs(file))
}

fn runs(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The first `name` in `env`'s `PATH`, refused when agents may change it. Another one later in the `PATH` isn't taken
/// instead: it's not the one the user has.
pub fn found(name: &str, env: &Env, writable: &dyn Fn(&Path) -> bool) -> Result<Option<PathBuf>, DepotRefusal> {
    first(name, env).map(|file| judged(name, file, writable)).transpose()
}

/// `file`, which has to be the program `name` itself, and closed to agents. A link to another program (mise's shims) and a
/// script (asdf's) decide themselves what they run, which then isn't what was looked at.
pub fn judged(name: &str, file: PathBuf, writable: &dyn Fn(&Path) -> bool) -> Result<PathBuf, DepotRefusal> {
    check_closed(&relied_on("Piton", &file), writable)?;
    let itself = canonical_target(&file).file_name().is_some_and(|real| real == name);
    match (itself, kind(&file)) {
        (true, Kind::Compiled) => Ok(file),
        (false, _) | (true, Kind::Apples | Kind::Other) => Err(DepotRefusal::StandIn { file }),
    }
}

/// What a program is, by its own content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Compiled,
    /// Apple's stand-in for a developer tool (`/usr/bin/git`): it starts the one of the selected Xcode or Command Line Tools.
    Apples,
    /// A script, or what can't be read or understood.
    Other,
}

pub fn kind(file: &Path) -> Kind {
    const CHOOSES: &[u8] = b"/libxcselect.dylib";
    match load_commands(file) {
        Ok(all)
            if all
                .iter()
                .any(|one| one.windows(CHOOSES.len()).any(|part| part == CHOOSES)) =>
        {
            Kind::Apples
        }
        Ok(_) => Kind::Compiled,
        Err(_) => Kind::Other,
    }
}

/// The load commands of a compiled program (Mach-O), which name the libraries it's linked with: one for each kind of
/// processor it's for.
fn load_commands(file: &Path) -> std::io::Result<Vec<Vec<u8>>> {
    use std::os::unix::fs::FileExt;
    /// More than any program has: another kind of file begins the same way.
    const PROCESSORS: u32 = 16;
    const LIMIT: u32 = 1 << 20;
    let unknown = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    let program = std::fs::File::open(file)?;
    let four = |at: u64| -> std::io::Result<[u8; 4]> {
        let mut bytes = [0; 4];
        program.read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    };
    let big = |at: u64| four(at).map(|bytes| u64::from(u32::from_be_bytes(bytes)));
    let several = |offset: &dyn Fn(u64) -> std::io::Result<u64>| -> std::io::Result<Vec<u64>> {
        match u32::from_be_bytes(four(4)?) {
            count @ 1..=PROCESSORS => (0..u64::from(count)).map(offset).collect(),
            _ => Err(unknown()),
        }
    };
    let starts = match u32::from_be_bytes(four(0)?) {
        0xcafe_babe => several(&|n| big(8 + n * 20 + 8))?,
        0xcafe_babf => several(&|n| Ok((big(8 + n * 32 + 8)? << 32) | big(8 + n * 32 + 12)?))?,
        _ => vec![0],
    };
    let commands = |start: u64| -> std::io::Result<Vec<u8>> {
        let header = match u32::from_be_bytes(four(start)?) {
            0xcffa_edfe => 32,
            0xcefa_edfe => 28,
            _ => return Err(unknown()),
        };
        let size = u32::from_le_bytes(four(start + 20)?);
        if size > LIMIT {
            return Err(unknown());
        }
        let mut commands = vec![0; size as usize];
        program.read_exact_at(&mut commands, start + header)?;
        Ok(commands)
    };
    starts.into_iter().map(commands).collect()
}

/// The user's Git, by its full path. Apple's `/usr/bin/git` only chooses an installed one: that one is found here, looked at
/// like any other, and run.
pub fn git(env: &Env, writable: &dyn Fn(&Path) -> bool) -> Result<PathBuf, GitRefusal> {
    let first = first("git", env).ok_or_else(|| GitRefusal::NotFound("there's no `git` in the `PATH`".into()))?;
    check_closed(&relied_on("Piton", &first), writable)?;
    let file = match kind(&first) {
        Kind::Apples => selected_by_the_user().map_err(|why| {
            GitRefusal::NotFound(format!(
                "{} stands for the Git of Xcode or its Command Line Tools, and that one can't be found: {why}",
                first.display()
            ))
        })?,
        Kind::Compiled | Kind::Other => first,
    };
    Ok(judged("git", file, writable)?)
}

/// Why there's no Git to run.
#[derive(Debug)]
pub enum GitRefusal {
    NotFound(String),
    Refused(DepotRefusal),
}

impl From<DepotRefusal> for GitRefusal {
    fn from(refusal: DepotRefusal) -> Self {
        GitRefusal::Refused(refusal)
    }
}

/// The `git` of the developer folder the user selected (`xcode-select`): Xcode's or the Command Line Tools'.
fn selected_by_the_user() -> Result<PathBuf, String> {
    // Without variables: `DEVELOPER_DIR` would answer for it.
    let out = crate::processes::command("/usr/bin/xcode-select")
        .arg("-p")
        .env_clear()
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    match out.status.success() {
        true => git_of(Path::new(String::from_utf8_lossy(&out.stdout).trim())),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

fn git_of(developer_folder: &Path) -> Result<PathBuf, String> {
    let git = developer_folder.join("usr/bin/git");
    match git.is_absolute() && runs(&git) {
        true => Ok(git),
        false => Err(format!("there's none at {}", git.display())),
    }
}

/// What agents mustn't write for the program `file`, which `by` runs: itself, each link on the way, and their folders.
pub fn relied_on(by: &str, file: &Path) -> Vec<DepotRefusal> {
    let mut paths = on_the_way(file);
    for folder in paths.clone().iter().filter_map(|path| path.parent()) {
        if !paths.iter().any(|path| path == folder) {
            paths.push(folder.to_path_buf());
        }
    }
    let refusal = |file| DepotRefusal::WritableProgram { by: by.into(), file };
    paths.into_iter().map(refusal).collect()
}

/// More links than this lead nowhere.
const LINKS: usize = 40;

/// `path` as it's written, each link on the way, and where it ends. What isn't there yet is where it would be.
pub fn on_the_way(path: &Path) -> Vec<PathBuf> {
    let names = |path: &Path| -> VecDeque<OsString> {
        let named = path.components().filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some("..".into()),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        });
        named.collect()
    };
    let mut all = vec![path.to_path_buf()];
    let mut add = |path: PathBuf| {
        if !all.contains(&path) {
            all.push(path);
        }
    };
    let whole = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let (mut real, mut rest, mut links) = (PathBuf::from("/"), names(&whole), 0);
    while let Some(name) = rest.pop_front() {
        if name == ".." {
            real.pop();
            continue;
        }
        let at = real.join(&name);
        match std::fs::read_link(&at) {
            Ok(to) if links < LINKS => {
                links += 1;
                add(at);
                if to.is_absolute() {
                    real = PathBuf::from("/");
                }
                let mut way = names(&to);
                way.append(&mut rest);
                rest = way;
            }
            Ok(_) | Err(_) => real = at,
        }
    }
    add(real);
    all
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn program(file: &Path) {
        std::fs::copy("/usr/bin/true", file).unwrap();
    }

    #[test]
    fn every_way_to_change_a_program_counts() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for folder in ["project/bin", "closed", "real"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        program(&root.join("real/git"));
        program(&root.join("project/bin/git"));
        let agents = |file: &Path| file.starts_with(root.join("project"));
        let find = |folder: &str| {
            let env = [("PATH".to_string(), format!("relative:{}", root.join(folder).display()))].into();
            found("git", &env, &agents)
        };
        assert_eq!(find("real"), Ok(Some(root.join("real/git"))));
        assert!(matches!(find("project/bin"), Err(DepotRefusal::WritableProgram { .. })));
        // A folder that's a link into the project.
        symlink(root.join("project/bin"), root.join("linked")).unwrap();
        assert!(matches!(find("linked"), Err(DepotRefusal::WritableProgram { .. })));
        // A program that is, in a closed folder.
        symlink("../project/bin/git", root.join("closed/git")).unwrap();
        assert!(matches!(find("closed"), Err(DepotRefusal::WritableProgram { .. })));
        // One that only goes through the project, and ends outside it.
        symlink(root.join("real/git"), root.join("project/hop")).unwrap();
        std::fs::remove_file(root.join("closed/git")).unwrap();
        symlink(root.join("project/hop"), root.join("closed/git")).unwrap();
        let refused = find("closed").unwrap_err();
        // Named as the user finds it.
        let named = root.join("closed/git");
        assert!(
            matches!(&refused, DepotRefusal::WritableProgram { file, .. } if *file == named),
            "{refused:?}"
        );
        // Another program under that name, which decides itself what runs.
        program(&root.join("real/manager"));
        std::fs::remove_file(root.join("closed/git")).unwrap();
        symlink(root.join("real/manager"), root.join("closed/git")).unwrap();
        assert!(matches!(find("closed"), Err(DepotRefusal::StandIn { .. })));
        // A script does too.
        std::fs::remove_file(root.join("closed/git")).unwrap();
        for text in ["#!/usr/bin/env bash\nexec asdf exec git \"$@\"\n", "exec git\n"] {
            std::fs::write(root.join("closed/git"), text).unwrap();
            std::fs::set_permissions(root.join("closed/git"), std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(matches!(find("closed"), Err(DepotRefusal::StandIn { .. })), "{text}");
        }
        assert_eq!(find("nowhere"), Ok(None));
    }

    /// Apple's stand-ins are told from real programs by what they're linked with, and never taken for one.
    #[test]
    fn apples_stand_ins_are_recognized() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for stand_in in ["/usr/bin/git", "/usr/bin/git-upload-pack", "/usr/bin/clang"] {
            assert_eq!(kind(Path::new(stand_in)), Kind::Apples, "{stand_in}");
        }
        for program in ["/usr/bin/true", "/usr/bin/ssh"] {
            assert_eq!(kind(Path::new(program)), Kind::Compiled, "{program}");
        }
        // Another name or folder doesn't hide one.
        for name in ["git", "gh", "git-lfs"] {
            std::fs::copy("/usr/bin/git", root.join(name)).unwrap();
            let refused = judged(name, root.join(name), &|_| false);
            assert!(
                matches!(refused, Err(DepotRefusal::StandIn { .. })),
                "{name}: {refused:?}"
            );
        }
        // What can't be understood is no program: cut off, empty, or of another kind that begins the same way.
        let whole = std::fs::read("/usr/bin/git").unwrap();
        for (content, case) in [
            (&whole[..40], "cut off"),
            (&[][..], "empty"),
            (&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0x3d, 0, 1][..], "a Java class"),
            (b"#!/bin/sh\n", "a script"),
        ] {
            std::fs::write(root.join("odd"), content).unwrap();
            assert_eq!(kind(&root.join("odd")), Kind::Other, "{case}");
        }
        assert_eq!(kind(&root.join("nowhere")), Kind::Other);
        // Xcode's and the Command Line Tools' own, where they're installed.
        let mut tried = 0;
        for folder in [
            "/Applications/Xcode.app/Contents/Developer",
            "/Library/Developer/CommandLineTools",
        ] {
            let git = Path::new(folder).join("usr/bin/git");
            if git.exists() {
                assert_eq!(git_of(Path::new(folder)), Ok(git.clone()));
                assert_eq!(judged("git", git.clone(), &|_| false), Ok(git));
                tried += 1;
            }
        }
        assert!(tried > 0, "neither is installed");
        for folder in [&root, Path::new("")] {
            assert!(git_of(folder).is_err(), "{}", folder.display());
        }
    }

    #[test]
    fn a_ring_of_links_ends() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        symlink(root.join("b"), root.join("a")).unwrap();
        symlink(root.join("a"), root.join("b")).unwrap();
        let way = on_the_way(&root.join("a"));
        assert!(
            way.contains(&root.join("a")) && way.contains(&root.join("b")),
            "{way:?}"
        );
        assert_eq!(on_the_way(&root.join("new/file")).last(), Some(&root.join("new/file")));
    }
}
