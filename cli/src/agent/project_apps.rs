//! What a session's agent asks of its project apps (`crate::project_apps`): the ones its project describes, starting one, its
//! output, and reloading, resetting, or stopping it. It names a run, never a command. A start on the host, or in another
//! session's place, asks the user (`Ask::ProjectApp`); the agent never approves.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::answer::{UNANSWERED, denied};
use crate::{
    config::tables::project_apps::ProjectAppDefinition,
    daemon::{AlwaysOffer, Asks, Daemon, ProjectAppPlan, ProjectAppRefusal, ProjectAppStart},
    project_apps::{Phase, ProjectApp, Refused, ShownProjectApp},
    session::{
        SessionCmd, SessionKey,
        question::{
            Asker, Class, Detail, Note, Offer, Question, Subject,
            answer::{Checked, Kind, Unfit},
        },
    },
    xcode_app::Update,
};

/// How many lines the agent gets when it doesn't say, and at most.
const LINES: usize = 100;
const MOST_LINES: usize = 2000;
/// How many of the last lines come with a failed run.
const FAILED_LINES: usize = 40;

/// What the agent asks. It reaches only its own session's runs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectAppOp {
    List {},
    Start {
        name: String,
        #[serde(default)]
        seed: Option<String>,
        #[serde(default)]
        on_host: bool,
        #[serde(default)]
        replace: bool,
    },
    Logs {
        name: String,
        #[serde(default)]
        lines: Option<usize>,
    },
    Reload {
        name: String,
    },
    Reset {
        name: String,
    },
    Stop {
        name: String,
    },
}

/// What the agent gets back, one line.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProjectAppResponse {
    ProjectApps {
        described: Vec<Described>,
        runs: Vec<ShownProjectApp>,
    },
    /// The run after what was asked: ready, stopped, or failed with its last output.
    ProjectApp {
        run: ShownProjectApp,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// What became of the changed code, after a reload by Piton's reloader.
        #[serde(skip_serializing_if = "Option::is_none")]
        reloaded: Option<Update>,
    },
    ProjectAppLogs {
        text: String,
    },
    ProjectAppRefused {
        message: String,
        refusal: ProjectAppRefusal,
    },
    /// The user denied it or didn't answer.
    NotDone {
        reason: String,
    },
}

/// A run the project describes.
#[derive(Debug, Clone, Serialize)]
pub struct Described {
    pub name: String,
    #[serde(flatten)]
    pub definition: ProjectAppDefinition,
}

/// Why what the agent asked isn't done.
enum Declined {
    Refused(ProjectAppRefusal),
    /// The user denied it or didn't answer: why, for the agent.
    NotDone(String),
}

impl From<ProjectAppRefusal> for Declined {
    fn from(refusal: ProjectAppRefusal) -> Self {
        Declined::Refused(refusal)
    }
}

impl From<Declined> for ProjectAppResponse {
    fn from(declined: Declined) -> Self {
        match declined {
            Declined::Refused(refusal) => ProjectAppResponse::ProjectAppRefused {
                message: refusal.to_string(),
                refusal,
            },
            Declined::NotDone(reason) => ProjectAppResponse::NotDone { reason },
        }
    }
}

/// The user's answer to a start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectAppAnswer {
    Once,
    /// This run on the host from now on, while its definition stays as it is.
    Always,
    Deny(Option<String>),
}

/// The question before a start, with where its answer goes. Dropping it unanswered closes its reply: nothing starts.
#[derive(Debug)]
pub struct Asked {
    pub plan: ProjectAppPlan,
    pub asks: Asks,
    pub reply: oneshot::Sender<ProjectAppAnswer>,
}

impl Asked {
    pub fn question(&self) -> Question {
        let spec = &self.plan.spec;
        let name = &spec.name;
        let mut notes = Vec::new();
        let host = match self.asks {
            Asks::Host(offer) | Asks::HostAndReplace(offer) => Some(offer),
            Asks::Replace => None,
        };
        if host.is_some() {
            notes.push(Note::warning(
                "It runs outside the sandbox, with your access. Its commands run code from this checkout, which the \
                 agent can change.",
            ));
        }
        if let (Asks::Replace | Asks::HostAndReplace(_), Some(holder)) = (self.asks, &self.plan.replaces) {
            notes.push(Note::warning(format!(
                "It stops the one that runs now, started by {holder}."
            )));
        }
        match host {
            Some(AlwaysOffer::Offered) => notes.push(Note::plain(
                "Always allow covers every later start, reset, and reload of this app by any session of this project, \
                 until one of its settings changes or you take back your trust in the repository.",
            )),
            Some(AlwaysOffer::NotTrusted) => notes.push(Note::plain(
                "You can only allow it once: you don't trust this repository, or haven't answered yet for what's in it now.",
            )),
            Some(AlwaysOffer::UnknownClone) => notes.push(Note::plain(
                "You can only allow it once: Piton didn't make this worker, so your answers for the project don't count \
                 in it.",
            )),
            None => {}
        }
        let commands = spec
            .definition
            .commands()
            .into_iter()
            .map(|(key, command)| format!("{key}: {command}"))
            .collect();
        let mut answers = vec![Offer::Once { loses_work: false }.labeled("Allow once")];
        match host {
            Some(AlwaysOffer::Offered) => answers.push(Offer::Always { fields: Vec::new() }.labeled("Always allow")),
            Some(AlwaysOffer::NotTrusted | AlwaysOffer::UnknownClone) | None => {}
        }
        answers.push(Offer::Deny { reason: true }.labeled("Deny"));
        Question {
            class: Class::Approval,
            title: match self.asks {
                Asks::Host(_) => format!("Run `{name}` on the host?"),
                Asks::Replace => format!("Replace the running `{name}`?"),
                Asks::HostAndReplace(_) => format!("Replace the running `{name}`, on the host?"),
            },
            asker: Asker::Agent { reason: None },
            subject: Some(Subject::Text {
                text: format!("{name} in {}", spec.checkout.display()),
            }),
            notes,
            details: vec![Detail::approved("Its commands", commands)],
            link: None,
            fields: Vec::new(),
            answers,
        }
    }

    pub fn abandoned(&self) -> bool {
        self.reply.is_closed()
    }

    pub fn answer(self, answer: ProjectAppAnswer) {
        let _ = self.reply.send(answer);
    }
}

/// A client's answer, in this question's terms.
pub fn read_answer(answer: &Checked) -> Result<ProjectAppAnswer, Unfit> {
    match answer.answer {
        Kind::Once => Ok(ProjectAppAnswer::Once),
        Kind::Always => Ok(ProjectAppAnswer::Always),
        Kind::Deny => Ok(ProjectAppAnswer::Deny(answer.reason.clone())),
        other @ (Kind::UntilSettled | Kind::Session | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            Err(Unfit::NotOffered(other))
        }
    }
}

/// Answers `op` from `session`. Dropping the future (the agent stopped waiting) withdraws a question; a run that began
/// goes on.
pub async fn serve(daemon: Arc<Daemon>, session: SessionKey, op: ProjectAppOp) -> ProjectAppResponse {
    answer(daemon, session, op)
        .await
        .unwrap_or_else(ProjectAppResponse::from)
}

async fn answer(daemon: Arc<Daemon>, session: SessionKey, op: ProjectAppOp) -> Result<ProjectAppResponse, Declined> {
    match op {
        ProjectAppOp::List {} => {
            let definitions = blocking(&daemon, move |daemon| daemon.session_project_app_definitions(session)).await?;
            Ok(ProjectAppResponse::ProjectApps {
                described: definitions
                    .into_iter()
                    .map(|(name, definition)| Described { name, definition })
                    .collect(),
                runs: daemon.session_project_apps(session),
            })
        }
        ProjectAppOp::Start {
            name,
            seed,
            on_host,
            replace,
        } => {
            let start = ProjectAppStart {
                name,
                seed,
                on_host,
                replace,
            };
            let mut plan = blocking(&daemon, move |daemon| daemon.plan_project_app(session, &start)).await?;
            if let Some(asks) = plan.asks {
                match ask(&daemon, session, plan.clone(), asks).await? {
                    ProjectAppAnswer::Once => {}
                    ProjectAppAnswer::Always => {
                        let allowed = plan.clone();
                        plan.permission =
                            blocking(&daemon, move |daemon| daemon.always_allow_project_app(&allowed)).await?;
                    }
                    ProjectAppAnswer::Deny(reason) => {
                        return Err(not_done(denied(
                            "the user denied it; don't start it again unless they ask",
                            reason.as_deref(),
                        )));
                    }
                }
            }
            // Its own task: once approved, the start is made whole even when the agent's connection closes.
            let begun = tokio::spawn(async move { daemon.begin_project_app(plan).await })
                .await
                .map_err(|e| not_done(format!("the start failed: {e}")))??;
            begun.settled().await;
            Ok(now(&begun))
        }
        ProjectAppOp::Logs { name, lines } => {
            let run = daemon.project_app(session, &name)?;
            Ok(ProjectAppResponse::ProjectAppLogs {
                text: run.logs.tail(lines.unwrap_or(LINES).min(MOST_LINES)),
            })
        }
        ProjectAppOp::Reload { name } => {
            let run = daemon.project_app(session, &name)?;
            match run.reload().await {
                Ok(Ok(reloaded)) => Ok(ProjectAppResponse::ProjectApp {
                    run: run.shown(),
                    output: None,
                    reloaded,
                }),
                // The app ended, maybe by the reload: its state says how, once nothing of it runs.
                Err(Refused::Over) => {
                    run.settled().await;
                    Ok(now(&run))
                }
                Err(refused @ (Refused::Busy | Refused::NoReload)) => Err(ProjectAppRefusal::from(refused).into()),
                Ok(Err(reason)) => Err(ProjectAppRefusal::Failed {
                    message: format!(
                        "the reload failed, and the app runs on as it was: {reason}\n{}",
                        run.logs.tail(FAILED_LINES)
                    ),
                }
                .into()),
            }
        }
        ProjectAppOp::Reset { name } => {
            let run = daemon.project_app(session, &name)?;
            run.reset().await.map_err(ProjectAppRefusal::from)?;
            run.settled().await;
            Ok(now(&run))
        }
        ProjectAppOp::Stop { name } => {
            let run = daemon.project_app(session, &name)?;
            run.stop().await;
            Ok(now(&run))
        }
    }
}

/// The run as it is, with its last output when it's over.
fn now(run: &ProjectApp) -> ProjectAppResponse {
    let output = match run.phase() {
        Phase::Busy | Phase::Ready => None,
        Phase::Over => Some(run.logs.tail(FAILED_LINES)),
    };
    ProjectAppResponse::ProjectApp {
        run: run.shown(),
        output,
        reloaded: None,
    }
}

fn not_done(reason: impl Into<String>) -> Declined {
    Declined::NotDone(reason.into())
}

/// Runs `read`, which reads files and the state database, off the runtime.
async fn blocking<T: Send + 'static>(
    daemon: &Arc<Daemon>,
    read: impl FnOnce(&Daemon) -> Result<T, ProjectAppRefusal> + Send + 'static,
) -> Result<T, Declined> {
    let daemon = daemon.clone();
    let answer = tokio::task::spawn_blocking(move || read(&daemon))
        .await
        .map_err(|e| not_done(e.to_string()))?;
    Ok(answer?)
}

/// Asks the session's user.
async fn ask(
    daemon: &Daemon,
    session: SessionKey,
    plan: ProjectAppPlan,
    asks: Asks,
) -> Result<ProjectAppAnswer, Declined> {
    let handle = daemon.session(session).ok_or(ProjectAppRefusal::Ended)?;
    let (reply, answer) = oneshot::channel();
    let asked = Asked { plan, asks, reply };
    handle
        .tx
        .send(SessionCmd::ProjectAppQuestion { asked: Box::new(asked) })
        .map_err(|_| ProjectAppRefusal::Ended)?;
    // Wakes the session when the asker stops waiting, so it drops the question or closes its dialog at once.
    let _wake = super::socket::WakeOnDrop(handle.tx.clone());
    answer.await.map_err(|_| not_done(UNANSWERED))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        daemon::Holder,
        project::place::{CheckoutPlace, tests::Disk},
        project_apps::{Permission, tests::spec},
    };

    fn asked(asks: Asks) -> Asked {
        let holder = Holder {
            id: "web_1".into(),
            session: 7,
            title: Some("Fix login".into()),
            checkout: "/w/b".into(),
        };
        Asked {
            plan: ProjectAppPlan {
                spec: spec(1, "/w/a", "prepare = 'pnpm install'\n"),
                place: CheckoutPlace::at(&Disk::new().repository("app")).unwrap(),
                permission: Permission::Once,
                replaces: match asks {
                    Asks::Host(_) => None,
                    Asks::Replace | Asks::HostAndReplace(_) => Some(holder),
                },
                asks: Some(asks),
            },
            asks,
            reply: oneshot::channel().0,
        }
    }

    fn read(asks: Asks, answer: Value) -> Option<ProjectAppAnswer> {
        let question = asked(asks).question();
        let checked = question.check(serde_json::from_value(answer).unwrap()).ok()?;
        Some(read_answer(&checked).unwrap())
    }

    /// "Always" is only for the host, never for stopping another session's run, and only where such an answer counts.
    #[test]
    fn answers() {
        let host = Asks::Host(AlwaysOffer::Offered);
        assert_eq!(read(host, json!({"answer": "once"})), Some(ProjectAppAnswer::Once));
        assert_eq!(read(host, json!({"answer": "always"})), Some(ProjectAppAnswer::Always));
        for (offer, why) in [
            (AlwaysOffer::NotTrusted, "don't trust this repository"),
            (AlwaysOffer::UnknownClone, "didn't make this worker"),
        ] {
            for asks in [Asks::Host(offer), Asks::HostAndReplace(offer)] {
                assert_eq!(read(asks, json!({"answer": "always"})), None);
                assert_eq!(read(asks, json!({"answer": "once"})), Some(ProjectAppAnswer::Once));
                let notes = asked(asks).question().notes;
                assert!(notes.iter().any(|note| note.text.contains(why)), "{notes:?}");
            }
        }
        assert_eq!(read(Asks::Replace, json!({"answer": "always"})), None);
        assert_eq!(
            read(Asks::Replace, json!({"answer": "deny", "reason": "in use"})),
            Some(ProjectAppAnswer::Deny(Some("in use".into())))
        );
    }

    /// The user sees every command a yes runs, whose code it is, and which session's run it stops.
    #[test]
    fn the_question_says_what_a_yes_does() {
        let question = asked(Asks::HostAndReplace(AlwaysOffer::Offered)).question();
        assert_eq!(
            question.details[0].lines,
            ["prepare: pnpm install", "start: x", "stop: y"]
        );
        let notes = question.notes.iter().map(|n| n.text.as_str()).collect::<String>();
        for part in ["outside the sandbox", "the agent can change", "Fix login"] {
            assert!(notes.contains(part), "{part}: {notes}");
        }
    }
}
