//! The addresses of a project's remote as Piton remembered them, kept beside its depot, where no sandbox can write.

use std::{collections::BTreeMap, io, path::Path};

use serde::{Deserialize, Serialize};

/// The file's name in the project's folder.
pub const FILE: &str = "address.json";

/// The addresses of `origin`, as the source's own settings have them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Addresses {
    /// `remote.origin.url`: Git fetches from the first.
    pub fetch: Vec<String>,
    /// `remote.origin.pushurl`; empty when pushes go where fetches do.
    pub push: Vec<String>,
    /// Each initialized submodule's, by its name.
    pub submodules: BTreeMap<String, String>,
    /// Where Git LFS keeps large files, by the setting's key; empty when that follows from `origin`.
    pub large_files: Vec<(String, String)>,
}

/// An address that isn't the one Piton remembered. Shown to the user, who decides about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// Its setting.
    pub setting: String,
    pub kept: Vec<String>,
    pub now: Vec<String>,
}

impl std::fmt::Display for Difference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Whoever wrote it, it stays on its line and hides nothing. None has a login in it: that's refused before.
        let shown = |urls: &[String]| match urls {
            [] => "not set".to_string(),
            urls => urls
                .iter()
                .map(|url| format!("`{}`", url.escape_debug()))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let setting = self.setting.escape_debug();
        write!(
            f,
            "`{setting}` was {} and is {} now",
            shown(&self.kept),
            shown(&self.now)
        )
    }
}

/// What differs from what was remembered.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Differences {
    /// In the project's own addresses, large files' included.
    pub project: Vec<Difference>,
    /// In a submodule's, by its name: changed, or not known before.
    pub submodules: BTreeMap<String, Difference>,
}

impl Differences {
    pub fn all(&self) -> Vec<Difference> {
        self.project.iter().chain(self.submodules.values()).cloned().collect()
    }
}

impl Addresses {
    /// How `now` differs from these. A submodule that's gone is no difference, and its address stays remembered.
    pub fn differences(&self, now: &Addresses) -> Differences {
        let by_key = |all: &Addresses| -> BTreeMap<String, Vec<String>> {
            let mut by_key = BTreeMap::from([
                ("remote.origin.url".to_string(), all.fetch.clone()),
                ("remote.origin.pushurl".to_string(), all.push.clone()),
            ]);
            for (key, url) in &all.large_files {
                by_key.entry(key.clone()).or_default().push(url.clone());
            }
            by_key
        };
        let (kept, present) = (by_key(self), by_key(now));
        let keys: std::collections::BTreeSet<&String> = kept.keys().chain(present.keys()).collect();
        let values = |of: &BTreeMap<String, Vec<String>>, key: &String| of.get(key).cloned().unwrap_or_default();
        let project = keys
            .into_iter()
            .map(|key| Difference {
                setting: key.clone(),
                kept: values(&kept, key),
                now: values(&present, key),
            })
            .filter(|difference| difference.kept != difference.now)
            .collect();
        let submodules = now
            .submodules
            .iter()
            .filter(|(name, url)| self.submodules.get(*name) != Some(*url))
            .map(|(name, url)| {
                let difference = Difference {
                    setting: format!("submodule.{name}.url"),
                    kept: self.submodules.get(name).cloned().into_iter().collect(),
                    now: vec![url.clone()],
                };
                (name.clone(), difference)
            })
            .collect();
        Differences { project, submodules }
    }
}

/// None when nothing was remembered; a file that can't be read or understood is an error, never "nothing".
fn read(file: &Path) -> io::Result<Option<Addresses>> {
    match std::fs::read(file) {
        Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// What's remembered in `file`; when that's nothing, `now` is from here on, and it's `None`. One at a time: an opened
/// project and its launches may come here at once, and the first one's stays.
pub fn or_remember(file: &Path, now: &Addresses) -> io::Result<Option<Addresses>> {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = crate::session::lock(&ONE_AT_A_TIME);
    let known = read(file)?;
    if known.is_none() {
        private(file, &serde_json::to_vec_pretty(now)?)?;
    }
    Ok(known)
}

/// Writes a file only the user can read, whole or not at all.
pub fn private(file: &Path, content: &[u8]) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let new = file.with_extension("new");
    match std::fs::remove_file(&new) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    out.write_all(content)?;
    out.sync_all()?;
    std::fs::rename(&new, file)
}
