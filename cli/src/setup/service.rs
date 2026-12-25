//! `piton service install|uninstall|status`: the daemon as a launchd user agent (starts at login, restarts on crash).
//!
//! Installing over a running daemon stops it, and a stopping daemon stops every command its sessions run
//! (`crate::processes`): an agent's `piton service install` among them. So launchd does the reload, in a job of its own
//! ([`reload`]), which nothing the daemon stops can end halfway.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use crate::config::home;

pub const LABEL: &str = "com.alex35mil.piton";
const COLLECTOR_LABEL: &str = "com.alex35mil.piton.logs";
const RELOAD_LABEL: &str = "com.alex35mil.piton.reload";

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("can't find the piton executable: {0}")]
    Exe(std::io::Error),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("launchctl {args} failed: {stderr}")]
    Launchctl { args: String, stderr: String },
    #[error("the running daemon didn't exit within {waited}s; check `piton service status` and try again")]
    StillLoaded { waited: u64 },
    #[error("the reload failed: {0}")]
    Reload(String),
    #[error("the reload didn't finish within {waited}s; check `piton service status`")]
    ReloadUnknown { waited: u64 },
}

fn plist_path(label: &str) -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{label}.plist"))
}

fn domain() -> String {
    format!("gui/{}", nix::unistd::getuid())
}

/// Writes the agent's plist and (re)loads it. `exe` is the binary launchd runs; `config_home` is passed as
/// `--config-home` when given.
pub fn install(config_home: Option<&Path>) -> Result<PathBuf, ServiceError> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(ServiceError::Exe)?;
    let mut args = vec![exe.to_string_lossy().into_owned()];
    if let Some(dir) = config_home {
        let dir = std::fs::canonicalize(dir).map_err(|source| ServiceError::Io {
            path: dir.into(),
            source,
        })?;
        args.push("--config-home".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("daemon".into());
    if !loaded(LABEL) {
        return install_agent(LABEL, &args);
    }
    let path = write_agent(LABEL, &args)?;
    reload_through_launchd(&exe)?;
    Ok(path)
}

/// Where the reload job says how it ended: `ok`, or why it failed.
fn reload_result() -> PathBuf {
    home().join(".local/state/piton/reload.result")
}

/// Has launchd run `piton service reload` once, and waits for its result.
fn reload_through_launchd(exe: &Path) -> Result<(), ServiceError> {
    let result = reload_result();
    let plist = result.with_extension("plist");
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| ServiceError::Io { path, source }
    };
    if let Some(dir) = result.parent() {
        std::fs::create_dir_all(dir).map_err(io(dir))?;
    }
    // One that ended without removing itself, and its result.
    unload(RELOAD_LABEL)?;
    match std::fs::remove_file(&result) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&result)(e)),
        Ok(()) | Err(_) => {}
    }
    let args = [exe.to_string_lossy().into_owned(), "service".into(), "reload".into()];
    std::fs::write(&plist, render(RELOAD_LABEL, &args, Path::new("/dev/null"), Runs::Once)).map_err(io(&plist))?;
    eprintln!("piton: reloading the daemon; its sessions stop first…");
    launchctl(&["bootstrap", &domain(), &plist.to_string_lossy()])?;
    let started = std::time::Instant::now();
    while started.elapsed() < RELOAD_TIMEOUT {
        match std::fs::read_to_string(&result) {
            Ok(text) => return reload_outcome(&text),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(200)),
        }
    }
    Err(ServiceError::ReloadUnknown {
        waited: RELOAD_TIMEOUT.as_secs(),
    })
}

fn reload_outcome(text: &str) -> Result<(), ServiceError> {
    match text {
        "ok" => Ok(()),
        reason => Err(ServiceError::Reload(reason.to_string())),
    }
}

/// The reload job (`piton service reload`, run by launchd): stops the running daemon and starts the one its plist names,
/// says how that went, and removes itself.
pub fn reload() -> Result<(), ServiceError> {
    let done = unload(LABEL)
        .and_then(|()| launchctl(&["bootstrap", &domain(), &plist_path(LABEL).to_string_lossy()]).map(drop));
    let text = match &done {
        Ok(()) => "ok".to_string(),
        Err(e) => e.to_string(),
    };
    // Written whole: the waiting command reads it as soon as it's there.
    let result = reload_result();
    let part = result.with_extension("part");
    std::fs::write(&part, text)
        .and_then(|()| std::fs::rename(&part, &result))
        .map_err(|source| ServiceError::Io { path: result, source })?;
    // Ends this process too.
    let _ = launchctl(&["bootout", &format!("{}/{RELOAD_LABEL}", domain())]);
    done
}

/// Separate from the daemon: restarting, disabling, or uninstalling this never stops a pi session.
pub fn install_collector(device: &str) -> Result<PathBuf, ServiceError> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(ServiceError::Exe)?;
    install_agent(
        COLLECTOR_LABEL,
        &[
            exe.to_string_lossy().into_owned(),
            "logging".into(),
            "collect".into(),
            "--device".into(),
            device.into(),
        ],
    )
}

/// Whether launchd has `label` loaded.
fn loaded(label: &str) -> bool {
    launchctl(&["print", &format!("{}/{label}", domain())]).is_ok()
}

fn install_agent(label: &str, args: &[String]) -> Result<PathBuf, ServiceError> {
    // Replace a loaded agent so the new binary and arguments take effect.
    unload(label)?;
    let path = write_agent(label, args)?;
    launchctl(&["bootstrap", &domain(), &path.to_string_lossy()])?;
    Ok(path)
}

/// Writes the agent's plist, for launchd to load now and at login.
fn write_agent(label: &str, args: &[String]) -> Result<PathBuf, ServiceError> {
    // Process logs use bounded writers. Do not create an unbounded duplicate via launchd's stderr redirection.
    let plist = render(label, args, Path::new("/dev/null"), Runs::Always);
    let path = plist_path(label);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|source| ServiceError::Io {
            path: dir.into(),
            source,
        })?;
    }
    std::fs::write(&path, plist).map_err(|source| ServiceError::Io {
        path: path.clone(),
        source,
    })?;
    Ok(path)
}

/// How long a running daemon may take to exit: it stops every pi first (stop grace 15 s + SIGTERM grace 3 s by
/// default), and launchd kills it after its own exit timeout.
const UNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(40);
/// How long the reload job may take: the unload, and starting the new daemon.
const RELOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Boots the agent out and waits until launchd has let go of it. `bootout` returns while the old daemon is still
/// shutting down; a `bootstrap` in that window fails with "Bootstrap failed: 5: Input/output error".
fn unload(label: &str) -> Result<(), ServiceError> {
    let target = format!("{}/{label}", domain());
    if !loaded(label) {
        return Ok(());
    }
    let _ = launchctl(&["bootout", &target]);
    let started = std::time::Instant::now();
    let mut told = false;
    while loaded(label) {
        if started.elapsed() > UNLOAD_TIMEOUT {
            return Err(ServiceError::StillLoaded {
                waited: UNLOAD_TIMEOUT.as_secs(),
            });
        }
        if !told && started.elapsed() > std::time::Duration::from_secs(2) {
            eprintln!("piton: waiting for the running daemon to stop its sessions and exit…");
            told = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(())
}

pub fn uninstall() -> Result<PathBuf, ServiceError> {
    uninstall_agent(LABEL)
}

pub fn uninstall_collector() -> Result<PathBuf, ServiceError> {
    uninstall_agent(COLLECTOR_LABEL)
}

fn uninstall_agent(label: &str) -> Result<PathBuf, ServiceError> {
    let path = plist_path(label);
    unload(label)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
        Err(source) => Err(ServiceError::Io { path, source }),
    }
}

pub fn status() -> Result<String, ServiceError> {
    launchctl(&["print", &format!("{}/{LABEL}", domain())])
}

fn launchctl(args: &[&str]) -> Result<String, ServiceError> {
    let out = Command::new("launchctl")
        .args(args)
        .output()
        .map_err(|source| ServiceError::Io {
            path: "launchctl".into(),
            source,
        })?;
    if !out.status.success() {
        return Err(ServiceError::Launchctl {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// When launchd runs an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runs {
    /// From loading on, and again when it fails.
    Always,
    /// Once, when it's loaded.
    Once,
}

fn render(label: &str, args: &[String], log: &Path, runs: Runs) -> String {
    let keep_alive = match runs {
        Runs::Always => {
            "    <key>KeepAlive</key>\n    <dict>\n        <key>SuccessfulExit</key>\n        <false/>\n    </dict>\n"
        }
        Runs::Once => "",
    };
    let args: String = args
        .iter()
        .map(|a| format!("        <string>{}</string>\n", xml_escape(a)))
        .collect();
    let log = xml_escape(&log.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>EnvironmentVariables</key>
    <dict><key>PITON_SERVICE</key><string>1</string></dict>
    <key>ProgramArguments</key>
    <array>
{args}    </array>
    <key>RunAtLoad</key>
    <true/>
{keep_alive}    <key>ProcessType</key>
    <string>Interactive</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_plist() {
        let plist = render(
            LABEL,
            &["/bin/piton".into(), "daemon".into()],
            Path::new("/dev/null"),
            Runs::Always,
        );
        assert!(plist.contains("<string>/bin/piton</string>\n        <string>daemon</string>"));
        assert!(plist.contains("<key>SuccessfulExit</key>\n        <false/>"));
        let collector = render(
            COLLECTOR_LABEL,
            &["/bin/piton".into(), "logging".into(), "collect".into()],
            Path::new("/dev/null"),
            Runs::Always,
        );
        assert!(collector.contains("<string>com.alex35mil.piton.logs</string>"));
        assert!(collector.contains("<key>PITON_SERVICE</key>"));
        assert!(!collector.contains("launchd.log"));
        // Kept alive, the reload would run, and stop every session, again and again.
        let reload = render(
            RELOAD_LABEL,
            &["/bin/piton".into(), "service".into(), "reload".into()],
            Path::new("/dev/null"),
            Runs::Once,
        );
        assert!(reload.contains("<key>RunAtLoad</key>\n    <true/>\n    <key>ProcessType</key>"));
        assert!(!reload.contains("KeepAlive"));
    }

    #[test]
    fn the_reload_s_result_is_ok_or_its_reason() {
        assert!(reload_outcome("ok").is_ok());
        let failed = reload_outcome("launchctl bootstrap failed: 5").unwrap_err();
        assert!(failed.to_string().contains("bootstrap failed: 5"));
    }
}
