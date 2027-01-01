//! `config_set`: a change to configuration keys a session's agent asks for, from pi or from a process pi started
//! (`piton mcp`). The daemon makes the new file text itself through `crate::config` (never the caller's text), then
//! asks the user with the protected-write dialog and writes it as an approved protected write (`write.rs`). The agent
//! can ask but never approve.
//!
//! A process pi started may send only this request for writes: it names keys and values, never a file's content, and
//! the file must be one of the session's protected configuration files.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    config::{ConfigFile, KeyChange, Paths, Sharing, WriteLevel},
    daemon::Daemon,
    session::SessionKey,
};

/// Which file a change goes to, as the caller names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigLevel {
    /// The global tier's `config.toml`.
    Global,
    /// The session's source checkout's `.piton/config.toml`.
    Repository,
    /// The global tier's `config.host.toml`.
    Host,
    /// The global tier's `config.client.toml`.
    Client,
}

/// A `config_set` request: changes to one file.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSetRequest {
    pub level: ConfigLevel,
    /// The level's `config.local.toml` (this machine's) instead of its shared file.
    #[serde(default)]
    pub local: bool,
    /// Dotted keys to JSON values; `null` removes a key.
    pub changes: serde_json::Map<String, serde_json::Value>,
}

/// What `config_set` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ConfigSetOutcome {
    /// In a session: the user approved the diff and the file was written. `edited_by_user` when they changed the proposed
    /// text before approving, so the file holds their version, not the one asked for.
    Approved { path: PathBuf, edited_by_user: bool },
    /// Outside a session: the file was written, with no one to approve it (`piton mcp`'s own write).
    Applied {
        path: PathBuf,
        /// A line that was added elsewhere so that Git ignores the user's local settings: tell them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        added: Option<String>,
    },
    /// The file already holds these values: nothing to ask.
    Unchanged { path: PathBuf },
    /// The user rejected it, with why, or their notes, when they gave some.
    Rejected {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        notes: Vec<serde_json::Value>,
    },
    /// Not asked: an invalid change, a file that isn't protected, or a failure.
    Refused { reason: String },
    /// The session ended before the user answered.
    Ended,
}

/// Plans the change from the session's view and asks the user, as long as it takes.
pub async fn serve(daemon: &Daemon, session: SessionKey, request: ConfigSetRequest) -> ConfigSetOutcome {
    let Some(handle) = daemon.session(session) else {
        return ConfigSetOutcome::Ended;
    };
    let plan = {
        let facts = handle.facts.clone();
        let home = daemon.config().paths.home.clone();
        tokio::task::spawn_blocking(move || plan(&facts, home, request)).await
    };
    let (path, content) = match plan {
        Ok(Ok(Planned::Change { path, content })) => (path, content),
        Ok(Ok(Planned::Unchanged { path })) => return ConfigSetOutcome::Unchanged { path },
        Ok(Err(reason)) => return ConfigSetOutcome::Refused { reason },
        Err(e) => return ConfigSetOutcome::Refused { reason: e.to_string() },
    };
    let write = super::write::ProtectedRequest::Write(super::WriteRequest {
        path: path.clone(),
        content,
    });
    match super::write::serve(daemon, session, write).await {
        super::write::ProtectedResponse::Write(outcome) => match outcome {
            super::WriteOutcome::Approved { modified, .. } => ConfigSetOutcome::Approved {
                path,
                edited_by_user: modified,
            },
            super::WriteOutcome::Rejected { reason, notes } => ConfigSetOutcome::Rejected { path, reason, notes },
            super::WriteOutcome::Refused { reason } => ConfigSetOutcome::Refused { reason },
        },
        super::write::ProtectedResponse::Ended => ConfigSetOutcome::Ended,
        super::write::ProtectedResponse::Delete(_) | super::write::ProtectedResponse::Rename(_) => {
            ConfigSetOutcome::Refused {
                reason: "unexpected answer to a write".into(),
            }
        }
    }
}

enum Planned {
    Change { path: PathBuf, content: String },
    Unchanged { path: PathBuf },
}

/// The file's new text, from the session's global tier and source checkout.
fn plan(facts: &super::facts::Facts, home: PathBuf, request: ConfigSetRequest) -> Result<Planned, String> {
    let paths = Paths {
        home,
        global: facts.global.clone(),
    };
    let source = match &facts.workspace.relation {
        super::facts::FactRelation::Source => facts.workspace.checkout.clone(),
        super::facts::FactRelation::Worker { source, .. } => source.clone(),
    };
    let level = match request.level {
        ConfigLevel::Global => WriteLevel::Global,
        ConfigLevel::Repository => {
            crate::trust::repository_level(&crate::agent::facts::View::NoSession, &source, &paths)
        }
        ConfigLevel::Host => WriteLevel::Host,
        ConfigLevel::Client => WriteLevel::Client,
    };
    let sharing = match request.local {
        true => Sharing::Local,
        false => Sharing::Shared,
    };
    let changes = KeyChange::from_changes(request.changes)?;
    if changes.is_empty() {
        return Err("no changes".into());
    }
    let plan = ConfigFile { level, sharing }
        .plan(&paths, &changes)
        .map_err(|e| e.to_string())?;
    Ok(match plan.content {
        Some(content) => Planned::Change {
            path: plan.path,
            content,
        },
        None => Planned::Unchanged { path: plan.path },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(home: &std::path::Path, source: &std::path::Path) -> super::super::facts::Facts {
        super::super::facts::Facts {
            runtime: crate::config::SessionRuntime::Sandbox,
            reviewers: Default::default(),
            gates: Default::default(),
            grants: crate::config::GrantFilter::All.into(),
            protected: super::super::Protected::new(&super::super::ProtectedFacts {
                source,
                checkout: source,
                levels: &[],
                agent_dirs: &[],
                fnox_files: &[],
                global: &home.join(".config/piton"),
                home,
                excluded: &[],
            }),
            global: home.join(".config/piton"),
            local_config: None,
            workspace: super::super::facts::FactWorkspace {
                path: source.to_path_buf(),
                checkout: source.to_path_buf(),
                relation: super::super::facts::FactRelation::Source,
            },
            owner: super::super::facts::FactOwner::Standalone,
        }
    }

    fn request(level: ConfigLevel, changes: serde_json::Value) -> ConfigSetRequest {
        ConfigSetRequest {
            level,
            local: false,
            changes: changes.as_object().unwrap().clone(),
        }
    }

    /// The daemon plans the text from keys: the session's source's file, or the session's global tier; an invalid
    /// value is refused before anyone is asked; a change that changes nothing isn't asked about.
    #[test]
    fn plans_from_keys() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let repo = home.join("repo");
        std::fs::create_dir_all(repo.join(".piton")).unwrap();
        std::fs::write(
            repo.join(".piton/config.toml"),
            "# mine\n[workflows.branches]\nformat = \"identifier-title\"\n",
        )
        .unwrap();
        let facts = facts(&home, &repo);

        let planned = plan(
            &facts,
            home.clone(),
            request(
                ConfigLevel::Repository,
                serde_json::json!({"chats.project.timestamps": false}),
            ),
        )
        .unwrap();
        let Planned::Change { path, content } = planned else {
            panic!("a change")
        };
        assert_eq!(path, repo.join(".piton/config.toml"));
        assert!(content.starts_with("# mine\n"), "{content}");
        assert!(content.contains("stamps = false"), "{content}");

        let Planned::Change { path, .. } = plan(
            &facts,
            home.clone(),
            request(ConfigLevel::Global, serde_json::json!({"workflows.enabled": false})),
        )
        .unwrap() else {
            panic!("a change")
        };
        assert_eq!(path, home.join(".config/piton/config.toml"));

        let refused = plan(
            &facts,
            home.clone(),
            request(
                ConfigLevel::Repository,
                serde_json::json!({"workflows.branches.format": "nope"}),
            ),
        );
        assert!(refused.is_err());

        let unchanged = plan(
            &facts,
            home.clone(),
            request(
                ConfigLevel::Repository,
                serde_json::json!({"workflows.branches.format": "identifier-title"}),
            ),
        )
        .unwrap();
        assert!(matches!(unchanged, Planned::Unchanged { .. }));
    }
}
