//! A session's running browser: its folder, its arguments and environment, and what its sandbox opens for it.
//!
//! It runs where a command of its session runs, never in pi's own sandbox, which can read pi's logins. DevTools speaks
//! over its input and output, so there's no port another session could connect to, and it exits when they close.

use std::path::{Path, PathBuf};

use super::{Installed, Versions};
use crate::{
    agent::Runtime,
    launch::{
        Env,
        sandbox::{Access, Effect, PitonArea, Policy, Rule, Source, Target},
    },
};

/// The running browsers' folders, beside the versions.
const RUNS: &str = "runs";

/// What Chromium's processes find each other by: a Mach service called this and the browser's pid. Without it the browser
/// ends as it starts.
const RENDEZVOUS: &str = "org.chromium.Chromium.MachPortRendezvousServer.";

/// Moves DevTools from the descriptors Chromium has it on (3 and 4) to the input and output the daemon gives a command.
const ON_INPUT_AND_OUTPUT: &str = r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null"#;

/// Where a session's browser runs.
#[derive(Debug, Clone)]
pub struct Place {
    pub runtime: Runtime,
    /// Whose it is to the session: its sandbox's tag and its user at the network gate.
    pub tag: String,
}

/// A running browser's own folder: its profile and temporary files. Deleted when it's dropped.
#[derive(Debug)]
pub struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            crate::log!("browser: can't remove {}: {e}", self.0.display());
        }
    }
}

impl Folder {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Versions {
    /// A new browser's folder.
    pub fn run_folder(&self) -> std::io::Result<Folder> {
        let runs = self.folder.join(RUNS);
        std::fs::create_dir_all(&runs)?;
        let folder = std::fs::canonicalize(runs)?.join(crate::agent::random_hex(8));
        std::fs::create_dir(&folder)?;
        Ok(Folder(folder))
    }

    /// Deletes the folders of browsers a daemon before this one ran.
    pub fn remove_runs(&self) {
        match std::fs::remove_dir_all(self.folder.join(RUNS)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => crate::log!("browser: can't remove the folders of earlier browsers: {e}"),
        }
    }
}

/// Opens in `policy`, a command's sandbox, what `browser` needs besides: its program, its own `folder`, and its
/// processes finding each other. No other sandbox gets any of it.
pub fn open_for(policy: &mut Policy, browser: &Installed, folder: &Path) {
    let program = std::fs::canonicalize(&browser.folder).unwrap_or_else(|_| browser.folder.clone());
    let allow = |access: &[Access], path: PathBuf| Rule {
        effect: Effect::Allow,
        access: access.to_vec(),
        target: Target::Subpath { path },
        source: Source::Piton {
            area: PitonArea::Browser,
        },
    };
    policy.rules.push(allow(&[Access::Read], program));
    policy
        .rules
        .push(allow(&[Access::Read, Access::Write], folder.to_path_buf()));
    policy.own_services = vec![RENDEZVOUS.into()];
}

/// The command that runs `browser` with its profile in `folder`.
pub fn command(browser: &Installed, folder: &Path, runtime: &Runtime) -> Vec<String> {
    let mut command: Vec<String> = ["/bin/sh", "-c", ON_INPUT_AND_OUTPUT].map(str::to_string).into();
    command.push(browser.program().to_string_lossy().into_owned());
    // What Playwright starts its own browsers with, as far as this build has it.
    command.extend(
        [
            "--remote-debugging-pipe",
            "--allow-pre-commit-input",
            "--disable-back-forward-cache",
            "--disable-background-networking",
            "--disable-background-timer-throttling",
            "--disable-backgrounding-occluded-windows",
            "--disable-breakpad",
            "--disable-component-update",
            "--disable-default-apps",
            "--disable-extensions",
            "--disable-field-trial-config",
            "--disable-hang-monitor",
            "--disable-ipc-flooding-protection",
            "--disable-popup-blocking",
            "--disable-prompt-on-repost",
            "--disable-renderer-backgrounding",
            "--disable-sync",
            "--enable-unsafe-swiftshader",
            "--force-color-profile=srgb",
            "--hide-scrollbars",
            "--metrics-recording-only",
            "--mute-audio",
            "--no-default-browser-check",
            "--no-first-run",
            "--no-service-autorun",
            "--password-store=basic",
            "--use-mock-keychain",
            // An element says its accessibility role and name, which is what the agent reads.
            "--enable-blink-features=ComputedAccessibilityInfo",
        ]
        .map(str::to_string),
    );
    match runtime {
        // Sandboxes don't nest: the session's is the one around the page.
        Runtime::Session(_) | Runtime::Widened { .. } => command.push("--no-sandbox".into()),
        Runtime::Host { .. } => {}
    }
    command.push(format!("--user-data-dir={}", folder.join("profile").display()));
    command
}

/// The browser's environment: what a program needs to run, and none of the session's, which holds its keys.
pub fn environment(base: &Env, folder: &Path) -> Env {
    let mut env: Env = ["HOME", "USER", "LOGNAME", "LANG"]
        .into_iter()
        .filter_map(|name| Some((name.to_string(), base.get(name)?.clone())))
        .collect();
    env.insert("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into());
    env.insert("TMPDIR".into(), folder.to_string_lossy().into_owned());
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::sandbox::{Apps, Listen, Network, Services};

    fn command_sandbox(state: &Path) -> Policy {
        let rule = |effect, access: &[Access], path: &Path, area| Rule {
            effect,
            access: access.to_vec(),
            target: Target::Subpath {
                path: path.to_path_buf(),
            },
            source: Source::Piton { area },
        };
        let all = [Access::Read, Access::Write, Access::Connect, Access::Bind];
        Policy {
            rules: vec![rule(Effect::Deny, &all, state, PitonArea::StateFolder)],
            keychain: false,
            services: Services::Listed { grants: Vec::new() },
            apps: Apps::Closed,
            network: Network::Open {
                source: Source::Workspace,
            },
            listen: Listen::Closed,
            own_services: Vec::new(),
            tag: "t".into(),
            lifts: Default::default(),
        }
    }

    #[test]
    fn its_sandbox_opens_its_own_folders_and_services_only() {
        let state = tempfile::tempdir().unwrap();
        let state = std::fs::canonicalize(state.path()).unwrap();
        for version in ["158.0.0.1", "159.0.0.1"] {
            std::fs::create_dir_all(super::super::folder(&state).join(version)).unwrap();
        }
        let versions = Versions::new(&state);
        let (mine, other) = (versions.run_folder().unwrap(), versions.run_folder().unwrap());
        let browser = versions.newest().unwrap();
        let plain = command_sandbox(&state);
        let mut policy = plain.clone();
        open_for(&mut policy, &browser, mine.path());
        let allowed = |path: &Path, access| policy.decide(path, access).allowed;
        assert!(allowed(&browser.program(), Access::Read));
        assert!(!allowed(&browser.program(), Access::Write));
        assert!(allowed(&mine.path().join("profile/x"), Access::Write));
        assert!(!allowed(&other.path().join("profile/x"), Access::Read));
        assert!(!allowed(&state.join(crate::state::FILE), Access::Read));
        let registers = |policy: &Policy| {
            let rules = policy.seatbelt().unwrap();
            let own = rules.iter().filter(|rule| rule.contains("mach-register"));
            own.cloned().collect::<Vec<_>>()
        };
        assert_eq!(registers(&plain), Vec::<String>::new());
        assert_eq!(
            registers(&policy),
            [format!("(allow mach-register (global-name-prefix \"{RENDEZVOUS}\"))")]
        );
        // The library takes them.
        crate::launch::sandbox::capabilities(&policy).unwrap();
    }

    #[test]
    fn a_folder_goes_with_its_browser() {
        let state = tempfile::tempdir().unwrap();
        let versions = Versions::new(state.path());
        let folder = versions.run_folder().unwrap();
        let path = folder.path().to_path_buf();
        assert!(path.is_dir());
        drop(folder);
        assert!(!path.exists());
        std::mem::forget(versions.run_folder().unwrap());
        versions.remove_runs();
        assert!(!versions.folder.join(RUNS).exists());
        assert_eq!(versions.newest(), None);
    }

    #[test]
    fn its_environment_has_none_of_the_session_s_keys() {
        let base: Env = [("HOME", "/h"), ("GH_TOKEN", "secret"), ("PATH", "/x")]
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .into();
        let env = environment(&base, Path::new("/f"));
        let names: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(names, ["HOME", "PATH", "TMPDIR"]);
        assert_eq!(env["PATH"], "/usr/bin:/bin:/usr/sbin:/sbin");
    }
}
