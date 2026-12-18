//! Sessions an agent (a chat's, or a standalone session's) starts for the user (`session_start`), and the permission it
//! asks for up front (`session_start_permission`): the daemon resolves and checks the start (`daemon/session_starts.rs`),
//! decides from `[sessions.permissions] start_by_agent`, asks the user in the agent's session when it says `"ask"`, then
//! creates it. The agent never approves: answers come only from clients. "For this chat" (or "for this session") lasts
//! until the daemon restarts, so a chat's outlives its rotation to a new session.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::block::{CHOOSE_BELOW, PersistScope};
use crate::{
    config::PermissionMode,
    daemon::{Daemon, PlannedStart, StartRefusal, StartRequest, Started},
    session::{SessionCmd, SessionKey, Starter},
};

/// What an agent asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartAsk {
    /// Start this work now.
    Start(StartRequest),
    /// Ask for the permission now, before any start ("drive this Epic"), with why.
    Permission { reason: String },
}

/// What the question asks about.
#[derive(Debug)]
pub enum Asking {
    Start(Box<PlannedStart>),
    Permission { reason: String },
}

/// The user's answer to a start question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAnswer {
    /// This start only.
    Once,
    /// Every start this starter (the chat, or the session) asks for, until the daemon restarts.
    Starter,
    /// Saved: `start_by_agent = "allow"` in the project's `.piton/config.local.toml`, or the global `config.toml`.
    Always(PersistScope),
    Deny,
}

/// The question in the agent's session, with who asks and where its answer goes. Dropping it unanswered closes its
/// reply: nothing starts.
#[derive(Debug)]
pub struct Asked {
    pub starter: Starter,
    pub asking: Asking,
    pub reply: oneshot::Sender<StartAnswer>,
}

impl Asked {
    /// The options, in order, with what each answers. The first decides nothing, as in every Piton question. Asking
    /// up front has no "once": there's nothing to start yet.
    fn options(&self) -> Vec<(String, Option<StartAnswer>)> {
        let mut options = vec![(CHOOSE_BELOW.to_string(), None)];
        match self.asking {
            Asking::Start(_) => options.push(("Allow once".into(), Some(StartAnswer::Once))),
            Asking::Permission { .. } => {}
        }
        let this = match self.starter {
            Starter::Chat { .. } => "Allow for this chat",
            Starter::Session { .. } => "Allow for this session",
        };
        options.extend([
            (this.into(), Some(StartAnswer::Starter)),
            (
                format!("Always allow {}", PersistScope::Project.label()),
                Some(StartAnswer::Always(PersistScope::Project)),
            ),
            (
                format!("Always allow {}", PersistScope::Global.label()),
                Some(StartAnswer::Always(PersistScope::Global)),
            ),
            ("Deny".into(), Some(StartAnswer::Deny)),
        ]);
        options
    }

    fn title(&self) -> String {
        match &self.asking {
            Asking::Start(planned) => format!("The agent asks to start a session.\n\n{}", planned.lines().join("\n")),
            Asking::Permission { reason } => {
                format!("The agent asks to start sessions you ask it for, without asking each time.\n\n{reason}")
            }
        }
    }

    /// The question as pi's dialog record.
    pub fn dialog(&self, id: &str) -> Value {
        let options: Vec<String> = self.options().into_iter().map(|(label, _)| label).collect();
        json!({
            "type": "extension_ui_request",
            "id": id,
            "method": "select",
            "title": self.title(),
            "options": options,
        })
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    /// A client's `extension_ui_response`: sends the answer, or returns the question to show again. A dismissal or an
    /// unknown option denies.
    pub fn answer(self, answer: &serde_json::Map<String, Value>) -> Option<Asked> {
        let value = answer.get("value").and_then(Value::as_str);
        let choice = value.and_then(|v| self.options().into_iter().find(|(label, _)| label == v));
        match choice {
            Some((_, None)) => Some(self),
            Some((_, Some(answer))) => {
                let _ = self.reply.send(answer);
                None
            }
            None => {
                let _ = self.reply.send(StartAnswer::Deny);
                None
            }
        }
    }
}

/// What the agent gets back, one line.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StartResponse {
    SessionStarted {
        started: Started,
    },
    /// The permission is granted for this starter (or saved), so starts don't ask.
    StartAllowed,
    StartRefused {
        refusal: StartRefusal,
    },
    /// Not done: the user denied it or didn't answer, or a setting turns it off.
    NotDone {
        reason: String,
    },
    /// The session ended.
    Ended,
}

fn not_done(reason: impl Into<String>) -> StartResponse {
    StartResponse::NotDone { reason: reason.into() }
}

/// The request on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRequest {
    pub reason: String,
}

/// Answers `ask` from `session`. Dropping the future before the user's answer (the agent stopped waiting) withdraws
/// the question; once approved, the start runs to the end on its own.
pub async fn serve(daemon: std::sync::Arc<Daemon>, session: SessionKey, ask: StartAsk) -> StartResponse {
    let agent = match daemon.starter_of(session) {
        Ok(agent) => agent,
        Err(refusal) => return StartResponse::StartRefused { refusal },
    };
    let (starter, project) = (agent.starter, agent.project.clone());
    let mode = match daemon.start_permission(&project) {
        Ok(mode) => mode,
        Err(refusal) => return StartResponse::StartRefused { refusal },
    };
    match ask {
        StartAsk::Permission { reason } => {
            let allowed = match mode {
                PermissionMode::Allow => true,
                PermissionMode::Ask => daemon.start_grants().allowed(starter),
                PermissionMode::Deny => return denied_by_setting(),
            };
            if allowed {
                return StartResponse::StartAllowed;
            }
            match ask_user(&daemon, session, starter, Asking::Permission { reason }).await {
                Ok(StartAnswer::Once) | Ok(StartAnswer::Starter) => {
                    daemon.start_grants().allow(starter);
                    StartResponse::StartAllowed
                }
                Ok(StartAnswer::Always(scope)) => {
                    save_allow(&daemon, session, &project, scope);
                    StartResponse::StartAllowed
                }
                Ok(StartAnswer::Deny) => denied(),
                Err(response) => response,
            }
        }
        StartAsk::Start(request) => {
            // Checked before asking: a start that can't be made never asks.
            let planned = match daemon.plan_start(&agent, request).await {
                Ok(planned) => planned,
                Err(refusal) => return StartResponse::StartRefused { refusal },
            };
            let allowed = match mode {
                PermissionMode::Allow => true,
                PermissionMode::Ask => daemon.start_grants().allowed(starter),
                PermissionMode::Deny => return denied_by_setting(),
            };
            if !allowed {
                match ask_user(&daemon, session, starter, Asking::Start(Box::new(planned.clone()))).await {
                    Ok(StartAnswer::Once) => {}
                    Ok(StartAnswer::Starter) => daemon.start_grants().allow(starter),
                    Ok(StartAnswer::Always(scope)) => save_allow(&daemon, session, &project, scope),
                    Ok(StartAnswer::Deny) => return denied(),
                    Err(response) => return response,
                }
            }
            // Its own task: the start finishes even when the agent's connection closes.
            let start = {
                let daemon = daemon.clone();
                tokio::spawn(async move { daemon.make_start(planned).await })
            };
            match start.await {
                Ok(Ok(started)) => {
                    crate::log!("session {session}: {starter:?} started {}", describe(&started));
                    StartResponse::SessionStarted { started }
                }
                Ok(Err(refusal)) => StartResponse::StartRefused { refusal },
                Err(e) => not_done(format!("the start failed: {e}")),
            }
        }
    }
}

fn describe(started: &Started) -> String {
    match started {
        Started::Session { session } => format!("session {}", session.key),
        Started::Chat { chat } => format!("chat {chat}"),
        Started::TrustNeeded => "nothing: the repository's trust is undecided".into(),
    }
}

fn denied() -> StartResponse {
    not_done("the user denied it; don't start sessions again unless they ask")
}

fn denied_by_setting() -> StartResponse {
    not_done("off: `start_by_agent = \"deny\"` in [sessions.permissions]; don't ask again")
}

/// Asks the user in the agent's session: the answer, or what the agent hears when there's none.
async fn ask_user(
    daemon: &Daemon,
    session: SessionKey,
    starter: Starter,
    asking: Asking,
) -> Result<StartAnswer, StartResponse> {
    let Some(handle) = daemon.session(session) else {
        return Err(StartResponse::Ended);
    };
    let (reply, answer) = oneshot::channel();
    if handle
        .tx
        .send(SessionCmd::StartQuestion {
            asked: Asked { starter, asking, reply },
        })
        .is_err()
    {
        return Err(StartResponse::Ended);
    }
    // Wakes the session when the asker stops waiting, so it drops the question or closes its dialog at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    answer
        .await
        .map_err(|_| not_done("the user didn't answer (dismissed, timed out, or the run ended)"))
}

fn save_allow(daemon: &Daemon, session: SessionKey, project: &Path, scope: PersistScope) {
    match persist(&daemon.config().paths, project, scope) {
        Ok(file) => crate::log!(
            "session {session}: saved `{} = \"allow\"` in {}",
            crate::config::tables::sessions::START_BY_AGENT,
            file.display()
        ),
        Err(e) => crate::log!("session {session}: couldn't save `start_by_agent = \"allow\"`: {e}"),
    }
}

/// Saves `start_by_agent = "allow"` in `scope`'s file: this project's `.piton/config.local.toml`, or the global
/// `config.toml`.
fn persist(paths: &crate::config::Paths, source: &Path, scope: PersistScope) -> Result<PathBuf, String> {
    use crate::config::{ConfigFile, KeyChange, KeyPath, Sharing, WriteLevel};
    let file = match scope {
        PersistScope::Global => ConfigFile {
            level: WriteLevel::Global,
            sharing: Sharing::Shared,
        },
        PersistScope::Project => ConfigFile {
            level: WriteLevel::Repository {
                source: source.to_path_buf(),
            },
            sharing: Sharing::Local,
        },
    };
    let path = file.path(paths).map_err(|e| e.to_string())?;
    file.write(
        paths,
        &[KeyChange {
            key: KeyPath::new(vec!["sessions".into(), "permissions".into(), "start_by_agent".into()]),
            value: Some(json!("allow")),
        }],
    )
    .map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(value: &str) -> serde_json::Map<String, Value> {
        json!({ "value": value }).as_object().unwrap().clone()
    }

    fn asked(asking: Asking) -> (Asked, oneshot::Receiver<StartAnswer>) {
        asked_by(Starter::Chat { chat: 1 }, asking)
    }

    fn asked_by(starter: Starter, asking: Asking) -> (Asked, oneshot::Receiver<StartAnswer>) {
        let (reply, rx) = oneshot::channel();
        (Asked { starter, asking, reply }, rx)
    }

    fn permission() -> Asking {
        Asking::Permission {
            reason: "Drive the Epic".into(),
        }
    }

    /// Each option answers what it says; the first asks again; a dismissal denies; asking up front has no "once".
    #[test]
    fn options_answer_what_they_say() {
        for (label, expected) in [
            ("Allow for this chat", StartAnswer::Starter),
            (
                "Always allow in this project",
                StartAnswer::Always(PersistScope::Project),
            ),
            ("Always allow everywhere", StartAnswer::Always(PersistScope::Global)),
            ("Deny", StartAnswer::Deny),
        ] {
            let (question, mut rx) = asked(permission());
            assert!(question.answer(&answered(label)).is_none(), "{label}");
            assert_eq!(rx.try_recv().unwrap(), expected, "{label}");
        }
        let (question, _rx) = asked(permission());
        assert!(question.answer(&answered(CHOOSE_BELOW)).is_some());
        let (question, mut rx) = asked(permission());
        question.answer(&answered("Allow once"));
        assert_eq!(rx.try_recv().unwrap(), StartAnswer::Deny, "no once without a start");
        let (question, mut rx) = asked(permission());
        question.answer(&json!({"cancelled": true}).as_object().unwrap().clone());
        assert_eq!(rx.try_recv().unwrap(), StartAnswer::Deny);
        let (question, _rx) = asked(permission());
        let dialog = question.dialog("piton:start:1");
        assert!(dialog["title"].as_str().unwrap().contains("Drive the Epic"));
    }

    /// A session's question offers "for this session", not "for this chat".
    #[test]
    fn a_session_is_allowed_for_itself() {
        let (question, mut rx) = asked_by(Starter::Session { session: 7 }, permission());
        let options = question.dialog("piton:start:1")["options"].clone();
        assert!(!options.as_array().unwrap().iter().any(|o| o == "Allow for this chat"));
        assert!(question.answer(&answered("Allow for this session")).is_none());
        assert_eq!(rx.try_recv().unwrap(), StartAnswer::Starter);
    }

    /// "Always" saves `allow` in the chosen file's `[sessions.permissions]`.
    #[test]
    fn always_saves_allow() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let source = root.join("repo");
        std::fs::create_dir_all(source.join(".piton")).unwrap();
        let paths = crate::config::Paths {
            home: root.clone(),
            global: root.join(".config/piton"),
        };
        let file = persist(&paths, &source, PersistScope::Project).unwrap();
        assert_eq!(file, source.join(".piton/config.local.toml"));
        let parsed: toml::Value = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            parsed["sessions"]["permissions"]["start_by_agent"].as_str(),
            Some("allow")
        );
    }
}
