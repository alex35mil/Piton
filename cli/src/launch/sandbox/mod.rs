//! The one place that knows the sandbox: Piton's built-in policy (`policy`), one launch's resolved rules (`resolve`,
//! `rules`), what of them another sandbox must keep to (`limits`), applying them with the `nono` library (`apply`, through `piton sandbox-exec`), and the network gate that
//! enforces a filtered network's named hosts (`network`).
//!
//! The daemon resolves a launch's [`Policy`] and starts `<this binary> sandbox-exec -- pi ...` with it; the helper
//! sandboxes itself and becomes pi. The daemon is never sandboxed.

mod apply;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "only `work_files` asks, which has no use yet (#1125)")
)]
mod closed;
mod git_login;
pub mod grant;
mod limits;
pub mod network;
mod policy;
mod resolve;
mod rules;

use std::path::{Path, PathBuf};

/// A `[sandbox]` path key (`/x`, `~/x`, `$VAR/x`) as the sandbox expands it, with `env` for variables.
pub fn expand_key(key: &str, home: &Path, env: &crate::launch::Env) -> Result<PathBuf, String> {
    resolve::expand_grant(key, home, env).map_err(|e| e.to_string())
}

#[cfg(test)]
pub use self::apply::capabilities;
#[cfg(test)]
pub use self::limits::Passage;
#[cfg(test)]
pub use self::resolve::{ClaudeCode, ProfileChoice, SilenceSource, Silent};
#[cfg(test)]
pub use self::rules::{Apps, Listen, ServiceGrant, Services};
pub use self::{
    apply::{Contained, Containment, POLICY_ENV, Unreported, contained, containment, exec, inside, report_launched},
    closed::shared_folder_is_open,
    git_login::GitLogins,
    limits::Limits,
    policy::{
        PitonArea, Provenance, Source, Switch, SwitchBase, WRITE_ROOTS, agent_dir_runtime, nono_version, switch_base,
    },
    resolve::{
        ClaudeCodeFolder, ClaudeCodeSockets, Facts, Resolution, Silenced, agent_dir, never_configuration, resolve,
        silenced,
    },
    rules::{
        Access, Destination, Effect, Gate, LIFT_LISTEN, LIFT_MACH, LIFT_READ, LIFT_WRITE, Lifts, Network, NetworkGrant,
        Policy, Rule, TAG_PREFIX, Target, is_listen,
    },
};

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("sandbox grant {grant:?}: ${var} isn't set in the daemon's environment")]
    UnsetVariable { grant: String, var: String },
    #[error("sandbox grant {grant:?}: expands to {expanded:?}, which isn't an absolute path")]
    NotAbsolute { grant: String, expanded: String },
    #[error("PI_CODING_AGENT_DIR {path}: refused for a sandboxed launch: {reason}")]
    AgentDir { path: PathBuf, reason: String },
    #[error(
        "{checkout}: refused for a sandboxed launch: the Git directory its .git leads to can't be determined, so its \
         hooks and configuration can't be closed ({reason}); repair it (`git worktree repair` in the main repository), \
         or set allow_git_control_files = true in your own configuration"
    )]
    UnknownGitDir { checkout: PathBuf, reason: String },
    #[error(
        "{var}={value}: refused for a sandboxed launch: set by {set_by}, which a sandboxed session can write, and it \
         leads out of the checkout {checkout}; set it where the agent can't write (your shell or global mise \
         configuration), or point it inside the checkout"
    )]
    Widening {
        var: &'static str,
        value: String,
        /// The file that set it, or what the tool said when it named none.
        set_by: String,
        checkout: PathBuf,
    },
}
