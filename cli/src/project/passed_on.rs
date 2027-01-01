//! What of the user's the daemon's Git is given by its name: settings (`depot/login.rs`), `ssh`'s settings (`depot/setups.rs`),
//! and variables (`variables.rs`). Each is sorted by what it names, since a file that can hold a login is closed to what
//! runs in a clone.

/// Names that are passed on, each in one of these.
pub struct PassedOn {
    /// Names no file or folder.
    pub nothing: &'static [&'static str],
    /// Names a file or folder a clone may read: no login belongs there, or the places of one in it are closed by themselves
    /// (`launch/sandbox/git_login.rs`).
    pub files: &'static [&'static str],
    /// Names a file, folder, or socket that can hold a login or sign in: closed to what runs in a clone.
    pub logins: &'static [&'static str],
}

impl PassedOn {
    pub fn has(&self, name: &str) -> bool {
        [self.nothing, self.files, self.logins]
            .iter()
            .any(|names| names.contains(&name))
    }
}

/// Fails for a name that's sorted twice, and for one under `nothing` that sounds like a file and isn't among `only_sound`.
#[cfg(test)]
pub fn check(list: &PassedOn, only_sound: &[&str]) {
    let sounds = [
        "file", "path", "dir", "home", "cert", "info", "sock", "agent", "config", "key", "identity", "cookie",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for name in [list.nothing, list.files, list.logins].concat() {
        assert!(seen.insert(name), "{name} is there twice");
    }
    let suspicious = |name: &&str| sounds.iter().any(|word| name.to_ascii_lowercase().contains(word));
    let found: Vec<&str> = list.nothing.iter().copied().filter(suspicious).collect();
    assert_eq!(found, only_sound, "does it name a file, and can that hold a login?");
}
