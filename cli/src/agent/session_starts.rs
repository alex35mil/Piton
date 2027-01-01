//! Sessions an agent (a chat's, or a standalone session's) starts for the user (`session_start`), and the permission it
//! asks for up front (`session_start_permission`): the daemon resolves and checks the start (`daemon/session_starts.rs`),
//! decides from `[sessions.permissions] start_session`, asks the user in the agent's session when it says `"ask"`, then
//! creates it. The agent never approves: answers come only from clients. "For this chat" (or "for this session") lasts
//! until the daemon restarts, so a chat's outlives its rotation to a new session.

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{
    answer::denied,
    block::{PersistScope, ScopeFiles, scope_of},
};
use crate::{
    config::{PermissionMode, SessionPermission},
    daemon::{Daemon, PlannedStart, StartRefusal, StartRequest, Started},
    session::{
        SessionCmd, SessionKey, Starter,
        question::{
            Asker, Class, Note, Offer, Question, Subject,
            answer::{Checked, Kind, Unfit},
        },
    },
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartAnswer {
    /// This start only.
    Once,
    /// Every start this starter (the chat, or the session) asks for, until the daemon restarts.
    Starter,
    /// Saved: `start_session = "allow"` in the project's `.piton/config.local.toml`, or the global `config.toml`.
    Always(PersistScope),
    /// With why, when the user said.
    Deny(Option<String>),
}

/// The question in the agent's session, with who asks and where its answer goes. Dropping it unanswered closes its
/// reply: nothing starts.
#[derive(Debug)]
pub struct Asked {
    pub starter: Starter,
    pub asking: Asking,
    /// Where "always" saves.
    pub files: ScopeFiles,
    pub reply: oneshot::Sender<StartAnswer>,
}

impl Asked {
    pub fn question(&self) -> Question {
        let mut answers = Vec::new();
        let (title, reason, subject, notes) = match &self.asking {
            Asking::Start(planned) => {
                answers.push(Offer::Once { loses_work: false }.labeled("Allow once"));
                let mut lines = planned.lines().into_iter();
                (
                    "Start this session?",
                    None,
                    lines.next().map(|text| Subject::Text { text }),
                    lines.map(Note::plain).collect(),
                )
            }
            // Nothing to start yet, so no "once".
            Asking::Permission { reason } => (
                "Let the agent start the sessions you ask for without asking each time?",
                Some(reason.clone()),
                None,
                Vec::new(),
            ),
        };
        let this = match self.starter {
            Starter::Chat { .. } => "Allow for this chat",
            Starter::Session { .. } => "Allow for this session",
        };
        answers.extend([
            Offer::Session.labeled(this),
            Offer::Always {
                fields: vec![self.files.permission_field(SessionPermission::StartSession)],
            }
            .labeled("Always allow"),
            Offer::Deny { reason: true }.labeled("Deny"),
        ]);
        Question {
            class: Class::Approval,
            title: title.into(),
            asker: Asker::Agent { reason },
            subject,
            notes,
            details: Vec::new(),
            link: None,
            fields: Vec::new(),
            answers,
        }
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    /// The user's answer goes to the asker.
    pub fn answer(self, answer: StartAnswer) {
        let _ = self.reply.send(answer);
    }
}

/// The user's answer to a start's question.
pub fn read_answer(answer: &Checked) -> Result<StartAnswer, Unfit> {
    Ok(match answer.answer {
        Kind::Once => StartAnswer::Once,
        Kind::Session => StartAnswer::Starter,
        Kind::Always => StartAnswer::Always(scope_of(answer)?),
        Kind::Deny => StartAnswer::Deny(answer.reason.clone()),
        other @ (Kind::UntilSettled | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            return Err(Unfit::NotOffered(other));
        }
    })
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
    let mode = || {
        daemon
            .session_permission(&project, SessionPermission::StartSession)
            .map_err(|message| StartResponse::StartRefused {
                refusal: StartRefusal::Settings { message },
            })
    };
    let before = match mode() {
        Ok(mode) => mode,
        Err(refused) => return refused,
    };
    match ask {
        StartAsk::Permission { reason } => {
            let allowed = match before {
                PermissionMode::Allow => true,
                PermissionMode::Ask => daemon.start_grants().allowed(starter),
                PermissionMode::Deny => return denied_by_setting(),
            };
            if allowed {
                return StartResponse::StartAllowed;
            }
            match ask_user(&daemon, session, &project, starter, Asking::Permission { reason }).await {
                Ok(StartAnswer::Once) | Ok(StartAnswer::Starter) => {
                    daemon.start_grants().allow(starter);
                    StartResponse::StartAllowed
                }
                Ok(StartAnswer::Always(scope)) => {
                    scope.allow_logged(&daemon, session, &agent.place, SessionPermission::StartSession);
                    StartResponse::StartAllowed
                }
                Ok(StartAnswer::Deny(reason)) => denied_by_user(reason.as_deref()),
                Err(response) => response,
            }
        }
        StartAsk::Start(request) => {
            match before {
                PermissionMode::Allow | PermissionMode::Ask => {}
                PermissionMode::Deny => return denied_by_setting(),
            }
            // Checked before asking: a start that can't be made never asks.
            let planned = match daemon.plan_start(&agent, request).await {
                Ok(planned) => planned,
                Err(refusal) => return StartResponse::StartRefused { refusal },
            };
            // Looking its item up may have taken a while: what the setting says now counts.
            let now = match mode() {
                Ok(mode) => mode,
                Err(refused) => return refused,
            };
            let allowed = match now {
                PermissionMode::Allow => true,
                PermissionMode::Ask => daemon.start_grants().allowed(starter),
                PermissionMode::Deny => return denied_by_setting(),
            };
            if !allowed {
                let asking = Asking::Start(Box::new(planned.clone()));
                match ask_user(&daemon, session, &project, starter, asking).await {
                    Ok(StartAnswer::Once) => {}
                    Ok(StartAnswer::Starter) => daemon.start_grants().allow(starter),
                    Ok(StartAnswer::Always(scope)) => {
                        scope.allow_logged(&daemon, session, &agent.place, SessionPermission::StartSession);
                    }
                    Ok(StartAnswer::Deny(reason)) => return denied_by_user(reason.as_deref()),
                    Err(response) => return response,
                }
            }
            // Its own task: the start finishes even when the agent's connection closes.
            let start = {
                let daemon = daemon.clone();
                tokio::spawn(async move { daemon.make_start(&agent, planned).await })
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

fn denied_by_user(reason: Option<&str>) -> StartResponse {
    not_done(denied(
        "the user denied it; don't start sessions again unless they ask",
        reason,
    ))
}

fn denied_by_setting() -> StartResponse {
    not_done("off: `start_session = \"deny\"` in [sessions.permissions]; don't ask again")
}

/// Asks the user in the agent's session: the answer, or what the agent hears when there's none.
async fn ask_user(
    daemon: &Daemon,
    session: SessionKey,
    project: &std::path::Path,
    starter: Starter,
    asking: Asking,
) -> Result<StartAnswer, StartResponse> {
    let Some(handle) = daemon.session(session) else {
        return Err(StartResponse::Ended);
    };
    let files = ScopeFiles::of(&daemon.config().paths, project).map_err(not_done)?;
    let (reply, answer) = oneshot::channel();
    if handle
        .tx
        .send(SessionCmd::StartQuestion {
            asked: Asked {
                starter,
                asking,
                files,
                reply,
            },
        })
        .is_err()
    {
        return Err(StartResponse::Ended);
    }
    // Wakes the session when the asker stops waiting, so it drops the question or closes its dialog at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    answer.await.map_err(|_| not_done(super::answer::UNANSWERED))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn asked(asking: Asking) -> (Asked, oneshot::Receiver<StartAnswer>) {
        asked_by(Starter::Chat { chat: 1 }, asking)
    }

    fn asked_by(starter: Starter, asking: Asking) -> (Asked, oneshot::Receiver<StartAnswer>) {
        let (reply, rx) = oneshot::channel();
        let files = ScopeFiles {
            project: "/w/.piton/config.local.toml".into(),
            global: "/g/config.toml".into(),
        };
        (
            Asked {
                starter,
                asking,
                files,
                reply,
            },
            rx,
        )
    }

    fn permission() -> Asking {
        Asking::Permission {
            reason: "Drive the Epic".into(),
        }
    }

    /// Each answer reaches the asker as what it says; asking up front has no "once".
    #[test]
    fn answers_reach_the_asker() {
        let always = |scope: &str| json!({"answer": "always", "fields": {"scope": {"option": scope}}});
        for (answer, expected) in [
            (json!({"answer": "session"}), StartAnswer::Starter),
            (always("project"), StartAnswer::Always(PersistScope::Project)),
            (always("global"), StartAnswer::Always(PersistScope::Global)),
            (
                json!({"answer": "deny", "reason": "later"}),
                StartAnswer::Deny(Some("later".into())),
            ),
        ] {
            let (asked, mut rx) = asked(permission());
            let checked = check(&asked, answer).unwrap();
            asked.answer(read_answer(&checked).unwrap());
            assert_eq!(rx.try_recv().unwrap(), expected);
        }
        let (asked, _rx) = asked(permission());
        assert_eq!(asked.question().asker.reason(), Some("Drive the Epic"));
        assert_eq!(
            check(&asked, json!({"answer": "once"})),
            Err(Unfit::NotOffered(Kind::Once))
        );
    }

    fn check(asked: &Asked, answer: Value) -> Result<Checked, Unfit> {
        asked.question().check(serde_json::from_value(answer).unwrap())
    }

    /// A session's question offers "for this session", not "for this chat".
    #[test]
    fn a_session_is_allowed_for_itself() {
        let label = |starter| {
            let (asked, _rx) = asked_by(starter, permission());
            asked.question().offers(Kind::Session).unwrap().label.clone()
        };
        assert_eq!(label(Starter::Session { session: 7 }), "Allow for this session");
        assert_eq!(label(Starter::Chat { chat: 1 }), "Allow for this chat");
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
        let (file, _) = PersistScope::Project
            .allow(&paths, &source, SessionPermission::StartSession)
            .unwrap();
        assert_eq!(file, source.join(".piton/config.local.toml"));
        let parsed: toml::Value = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            parsed["sessions"]["permissions"]["start_session"].as_str(),
            Some("allow")
        );
    }
}
