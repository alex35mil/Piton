//! piton's configuration: the only code that reads or writes its files. Everything else (the daemon, the apps through
//! it, and the pi package and Neovim plugin through `piton config`) uses this module's API.
//!
//! - [`model`]: what configuration is, with no I/O: where files live, which levels apply to a workspace, each table's
//!   schema, scope, checks, and merge rule, and the daemon's options.
//! - [`read`]: files into the model: one file's parts, a chain merged per part, the global tier's tables.
//! - [`write`]: the model into files: changes kept in a person's layout, to the right file, checked before writing.
//! - [`check`]: read-only diagnostics beyond errors.
//!
//! Each `.piton/` level and the global tier has one `config.toml` and its `config.local.toml` (this machine's values,
//! never shared), read in that order; `mcp[.local].json`, `POLICIES[.local].md`, and the project agent's
//! `[APPEND_]PROJECT_AGENT[.local].md` stay separate files.

mod check;
mod model;

/// The tables' schemas, for code that reads a resolved table (the tracker reader).
pub mod tables {
    pub use super::model::tables::{
        bash, chats, forge, integration, models, project_apps, sessions, shipping, sync, tracker,
    };
}
mod read;
mod write;

use std::path::PathBuf;

#[cfg(test)]
pub use self::model::{
    client as model_client_file_for_tests,
    keyboard::{
        ACTIONS as KEYBOARD_ACTIONS, ActionName, CONTEXTS as KEYBOARD_CONTEXTS, KEYS as KEY_NAMES, Modifier,
        ROW_KINDS as KEYBOARD_ROW_KINDS,
    },
    level::LevelKind,
    tables::{SandboxTable, TrustTable},
    theme as theme_value,
};
#[cfg(test)]
pub use self::read::resolve::{McpOrigin, McpServer};
pub use self::{
    check::report::check,
    model::{
        choice::{Choice, ListChoice},
        client::{
            AppearanceGroup, ColumnWidth, CustomizationTarget, Device, DeviceSection, DiffLayout, PerDevice,
            SessionCards, SessionWidget, SessionWidgets, WidgetChoice,
        },
        daemon::{
            Build, DaemonConfig, IntegrationChoice, IntegrationConfig, TailnetConfig, Zones, ZonesConfig,
            default_socket, dev_root, dev_state_dir, instance_state_dirs,
        },
        duration::{ConfigDuration, Timeout},
        grants::{Approval, GrantEntry, GrantFilter, Grants, KeptGrants, Owner},
        host::IntegrationTable,
        key::Location,
        keyboard::{Binding, BlockDevice, ContextName, KeySequence, KeymapBlock},
        paths::{AGENTS_DIR, LOCAL_DIR, PITON_DIR, Paths, Scope, Sharing, expand_home, home},
        schema::{Family, at as schema_at, family as schema, is_table as schema_is_table, outline as schema_outline},
        tables::{
            AllGrant, BranchFormat, ClaudeCodeOptions, ClaudeLogin, CommandGrant, CommandPattern, CommandRuntime,
            Effect, FileAccess, Grant, GrantEntries, Listed, NetworkTarget, Origin, PathKey, PermissionMode,
            PermissionRule, Preset, Profile, Reconfirm, ServiceKey, ServiceName, SessionPermission, Silence,
            SilenceTarget, WorkerPermissions, Workflows,
        },
        theme::{
            Amount, Catalog as ThemeCatalog, CornerStyle, FontWeight, Place as TokenPlace, ResolvedTheme, TOKENS,
            ThemeSummary, Token, TokenGroup, TokenType, check_value as check_token_value,
            contrast::check as check_contrast, resolve as resolve_theme, settable as token_settable, token_named,
        },
    },
    read::{
        explain::{ExplainError, chain as explain_chain, explain},
        global::{
            GlobalConfig, GlobalResolved, client, daemon, daemon_lenient, global, global_candidates, global_sessions,
            host, resolve_global, themes, themes_dir,
        },
        ownership::{
            GitNotRun, LOCAL_FILES, LOCAL_MCP, LocalOrigin, Reach, git_state, in_repository, local_file,
            new_local_file, outermost_repository, repositories_around, settings_source,
        },
        parse::validate_table,
        resolve::{
            Known, LaunchConfig, McpHosts, ReadFrom, Resolved, ResolvedMcp, Role, RoleOff, SessionRuntime, TrustAbout,
            TrustInputs, TrustRead, TrustSubject, WorkspaceInputs, launch_levels, resolve, resolve_global_project,
            resolve_launch, resolve_workflows, trust_inputs,
        },
    },
    write::{
        edit::{EditError, Placement},
        entries::{EntryChange, EntryError, EntryShape},
        file::{ChangeReach, ConfigFile, KeyChange, KeyPath, WriteLevel, global_entries, set_global, set_global_entry},
        keymap::{BindingChange, BindingEdit, BlockEdit, BlockTarget, edit_keymap},
    },
};

/// Why configuration can't be used.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("can't read {path}: {}", crate::processes::open_files::explain(.source))]
    Read { path: PathBuf, source: std::io::Error },
    /// A value the file's schema refuses, with where it is when that's known (a whole-file syntax error carries toml's
    /// own message with its line instead).
    #[error("invalid {path}: {}{reason}", located(.at))]
    Invalid {
        path: PathBuf,
        at: Option<Location>,
        reason: String,
    },
    #[error("{path}: `{key}` belongs in a project's .piton/, not the global tier")]
    ProjectOnly { path: PathBuf, key: String },
    /// A value that reaches the user's own credentials (an MCP server's `auth`), outside the global tier, where a
    /// repository or a folder above it could set it.
    #[error(
        "{path}: `{key}` belongs in the global tier's mcp.json or mcp.local.json, not a project's or a parent folder's"
    )]
    GlobalOnly { path: PathBuf, key: String },
    /// A secret, in a file that isn't `config.local.toml`.
    #[error("{path}: `{key}` belongs in config.local.toml, which isn't committed")]
    LocalOnly { path: PathBuf, key: String },
    /// A key the user sets for themselves (one that loosens the sandbox, a personal value), in a project's
    /// `config.toml`, which travels with the repository.
    #[error(
        "{path}: `{key}` can't be set in a project's config.toml, which travels with the repository; set it in that \
         folder's config.local.toml or the global config.toml"
    )]
    NotInProjectConfig { path: PathBuf, key: String },
    /// Such a key in a local file that came with the project's repository.
    #[error(
        "{path}: `{key}` can't be set there, since Git has this file and it travels with the repository; set it in the \
         global config.toml, or take the file out of Git and run `piton trust reset --local-files`"
    )]
    NotTheUsersOwn { path: PathBuf, key: String },
    /// Whose a project's local file is can't be told, so nothing starts with it.
    #[error(transparent)]
    GitNotRun(#[from] GitNotRun),
    #[error("{path}: `{key}` {reason}")]
    Conflict { path: PathBuf, key: String, reason: String },
}

impl ConfigError {
    /// An invalid file, with no location in it.
    pub fn invalid(path: impl Into<PathBuf>, reason: impl Into<String>) -> Self {
        ConfigError::Invalid {
            path: path.into(),
            at: None,
            reason: reason.into(),
        }
    }

    /// What was read isn't from the repository that was looked at.
    pub fn replaced(path: impl Into<PathBuf>) -> Self {
        Self::invalid(path, "the repository changed while its files were read; try again")
    }
}

/// `line 4, tracker.provider: ` before a message, or nothing.
fn located(at: &Option<Location>) -> String {
    match at {
        Some(at) => format!("{at}: "),
        None => String::new(),
    }
}
