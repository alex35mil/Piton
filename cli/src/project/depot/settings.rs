//! The user's Git settings as Git lists them, and the one file of settings the depot's Git gets ([`render`]). Which of them
//! it gets, and what signs in, is `login.rs`'s. That file can be read by the user only, so nothing of it is in a process's
//! environment or arguments.

use std::path::{Path, PathBuf};

use super::setups::Place;
use crate::agent::canonical_target;

/// One setting, as `git config --list` prints it: its key with the section and name in lowercase, and its value, none
/// for a key written alone (Git reads that as true).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub key: String,
    pub value: Option<String>,
}

/// A setting with where Git found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub scope: Scope,
    /// The file it's in, as Git names it; none for one that's in no file.
    pub file: Option<String>,
    pub setting: Setting,
}

/// Whose a setting is, by where Git found it. A file that another one includes has the scope of that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The system's or the user's.
    User,
    /// The repository's own, or one given for a single command.
    Repository,
}

/// Why the user's settings can't be used to sign in.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsRefusal {
    #[error("Git printed settings Piton can't read: {0}")]
    Unreadable(String),
}

/// Where Apple's builds of Git have settings of their own, beside the program `git`.
fn built_in(git: &Path) -> Option<PathBuf> {
    let git = canonical_target(git);
    Some(git.parent()?.parent()?.join("share/git-core/gitconfig"))
}

/// Reads what `git` prints for `config --list --show-scope --show-origin -z`: scope, origin, and `key\nvalue`, each ending
/// in NUL.
pub fn parse(out: &str, git: &Path) -> Result<Vec<Listed>, SettingsRefusal> {
    let built_in = built_in(git);
    let mut parts = out.split_terminator('\0');
    let mut listed = Vec::new();
    while let Some(scope) = parts.next() {
        let (Some(origin), Some(entry)) = (parts.next(), parts.next()) else {
            return Err(SettingsRefusal::Unreadable("the list ends in the middle".into()));
        };
        let scope = match scope {
            "system" | "global" => Scope::User,
            "local" | "worktree" | "command" => Scope::Repository,
            // Apple's Git knows no scope for its own file. They count like the system's.
            "unknown"
                if origin
                    .strip_prefix("file:")
                    .is_some_and(|file| built_in.as_ref() == Some(&canonical_target(Path::new(file)))) =>
            {
                Scope::User
            }
            other => return Err(SettingsRefusal::Unreadable(format!("the scope {other:?}"))),
        };
        let (key, value) = match entry.split_once('\n') {
            Some((key, value)) => (key, Some(value.to_string())),
            None => (entry, None),
        };
        listed.push(Listed {
            scope,
            file: origin.strip_prefix("file:").map(str::to_string),
            setting: Setting {
                key: key.to_string(),
                value,
            },
        });
    }
    Ok(listed)
}

/// The user's settings among `listed`, in their order. Git already followed their includes, so those lines go.
pub fn of_the_user(listed: &[Listed]) -> Vec<Setting> {
    listed
        .iter()
        .filter(|l| match l.scope {
            Scope::User => true,
            Scope::Repository => false,
        })
        .map(|l| l.setting.clone())
        .filter(|s| !s.key.starts_with("include.") && !s.key.starts_with("includeif."))
        .collect()
}

/// `settings` as a Git configuration file.
pub fn render(settings: &[Setting]) -> Result<String, SettingsRefusal> {
    let mut out = String::new();
    for Setting { key, value } in settings {
        let unreadable = || SettingsRefusal::Unreadable(format!("the key {key:?}"));
        let (section, rest) = key.split_once('.').ok_or_else(unreadable)?;
        let (subsection, name) = match rest.rsplit_once('.') {
            Some((subsection, name)) => (Some(subsection), name),
            None => (None, rest),
        };
        let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !plain(section) || !plain(name) || subsection.is_some_and(|s| s.contains(['\n', '\0'])) {
            return Err(unreadable());
        }
        match subsection {
            Some(s) => out.push_str(&format!(
                "[{section} \"{}\"]\n",
                s.replace('\\', "\\\\").replace('"', "\\\"")
            )),
            None => out.push_str(&format!("[{section}]\n")),
        }
        match value {
            Some(value) => {
                let value = value
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n")
                    .replace('\t', "\\t");
                out.push_str(&format!("\t{name} = \"{value}\"\n"));
            }
            None => out.push_str(&format!("\t{name}\n")),
        }
    }
    Ok(out)
}

/// Where `setting` is written, among the user's settings `listed`: Git says the file, and not the line.
pub fn place(listed: &[Listed], setting: &Setting) -> Place {
    let Some(at) = listed.iter().position(|l| l.setting == *setting) else {
        return Place::File("your Git settings".into());
    };
    let Some(file) = &listed[at].file else {
        return Place::File("your Git settings".into());
    };
    let same = |l: &&Listed| l.file.as_ref() == Some(file) && l.setting.key == setting.key;
    let before = listed[..at].iter().filter(same).count();
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let lines = lines_of(&text, &setting.key);
    let file = PathBuf::from(file);
    match lines.get(before) {
        // As many as Git found, or the count means nothing.
        Some(line) if lines.len() == listed.iter().filter(same).count() => Place::Line { file, line: *line },
        Some(_) | None => Place::File(file),
    }
}

/// The lines of a settings file that set `key`.
fn lines_of(text: &str, key: &str) -> Vec<usize> {
    let (mut section, mut found) = (String::new(), Vec::new());
    for (at, line) in text.lines().enumerate() {
        let mut line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            let Some(end) = header.rfind(']') else { continue };
            section = match header[..end].split_once('"') {
                Some((section, name)) => {
                    let name = name
                        .trim_end()
                        .trim_end_matches('"')
                        .replace("\\\"", "\"")
                        .replace("\\\\", "\\");
                    format!("{}.{name}", section.trim().to_ascii_lowercase())
                }
                None => header[..end].trim().to_ascii_lowercase(),
            };
            line = header[end + 1..].trim();
        }
        let name = line
            .split(|c: char| c == '=' || c.is_whitespace())
            .next()
            .unwrap_or_default();
        if !name.is_empty() && format!("{section}.{}", name.to_ascii_lowercase()) == key {
            found.push(at + 1);
        }
    }
    found
}

/// The user's settings among `listed`, with their files seen from `source`.
pub fn listed_by_the_user(listed: Vec<Listed>, source: &Path) -> Vec<Listed> {
    let whose = |l: &Listed| match l.scope {
        Scope::User => true,
        Scope::Repository => false,
    };
    let seen = |mut l: Listed| {
        l.file = l.file.map(|file| source.join(file).to_string_lossy().into_owned());
        l
    };
    listed.into_iter().filter(whose).map(seen).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(key: &str, value: &str) -> Setting {
        Setting {
            key: key.into(),
            value: Some(value.into()),
        }
    }

    fn git(dir: &std::path::Path, args: &[&str], global: &std::path::Path) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", global)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Real Git reads the file as it read the user's own, conditional includes for the source followed, and nothing of
    /// the repository's.
    #[test]
    fn the_file_says_what_the_users_settings_say_for_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (source, global) = (root.join("work/app"), root.join("gitconfig"));
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(root.join("work.cfg"), "[core]\n\tsshCommand = ssh -i ~/.ssh/work\n").unwrap();
        std::fs::write(
            &global,
            format!(
                "[core]\n\tsshCommand = ssh\n[includeIf \"gitdir:{}/work/\"]\n\tpath = work.cfg\n[credential]\n\thelper = a\n\
                 \thelper =\n\thelper = b\n[http]\n\tsslVerify\n[url \"x\\\\y\\\"z\"]\n\tinsteadOf = \"a \\\"b\\\"\\\\c\\td\\ne ; # f \"\n",
                root.display()
            ),
        )
        .unwrap();
        git(&source, &["init", "-q"], &global);
        git(&source, &["config", "core.sshCommand", "the-repository's"], &global);
        let list = ["config", "--list", "--show-scope", "--show-origin", "-z"];
        let users = of_the_user(&parse(&git(&source, &list, &global), Path::new("git")).unwrap());
        assert!(!users.iter().any(|s| s.value.as_deref() == Some("the-repository's")));

        let file = root.join("settings");
        std::fs::write(&file, render(&users).unwrap()).unwrap();
        let elsewhere = root.join("depot.git");
        git(&root, &["init", "-q", "--bare", "depot.git"], &file);
        assert_eq!(
            git(&elsewhere, &["config", "core.sshCommand"], &file).trim(),
            "ssh -i ~/.ssh/work"
        );
        assert_eq!(
            of_the_user(&parse(&git(&elsewhere, &list, &file), Path::new("git")).unwrap()),
            users
        );
    }

    /// The user finds the line, also of one among several.
    #[test]
    fn a_setting_is_found_in_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config").to_string_lossy().into_owned();
        let text = "[credential]\n\thelper = a\n\thelper = b # x\n[Credential \"https://X.invalid\"] Helper = c\n[http]\n\tproxy\n";
        std::fs::write(&file, text).unwrap();
        let listed: Vec<Listed> = [
            ("credential.helper", "a"),
            ("credential.helper", "b"),
            ("credential.https://X.invalid.helper", "c"),
            ("credential.other", "d"),
        ]
        .map(|(key, value)| Listed {
            scope: Scope::User,
            file: Some(file.clone()),
            setting: setting(key, value),
        })
        .into();
        let at = |n: usize| place(&listed, &listed[n].setting);
        let line = |line| Place::Line {
            file: file.clone().into(),
            line,
        };
        assert_eq!([at(0), at(1), at(2)], [line(2), line(3), line(4)]);
        assert_eq!(at(3), Place::File(file.clone().into()));
    }

    #[test]
    fn unreadable_settings_are_refused() {
        let at = Path::new("/x/bin/git");
        assert!(parse("global\0file:/x\0", at).is_err());
        assert!(parse("elsewhere\0file:/x\0a.b\nc\0", at).is_err());
        // Apple's Git and its own file, and no other.
        let own = parse("unknown\0file:/x/share/git-core/gitconfig\0a.b\nc\0", at).unwrap();
        assert_eq!((own.len(), own[0].scope), (1, Scope::User));
        for other in ["file:/y/share/git-core/gitconfig", "file:/x/gitconfig", "command line:"] {
            assert!(parse(&format!("unknown\0{other}\0a.b\nc\0"), at).is_err(), "{other}");
        }
        assert!(render(&[setting("nosection", "x")]).is_err());
        assert!(render(&[setting("a.b\nc.d", "x")]).is_err());
    }
}
