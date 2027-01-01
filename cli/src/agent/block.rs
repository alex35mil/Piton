//! The questions for a blocked process that isn't a bash call (an MCP server, an extension, pi) and for a connection the
//! gate holds, and where every "always" saves. Only a client can answer; the agent can ask but never approve. The
//! question for a command is `command_question.rs`.
//!
//! A block in pi's own sandbox is lifted live (#408): until the run settles, for this session, or always (the entry is
//! saved and lifted now, no restart). A block of another process (a bash call's background job) can't take pi's token:
//! only always (for later sessions and calls) or not now. A question saves no denial, as Codex's prompt doesn't: a
//! block the user never wants is a `"deny"` entry they write themselves, and is then only logged.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::answer::{Answer, UntilSettled};
use crate::{
    launch::sandbox::grant::{Lift, LiveLift, Offer as Entries},
    project::place::CheckoutPlace,
    session::question::{
        Asker, Choice, Choosable, Class, Detail, EntryPart, Field, Input, Note, Offer, Picked, Question, Reveals,
        Saves, Subject,
        answer::{Checked, Kind, Unfit},
    },
};

/// Where a persisting answer saves its entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistScope {
    /// `~/.config/piton/config.toml`: every project.
    Global,
    /// The source checkout's `.piton/config.local.toml`: this project.
    Project,
}

/// The choice of where "always" saves.
const SCOPE: &str = "scope";

impl PersistScope {
    fn id(self) -> &'static str {
        match self {
            PersistScope::Global => "global",
            PersistScope::Project => "project",
        }
    }

    fn label(self) -> &'static str {
        match self {
            PersistScope::Global => "Everywhere",
            PersistScope::Project => "In this project",
        }
    }

    /// The file it saves in, for the project at `source`.
    pub fn file(self, paths: &crate::config::Paths, source: &Path) -> crate::config::ConfigFile {
        use crate::config::{ConfigFile, Sharing, WriteLevel};
        match self {
            PersistScope::Global => ConfigFile {
                level: WriteLevel::Global,
                sharing: Sharing::Shared,
            },
            PersistScope::Project => ConfigFile {
                level: crate::trust::repository_level(&crate::agent::facts::View::NoSession, source, paths),
                sharing: Sharing::Local,
            },
        }
    }

    /// Saves an "always" answer about what a session's agent may do: `[sessions.permissions] <permission> = "allow"` in
    /// this scope's file, for the project at `source`. Returns the file, and what the user is told when Git had to be made
    /// to ignore it.
    pub fn allow(
        self,
        paths: &crate::config::Paths,
        source: &Path,
        permission: crate::config::SessionPermission,
    ) -> Result<(PathBuf, Option<crate::project::private_files::RuleAdded>), String> {
        use crate::config::{KeyChange, KeyPath};
        let file = self.file(paths, source);
        let path = file.path(paths).map_err(|e| e.to_string())?;
        let added = file
            .write(
                paths,
                &[KeyChange {
                    key: KeyPath::parse(&permission.path())?,
                    value: Some(serde_json::json!("allow")),
                }],
            )
            .map_err(|e| e.to_string())?;
        Ok((path, added))
    }

    /// [`Self::allow`] for the project at `place`, which the user was asked about, its outcome in the daemon's log: the answer
    /// holds for this request whether or not it's saved, and the user is told when it isn't, or when Git had to be made to
    /// ignore the file.
    pub fn allow_logged(
        self,
        daemon: &crate::daemon::Daemon,
        session: crate::session::SessionKey,
        place: &CheckoutPlace,
        permission: crate::config::SessionPermission,
    ) {
        let key = permission.path();
        let saved = place
            .confirm()
            .map_err(|e| e.to_string())
            .and_then(|()| self.allow(&daemon.config().paths, place.source(), permission));
        match saved {
            Ok((file, added)) => {
                crate::log!("session {session}: saved `{key} = \"allow\"` in {}", file.display());
                if let Some(added) = added {
                    daemon.warn_session(session, added.to_string());
                }
            }
            Err(e) => {
                crate::log!("session {session}: couldn't save `{key} = \"allow\"`: {e}");
                daemon.warn_session(session, format!("Allowed this time, but it couldn't be saved: {e}"));
            }
        }
    }
}

/// The scope an "always" answer chose.
pub fn scope_of(answer: &Checked) -> Result<PersistScope, Unfit> {
    match answer.option(SCOPE)? {
        id if id == PersistScope::Global.id() => Ok(PersistScope::Global),
        id if id == PersistScope::Project.id() => Ok(PersistScope::Project),
        _ => Err(Unfit::NotAValue(SCOPE.into())),
    }
}

/// The files "always" saves in, one per scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeFiles {
    pub project: PathBuf,
    pub global: PathBuf,
}

impl ScopeFiles {
    /// Those of the project at `source`.
    pub fn of(paths: &crate::config::Paths, source: &Path) -> Result<Self, String> {
        let path = |scope: PersistScope| scope.file(paths, source).path(paths).map_err(|e| e.to_string());
        Ok(Self {
            project: path(PersistScope::Project)?,
            global: path(PersistScope::Global)?,
        })
    }

    /// The choice of where to save, each place with its file and the `entry` it gets.
    pub fn field(&self, entry: impl Fn(PersistScope) -> Vec<EntryPart>) -> Field {
        let place = |scope: PersistScope, file: &Path| Choosable {
            reveals: Reveals {
                saves: Some(Saves {
                    file: file.display().to_string(),
                    entry: entry(scope),
                }),
                ..Reveals::default()
            },
            ..Choosable::new(scope.id(), scope.label())
        };
        Field {
            id: SCOPE.into(),
            label: "Applies to".into(),
            input: Input::Choice(Choice {
                options: vec![
                    place(PersistScope::Project, &self.project),
                    place(PersistScope::Global, &self.global),
                ],
                chosen: Some(Picked::Option(PersistScope::Project.id().into())),
                own: false,
            }),
        }
    }

    /// The choice of where to save `[sessions.permissions] <permission> = "allow"`.
    pub fn permission_field(&self, permission: crate::config::SessionPermission) -> Field {
        self.field(|_| {
            vec![EntryPart::Text(format!(
                "[sessions.permissions]\n{} = \"allow\"",
                permission.key()
            ))]
        })
    }
}

/// A `[sandbox]` entry, as it's saved.
fn sandbox_entry(lift: &Lift) -> Vec<EntryPart> {
    vec![EntryPart::Text(format!("[sandbox]\n{}", lift.entry()))]
}

/// Whether a block can be lifted in pi's running sandbox, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Live {
    /// pi's own sandbox, with its stream open: this is what a token opens.
    Lift(LiveLift),
    /// Not live: only an entry for later sessions (or nothing). The reason is shown.
    No(NoLive),
}

/// Why a block isn't lifted live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoLive {
    /// Another process's (a bash call's background job): it can't take pi's token.
    OtherProcess,
    /// pi has no stream: the addon didn't load, or not macOS.
    NoStream,
    /// The live check refused it (a floor deny or the user's own covers it, or no token kind for it).
    Refused(String),
}

impl NoLive {
    fn describe(&self) -> String {
        match self {
            NoLive::OtherProcess => "It isn't pi's own process, so it can't be widened while it runs".into(),
            NoLive::NoStream => "pi's sandbox can't be widened while it runs (Piton's addon isn't loaded)".into(),
            NoLive::Refused(why) => format!("It can't be widened while it runs: {why}"),
        }
    }
}

/// The user's answer to a process question: until the run settles, for this session, always (saved where the scope
/// says), or not now.
pub type ProcessAnswer = Answer<UntilSettled<()>, (), PersistScope, ()>;

impl super::answer::Offer for PersistScope {
    const OFFERED: bool = true;
}

/// The question for a process that isn't a bash call. Nothing waits on it. The answers follow what's possible: live ones
/// only for [`Live::Lift`], always only with a saved form (`entries`).
pub fn process_question(
    process: &str,
    refusal: &str,
    live: &Live,
    entries: Option<&Entries>,
    files: &ScopeFiles,
) -> Question {
    let mut notes = Vec::new();
    let mut answers = Vec::new();
    match live {
        Live::Lift(lift) => {
            answers.push(Offer::UntilSettled.labeled("Allow until the end of this turn"));
            answers.push(Offer::Session.labeled("Allow for this session"));
            match lift {
                LiveLift::Write { .. } | LiveLift::Read { .. } => notes.push(Note::warning(
                    "While it's open, the agent's write and edit tools can change it too.",
                )),
                LiveLift::Service { .. } | LiveLift::Listen => {}
            }
        }
        Live::No(why) => notes.push(Note::plain(format!(
            "{}. An entry applies to new sessions and commands.",
            why.describe()
        ))),
    }
    if let Some(entries) = entries {
        let scope = files.field(|scope| {
            sandbox_entry(match scope {
                PersistScope::Project => &entries.project,
                PersistScope::Global => &entries.everywhere,
            })
        });
        answers.push(Offer::Always { fields: vec![scope] }.labeled("Always allow"));
    }
    answers.push(Offer::Deny { reason: false }.labeled("Not now"));
    notes.push(Note::plain("Nothing waits for this answer."));
    Question {
        class: Class::Notice,
        title: format!("The sandbox blocked {process}. Allow it?"),
        asker: Asker::Piton,
        subject: Some(Subject::Text { text: refusal.into() }),
        notes,
        details: Vec::new(),
        link: None,
        fields: Vec::new(),
        answers,
    }
}

/// The user's answer to a process question.
pub fn read_process_answer(answer: &Checked) -> Result<ProcessAnswer, Unfit> {
    Ok(match answer.answer {
        Kind::UntilSettled => Answer::Narrowest(UntilSettled(())),
        Kind::Session => Answer::Session(()),
        Kind::Always => Answer::Always(scope_of(answer)?),
        Kind::Deny => Answer::Deny(()),
        other @ (Kind::Once | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            return Err(Unfit::NotOffered(other));
        }
    })
}

/// Who makes a connection the gate holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connecting {
    /// A bash call, by its command when it's known.
    Command(Option<String>),
    /// A run from pi's process.
    PiRun,
    /// The project's app, run by the daemon (`crate::project_apps`).
    ProjectApp,
    /// A web page the agent opened (`crate::browser`).
    Page,
    /// pi, or something it runs.
    Pi,
}

impl Connecting {
    /// How the user is told of it.
    pub fn name(&self) -> &'static str {
        match self {
            Connecting::Command(_) => "a command",
            Connecting::PiRun => "a run of an extension or a workflow tool",
            Connecting::ProjectApp => "the project's app",
            Connecting::Page => "a web page the agent opened",
            Connecting::Pi => "pi, an MCP server, or an extension",
        }
    }
}

/// The question for a connection the gate holds: who asked, where to, and per place the exact entry it saves. Allow
/// applies at once, no restart (the gate reads the configuration again).
pub fn network_question(who: &Connecting, to: &crate::launch::sandbox::Destination, files: &ScopeFiles) -> Question {
    let entry = sandbox_entry(&network_entry(to));
    let details = match who {
        Connecting::Command(command) => command
            .iter()
            .map(|command| Detail::approved("The command", command.lines().map(str::to_string).collect()))
            .collect(),
        Connecting::PiRun | Connecting::ProjectApp | Connecting::Page | Connecting::Pi => Vec::new(),
    };
    Question {
        class: Class::Approval,
        title: format!("Let {} connect to `{}`?", who.name(), to.host),
        asker: Asker::Piton,
        subject: Some(Subject::Host { host: to.to_string() }),
        notes: vec![Note::plain(
            "The sandbox's network doesn't list it. The connection waits for your answer.",
        )],
        details,
        link: None,
        fields: Vec::new(),
        answers: vec![
            Offer::Session.labeled("Allow for this session"),
            Offer::Always {
                fields: vec![files.field(|_| entry.clone())],
            }
            .labeled("Always allow"),
            Offer::Deny { reason: true }.labeled("Deny"),
        ],
    }
}

/// The entry that lists `to`.
pub fn network_entry(to: &crate::launch::sandbox::Destination) -> Lift {
    Lift::Network(crate::config::NetworkTarget::Host {
        host: to.host.clone(),
        port: Some(to.port),
    })
}

/// The answer to a network question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkAnswer {
    /// Allow this host until the session ends.
    Session,
    /// Save `"host:port" = "allow"` in `[sandbox.network.connections]`.
    Always(PersistScope),
    /// Refuse it this time, with why.
    Deny(Option<String>),
}

/// The user's answer to a network question.
pub fn read_network_answer(answer: &Checked) -> Result<NetworkAnswer, Unfit> {
    Ok(match answer.answer {
        Kind::Session => NetworkAnswer::Session,
        Kind::Always => NetworkAnswer::Always(scope_of(answer)?),
        Kind::Deny => NetworkAnswer::Deny(answer.reason.clone()),
        other @ (Kind::Once | Kind::UntilSettled | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            return Err(Unfit::NotOffered(other));
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{launch::sandbox::Destination, session::question::rpc::Steps};

    fn files() -> ScopeFiles {
        ScopeFiles {
            project: "/w/.piton/config.local.toml".into(),
            global: "/g/config.toml".into(),
        }
    }

    fn check(question: &Question, answer: Value) -> Result<Checked, Unfit> {
        question.check(serde_json::from_value(answer).unwrap())
    }

    /// What a question says, and its answers, in pi's dialog.
    fn dialog(question: &Question) -> (String, Vec<String>) {
        let dialog = Steps::new(question).dialog(question, "d");
        (
            dialog["title"].as_str().unwrap().to_string(),
            serde_json::from_value(dialog["options"].clone()).unwrap(),
        )
    }

    fn at(scope: &str) -> Value {
        json!({"scope": {"option": scope}})
    }

    #[test]
    fn a_connection_names_who_asks_and_the_entry_each_place_gets() {
        let to = Destination::parse("api.example.com:443").unwrap();
        let question = network_question(&Connecting::Command(Some("curl a\ncurl b".into())), &to, &files());
        assert_eq!(question.title, "Let a command connect to `api.example.com`?");
        let (text, options) = dialog(&question);
        for part in [
            "api.example.com:443",
            "- curl b",
            "`[sandbox], network.connections.\"api.example.com:443\" = \"allow\"` in /g/config.toml",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert_eq!(
            options[1..],
            [
                "Allow for this session",
                "Always allow in this project",
                "Always allow everywhere",
                "Deny"
            ]
        );
        let read = |answer| read_network_answer(&check(&question, answer)?);
        assert_eq!(read(json!({"answer": "session"})), Ok(NetworkAnswer::Session));
        assert_eq!(
            read(json!({"answer": "always", "fields": at("global")})),
            Ok(NetworkAnswer::Always(PersistScope::Global))
        );
        assert_eq!(
            read(json!({"answer": "deny", "reason": "use the mirror"})),
            Ok(NetworkAnswer::Deny(Some("use the mirror".into())))
        );
    }

    /// pi's own block: live answers, then always with the exact entry of each place, then not now; no reason taken.
    #[test]
    fn a_process_block_lifted_live() {
        let live = Live::Lift(LiveLift::Write {
            path: "/h/c/-w-p".into(),
        });
        let entries = Entries {
            project: Lift::Write("/h/c/-w-p".into()),
            everywhere: Lift::Write("/h/c".into()),
        };
        let question = process_question("claude", "file-write-create /h/c/-w-p", &live, Some(&entries), &files());
        assert_eq!(question.class, Class::Notice);
        let (text, options) = dialog(&question);
        for part in [
            "claude",
            "file-write-create /h/c/-w-p",
            "filesystem.\"/h/c/-w-p\" = \"write\"` in /w/",
            "filesystem.\"/h/c\" = \"write\"` in /g/",
            "write and edit tools",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
        assert_eq!(options.len(), 6);
        let read = |answer| read_process_answer(&check(&question, answer)?);
        assert_eq!(
            read(json!({"answer": "until_settled"})),
            Ok(Answer::Narrowest(UntilSettled(())))
        );
        assert_eq!(read(json!({"answer": "session"})), Ok(Answer::Session(())));
        assert_eq!(
            read(json!({"answer": "always", "fields": at("project")})),
            Ok(Answer::Always(PersistScope::Project))
        );
        assert_eq!(read(json!({"answer": "deny"})), Ok(Answer::Deny(())));
        assert_eq!(read(json!({"answer": "deny", "reason": "x"})), Err(Unfit::NoReason));
    }

    /// Git's control files: live answers, no saved form, so no always.
    #[test]
    fn no_saved_form_no_always() {
        let live = Live::Lift(LiveLift::Write {
            path: "/w/.git/config".into(),
        });
        let question = process_question("node", "file-write-data /w/.git/config", &live, None, &files());
        assert!(question.offers(Kind::Always).is_none() && question.offers(Kind::UntilSettled).is_some());
    }

    /// Another process's block, or no stream: only always (for new sessions) and not now, with why.
    #[test]
    fn without_a_live_lift_only_always_and_not_now() {
        let entries = Entries {
            project: Lift::TcpListen,
            everywhere: Lift::TcpListen,
        };
        for live in [Live::No(NoLive::OtherProcess), Live::No(NoLive::NoStream)] {
            let question = process_question("node", "network-inbound local:*:50958", &live, Some(&entries), &files());
            let (text, options) = dialog(&question);
            for part in [
                "can't be widened while it runs",
                "new sessions",
                "allow_tcp_listening = true",
            ] {
                assert!(text.contains(part), "{part} in {text}");
            }
            assert_eq!(
                options[1..],
                ["Always allow in this project", "Always allow everywhere", "Not now"]
            );
        }
    }
}
