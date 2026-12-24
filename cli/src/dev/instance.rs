//! The dev instance's folder: what it holds, and the configuration its daemon runs with. Everything of the instance is
//! in here, so recreating the folder starts it over, and nothing of the installed Piton's is read or changed.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use serde_json::json;

use crate::config::{
    IntegrationTable, Paths, Preset, dev_root, dev_state_dir, home, tables::notifications::NotificationsTable,
};

/// Marks a folder as a dev instance's: only a marked folder is ever deleted.
const MARKER: &str = ".piton-dev";
/// The port Piton Dev on a phone or an iPad reaches the daemon on: PitonKit's `Instance` has the same. The installed
/// daemon's default is 7357.
pub(super) const PORT: u16 = 7358;
/// The longest Unix socket path macOS takes, in bytes.
const SOCKET_MAX: usize = 103;

#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    #[error("{} isn't a dev instance's folder (no {MARKER} in it), so it isn't replaced", root.display())]
    NotAnInstance { root: PathBuf },
    #[error("{} is too long for a socket's path ({} bytes; the limit is {SOCKET_MAX})", socket.display(), socket.as_os_str().len())]
    SocketTooLong { socket: PathBuf },
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error("can't write the dev configuration: {0}")]
    Config(String),
}

/// `path`'s failure, for `map_err`.
pub(super) fn io(path: &Path) -> impl FnOnce(std::io::Error) -> InstanceError + '_ {
    move |source| InstanceError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// What the instance's configuration takes from the user's own global tier: only what this Mac's setup needs to work.
#[derive(Debug, Default)]
pub struct UsersSettings {
    /// The sandbox presets their pi packages need.
    pub presets: Vec<Preset>,
    /// Whether Tailscale is used, and how it's run.
    pub tailscale: IntegrationTable,
    /// Piton Dev's own push key (`[development.apns]`), never the installed apps'.
    pub notifications: NotificationsTable,
    /// Their fnox files in Piton's folder, where that key's secret may be named (never its value).
    pub fnox: Vec<PathBuf>,
}

/// The fnox files Piton's global folder may hold.
pub(super) const FNOX_FILES: [&str; 2] = ["fnox.toml", "fnox.local.toml"];

/// Where a dev instance keeps everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    root: PathBuf,
}

impl Instance {
    /// The host's one dev instance, or the one in `root` (tests).
    pub fn at(root: Option<PathBuf>) -> Self {
        Self {
            root: root.unwrap_or_else(|| dev_root(&home())),
        }
    }

    pub fn state(&self) -> PathBuf {
        dev_state_dir(&self.root)
    }

    pub fn socket(&self) -> PathBuf {
        self.state().join("piton.sock")
    }

    /// The `piton` its daemon runs as: a copy, so a build in the checkout never swaps the helper of a running daemon,
    /// and at one path whichever checkout it's from, so a firewall's rule for it keeps matching.
    pub fn binary(&self) -> PathBuf {
        self.root.join("bin/piton")
    }

    /// The global tier its daemon reads.
    pub fn config(&self) -> PathBuf {
        self.root.join("config")
    }

    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn log(&self) -> PathBuf {
        self.logs().join("daemon/current.log")
    }

    /// pi's session files, apart from the user's own.
    pub fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
    }

    /// The seed's projects, and their workers beside them.
    pub fn projects(&self) -> PathBuf {
        self.root.join("projects")
    }

    /// The projects' bare `origin`s, outside the apps' roots.
    pub fn remotes(&self) -> PathBuf {
        self.root.join("remotes")
    }

    pub fn paths(&self) -> Paths {
        Paths {
            home: home(),
            global: self.config(),
        }
    }

    /// Whether the folder can be replaced: it's absent, empty, or an instance's.
    pub fn check(&self) -> Result<(), InstanceError> {
        let socket = self.socket();
        if socket.as_os_str().len() > SOCKET_MAX {
            return Err(InstanceError::SocketTooLong { socket });
        }
        let mut entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(io(&self.root)(e)),
        };
        match entries.next().is_none() || self.root.join(MARKER).is_file() {
            true => Ok(()),
            false => Err(InstanceError::NotAnInstance {
                root: self.root.clone(),
            }),
        }
    }

    /// Deletes what an earlier start left and makes the folders empty again, readable by the user alone.
    pub fn recreate(&mut self) -> Result<(), InstanceError> {
        self.check()?;
        match std::fs::remove_dir_all(&self.root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(&self.root)(e)),
        }
        std::fs::create_dir_all(&self.root).map_err(io(&self.root))?;
        // The marker first: a start that fails from here on leaves a folder the next one may replace.
        let marker = self.root.join(MARKER);
        std::fs::write(&marker, "Piton's dev instance: `mise run dev` deletes this folder.\n").map_err(io(&marker))?;
        std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700)).map_err(io(&self.root))?;
        // Real from here on: projects and their sessions are recorded by real paths.
        self.root = std::fs::canonicalize(&self.root).map_err(io(&self.root))?;
        for folder in [
            self.root.join("bin"),
            self.state(),
            self.config(),
            self.logs(),
            self.sessions(),
            self.projects(),
            self.remotes(),
        ] {
            std::fs::create_dir_all(&folder).map_err(io(&folder))?;
        }
        Ok(())
    }

    /// Writes the global tier: `package` is the checkout's pi package, `model` the scripted model's extension, `users`
    /// what's taken from the user's own.
    pub fn configure(&self, package: &Path, model: &Path, users: &UsersSettings) -> Result<(), InstanceError> {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut tailscale = json!({ "port": PORT });
        if let Some(enabled) = users.tailscale.enabled {
            tailscale["enabled"] = json!(enabled);
        }
        if let Some(command) = &users.tailscale.command {
            tailscale["command"] = json!(command);
        }
        let host = json!({
            "projects": { "folders": [text(&self.projects())] },
            "daemon": { "keep_awake": false },
            "logging": { "file": text(&self.log()) },
            "development": { "socket": text(&self.socket()) },
            "pi": { "package": text(package), "args": ["-e", text(model)] },
            "integrations": { "tailscale": tailscale },
            "notifications": users.notifications,
        });
        // pi writes its session files outside its agent directory here. Permissions are Piton's defaults, but for the
        // scripted model's own tools and `sleep`, so a seed's live session reaches the state it was written for.
        // The presets go with pi's agent directory, which is the user's: a package there that needs one (pi-claude-code
        // runs `claude` at every start) would be blocked, and ask, in every session.
        let project = json!({
            "sandbox": { "presets": users.presets, "filesystem": { text(&self.sessions()): "write" } },
            "tools": { "permissions": { "allow": ["faux_*", "bash(sleep *)"] } },
        });
        for (name, table) in [("config.host.toml", host), ("config.toml", project)] {
            let path = self.config().join(name);
            let text = toml::to_string(&table).map_err(|e| InstanceError::Config(e.to_string()))?;
            std::fs::write(&path, text).map_err(io(&path))?;
        }
        for file in &users.fnox {
            // Its text, not a link: the instance never points at the user's own files.
            let text = std::fs::read(file).map_err(io(file))?;
            let path = self.config().join(file.file_name().unwrap_or_default());
            std::fs::write(&path, text).map_err(io(&path))?;
        }
        Ok(())
    }
}
