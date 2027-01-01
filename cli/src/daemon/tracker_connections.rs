//! Connecting projects to trackers (`crate::tracker::connection`): what a project's files say now, read fresh for each
//! operation, connecting with what the user chose, disconnecting, and where the connection stands. Settings, remotes, and
//! the connection are the source's, whichever checkout is asked about. No agent request reaches this.

use std::{path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};

use super::{Daemon, agreements::AgreementError};
use crate::{
    agreements::{Answer, Subject},
    config::{
        ConfigFile, KeyChange, LocalOrigin, Sharing, WriteLevel,
        tables::sync::{Ignored, SyncSettings, SyncTable},
    },
    project::{identity::ProjectId, place::CheckoutPlace, private_files::RuleAdded},
    session::{lock, now_ms},
    state::{Declined, StateError},
    tracker::connection::{Exchange, KeptConnection, Proposal, Standing, Yes, look},
    work::ItemError,
};

/// A project's connection, for the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerStatus {
    pub source: PathBuf,
    pub state: Stands,
    /// The tracker the files name now, or why it can't be connected.
    pub tracker: Named,
    /// What the user's own files say is exchanged, or why that can't be told.
    pub sync: Said,
    /// Files whose `[sync]` is ignored, and why.
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Stands {
    NotConnected {
        /// The user said no to the tracker the files name now.
        declined: bool,
    },
    /// Nothing may come in or go out.
    Paused {
        place: String,
        why: Vec<String>,
    },
    Connected {
        place: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Named {
    Tracker {
        /// Of everything shown, the user's settings included. None while those can't be read.
        id: Option<String>,
        name: String,
        lines: Vec<String>,
    },
    CantConnect {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Said {
    Exchange { exchange: Exchange },
    Unreadable { why: String },
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error(transparent)]
    Project(#[from] AgreementError),
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    NotKept(#[from] ItemError),
    #[error("{0}")]
    CantConnect(String),
    #[error("the tracker or your settings changed since {0} was shown. See `piton tracker status`")]
    Changed(String),
    #[error("{} can't hold your answers: {why}. Nothing is connected", file.display())]
    NotYourFile { file: PathBuf, why: &'static str },
    #[error("can't save your answers, so nothing is connected: {0}")]
    NotSaved(String),
    /// Something changed between writing the answers and reading them back.
    #[error(
        "your answers were saved, but something else applies, so nothing is connected: {0}. See `piton tracker status`"
    )]
    NotInEffect(String),
}

/// What a project's files say now.
struct Now {
    project: ProjectId,
    source: PathBuf,
    proposal: Result<Proposal, String>,
    sync: Result<SyncSettings, String>,
}

impl Now {
    /// What a yes now would be to.
    fn yes(&self) -> Result<Yes, String> {
        Ok(Yes {
            proposal: self.proposal.clone()?,
            exchange: self.sync.as_ref().map_err(Clone::clone)?.exchange,
        })
    }

    /// What names what a question or `status` shows now.
    fn id(&self) -> Option<String> {
        self.yes().ok().map(|yes| yes.id(self.project))
    }

    fn subject(&self) -> Option<Subject> {
        self.proposal.as_ref().ok().cloned().map(Subject::Connection)
    }
}

/// A tracker to ask about in a session.
pub(super) struct ToConnect {
    pub project: ProjectId,
    pub subject: Subject,
    /// What names everything that decides what the answer is to.
    pub shown: String,
    /// The connection there is meanwhile, paused.
    pub over: Option<Box<KeptConnection>>,
}

impl Daemon {
    /// Only for the repository `place` was found with: a question's answer may come hours later.
    fn tracker_now(&self, place: &CheckoutPlace) -> Result<Now, AgreementError> {
        let source = CheckoutPlace::kept_source(place.source())?.still(place.source_repository()?)?;
        let project = self.agreement_project(&source)?;
        let config = self.config();
        let reads = self.tracker_reads();
        let (proposal, sync) = match crate::tracker::connectable(&self.tracker_context(&config, &reads), &source) {
            Ok(found) => (
                found.proposal.map_err(|e| e.to_string()),
                found.sync.map_err(|e| e.to_string()),
            ),
            Err(e) => (Err(e.to_string()), Err(e.to_string())),
        };
        Ok(Now {
            project,
            source: source.source().to_path_buf(),
            proposal,
            sync,
        })
    }

    /// Where the connection of `place`'s project stands now. Its `Connected` is what lets anyone read from the tracker or
    /// write to it, and holds only for this moment.
    #[expect(dead_code, reason = "#1148 and #1151 look before each write and read")]
    pub fn tracker_connection(&self, place: &CheckoutPlace) -> Result<Standing, ConnectError> {
        let now = self.tracker_now(place)?;
        Ok(self.standing_now(&now)?)
    }

    fn standing_now(&self, now: &Now) -> Result<Standing, StateError> {
        let kept: Option<KeptConnection> = lock(&self.state).tracker_connection(now.project)?;
        Ok(look(kept, now.yes()))
    }

    fn declined(&self, now: &Now) -> Result<bool, StateError> {
        match now.subject() {
            Some(subject) => Ok(match lock(&self.state).agreement(now.project, &subject)? {
                Some(Answer::Denied) => true,
                // A yes is never kept there: only the connection has it.
                Some(Answer::Allowed) | None => false,
            }),
            None => Ok(false),
        }
    }

    pub fn tracker_status(&self, place: &CheckoutPlace) -> Result<TrackerStatus, ConnectError> {
        let now = self.tracker_now(place)?;
        let state = match self.standing_now(&now)? {
            Standing::NotConnected => Stands::NotConnected {
                declined: self.declined(&now)?,
            },
            Standing::Paused { kept, why } => Stands::Paused {
                place: kept.yes.proposal.place().to_string(),
                why,
            },
            Standing::Connected(connected) => Stands::Connected {
                place: connected.place().to_string(),
            },
        };
        let tracker = match &now.proposal {
            Ok(proposal) => Named::Tracker {
                id: now.id(),
                name: proposal.name(),
                lines: proposal.lines(),
            },
            Err(why) => Named::CantConnect { why: why.clone() },
        };
        let (sync, ignored) = match now.sync {
            Ok(SyncSettings { exchange, ignored, .. }) => (Said::Exchange { exchange }, ignored),
            Err(why) => (Said::Unreadable { why }, Vec::new()),
        };
        Ok(TrackerStatus {
            source: now.source,
            state,
            tracker,
            sync,
            ignored: ignored.iter().map(Ignored::to_string).collect(),
        })
    }

    /// Connects `place`'s project to what `shown` names, with `exchange`, which the user chose. Their answers go into the
    /// project's local file when their files say something else. Everything is read again after that: what's recorded is
    /// what applies, and nothing is when that isn't what they chose.
    pub fn connect_tracker(
        self: &Arc<Self>,
        place: &CheckoutPlace,
        shown: &str,
        exchange: Exchange,
    ) -> Result<(TrackerStatus, Option<RuleAdded>), ConnectError> {
        let before = self.tracker_now(place)?;
        let was = before.yes().map_err(ConnectError::CantConnect)?;
        let changed = || ConnectError::Changed(shown.to_string());
        if was.id(before.project) != shown {
            return Err(changed());
        }
        let added = match was.exchange == exchange {
            true => None,
            false => self.save_exchange(&before.source, exchange)?,
        };
        let now = self.tracker_now(place)?;
        let yes = now.yes().map_err(ConnectError::NotInEffect)?;
        if (now.project, &yes.proposal) != (before.project, &was.proposal) {
            return Err(changed());
        }
        if yes.exchange != exchange {
            return Err(ConnectError::NotInEffect(yes.exchange.lines().join("; ")));
        }
        let period = lock(&self.state).connect_tracker(now.project, &yes, now_ms())?;
        self.tokens.forget();
        crate::log!(
            "tracker of {}: connected to {} (connection {}): {}",
            now.source.display(),
            yes.proposal.place(),
            period.tracker.0,
            exchange.lines().join("; ")
        );
        self.stop_asking(&super::agreements::question_of(
            now.project,
            &Subject::Connection(yes.proposal),
        ));
        self.context_answered(&now.source);
        Ok((self.tracker_status(place)?, added))
    }

    /// Writes `exchange` into the local file of the project at `source`, which has to count as the user's.
    fn save_exchange(&self, source: &std::path::Path, exchange: Exchange) -> Result<Option<RuleAdded>, ConnectError> {
        let local = self.local_config(source);
        let refused = |why| {
            Err(ConnectError::NotYourFile {
                file: source.join(crate::config::PITON_DIR).join(crate::trust::LOCAL_CONFIG),
                why,
            })
        };
        match local {
            LocalOrigin::User => {}
            LocalOrigin::Repository => {
                return refused(
                    "it's in Git, was once, or links into a repository. Take it out of Git, then run `piton trust reset \
                     --local-files`",
                );
            }
            LocalOrigin::Unverified => return refused("it's a link, or the project isn't in Git"),
            LocalOrigin::Unknown => return refused("Piton can't tell whether it came with the repository"),
        }
        let file = ConfigFile {
            level: WriteLevel::Repository {
                source: source.to_path_buf(),
                local,
            },
            sharing: Sharing::Local,
        };
        let changes = changes(&SyncTable::answering(&exchange)).map_err(ConnectError::NotSaved)?;
        file.write(&self.config().paths, &changes)
            .map_err(|e| ConnectError::NotSaved(e.to_string()))
    }

    /// Ends the connection of `place`'s project. The tracker its files name now isn't asked about again. It works also when
    /// the files can't be read.
    pub fn disconnect_tracker(self: &Arc<Self>, place: &CheckoutPlace) -> Result<TrackerStatus, ConnectError> {
        let now = self.tracker_now(place)?;
        let no = now.subject();
        let had = lock(&self.state).disconnect_tracker(now.project, no.as_ref(), now_ms())?;
        self.tokens.forget();
        crate::log!(
            "tracker of {}: {}",
            now.source.display(),
            match had {
                true => "disconnected",
                false => "declined",
            }
        );
        if let Some(no) = no {
            self.stop_asking(&super::agreements::question_of(now.project, &no));
        }
        self.context_answered(&now.source);
        self.tracker_status(place)
    }

    /// The user's no to `proposal`, which a session asked about while `over` was the connection.
    pub(super) fn decline_tracker(
        self: &Arc<Self>,
        place: &CheckoutPlace,
        project: ProjectId,
        proposal: &Proposal,
        over: Option<&KeptConnection>,
    ) -> Result<Declined, StateError> {
        let declined = lock(&self.state).decline_tracker(project, proposal, over, now_ms())?;
        self.tokens.forget();
        crate::log!(
            "tracker of {}: {} declined{}",
            place.source().display(),
            proposal.place(),
            match declined {
                Declined::Kept => "",
                Declined::Disconnected => ", and disconnected",
                Declined::Outdated => ", after the project was connected anew: nothing changed",
            }
        );
        self.context_answered(place.source());
        Ok(declined)
    }

    /// The tracker to ask about when a session starts at `place`: one that can be connected, isn't as it is now, and that the
    /// user hasn't said no to.
    pub(super) fn tracker_to_ask(&self, place: &CheckoutPlace) -> Result<Option<ToConnect>, ConnectError> {
        let now = self.tracker_now(place)?;
        let over = match self.standing_now(&now)? {
            Standing::Connected(_) => return Ok(None),
            Standing::NotConnected => None,
            Standing::Paused { kept, .. } => Some(Box::new(kept)),
        };
        if self.declined(&now)? {
            return Ok(None);
        }
        Ok(match (now.subject(), now.id()) {
            (Some(subject), Some(shown)) => Some(ToConnect {
                project: now.project,
                subject,
                shown,
                over,
            }),
            // `piton tracker status` says why.
            (None, _) | (_, None) => None,
        })
    }
}

/// `table` as changes of a file: each key it answers. One it doesn't stays as the user has it.
fn changes(table: &SyncTable) -> Result<Vec<KeyChange>, String> {
    let SyncTable {
        bring_in,
        share_new_items,
        others_issues,
    } = table;
    let changes = [
        ("sync.bring_in", serde_json::json!(bring_in)),
        ("sync.share_new_items", serde_json::json!(share_new_items)),
        ("sync.others_issues", serde_json::json!(others_issues)),
    ];
    let answered = changes.into_iter().filter(|(_, value)| !value.is_null());
    KeyChange::from_changes(answered.map(|(key, value)| (key.to_string(), value)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::tables::sync::OthersIssues, tracker::connection::ComesIn};

    /// A narrower answer doesn't ask where others' issues go, so it leaves what the user set for that.
    #[test]
    fn only_what_was_asked_is_written() {
        let keys = |comes_in| -> Vec<String> {
            let exchange = Exchange {
                comes_in,
                share_new_items: false,
            };
            let changes = changes(&SyncTable::answering(&exchange)).unwrap();
            assert!(
                changes.iter().all(|change| change.value.is_some()),
                "nothing is removed"
            );
            changes.iter().map(|change| change.key.to_string()).collect()
        };
        let narrow = ["sync.bring_in", "sync.share_new_items"];
        assert_eq!(keys(ComesIn::Picked), narrow);
        assert_eq!(keys(ComesIn::AssignedToMe), narrow);
        let everything = ComesIn::Everything {
            others_issues: OthersIssues::Inbox,
        };
        assert_eq!(keys(everything), [narrow[0], narrow[1], "sync.others_issues"]);
    }
}
