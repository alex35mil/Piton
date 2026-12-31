//! A delivery: one branch on its way into another, an attempt's whole work or one part of it. What landed is a [`Merge`],
//! with or without a forge; a [`PullRequest`] is the forge's copy of a delivery, as last read.
//!
//! ```text
//!   Open ──▶ Submitted ──▶ Merged
//!    │ │         │           ▲
//!    │ └─────────┼───────────┤   landed without a submission, or though it was dropped
//!    └────┬──────┘           │
//!         ▼                  │
//!      Dropped ──────────────┘   (back to Open or Submitted when its attempt is reopened)
//! ```

use super::refusal::ItemRefusal;
use crate::session::context::{Checks, PullState};

/// A delivery's row, unique on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeliveryId(pub u64);

/// How something landed in a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeWay {
    /// The forge merged its pull request.
    PullRequest,
    /// The daemon merged it, without a forge.
    Local,
    /// Its commits were made on the target.
    Direct,
    /// Merged elsewhere, and found there.
    Outside,
}

/// Something that landed, to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    /// The branch it landed in: not always the one it was meant for.
    pub target: String,
    pub commit: String,
    pub how: MergeWay,
    /// When it landed (Unix ms).
    pub at: u64,
}

impl From<Landed> for Merge {
    fn from(landed: Landed) -> Self {
        Merge {
            target: landed.target,
            commit: Some(landed.commit),
            how: landed.how,
            at: landed.at,
        }
    }
}

/// What landed in a branch, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merge {
    pub target: String,
    /// None only for merges from before Piton kept it.
    pub commit: Option<String>,
    pub how: MergeWay,
    pub at: u64,
}

/// Why a delivery won't ship.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    GivenUp,
    /// Another delivery takes its place.
    Replaced,
    /// Its attempt was dropped.
    AttemptDropped,
    /// The work is done, the user says, and Piton found no merge.
    LandedUnseen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryState {
    /// Being worked on.
    Open,
    /// On its way: its pull request is open, or its merge was asked for.
    Submitted,
    Merged(Merge),
    Dropped(DropReason),
    /// Dropped by itself, and merged anyway: recorded, but not what its attempt shipped.
    MergedAnyway {
        merge: Merge,
        dropped: DropDelivery,
    },
}

/// What dropping a delivery by itself can mean: the other reasons come with its attempt's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropDelivery {
    GivenUp,
    Replaced,
}

/// What an attempt's end does to a delivery that hasn't merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptEnd {
    Dropped,
    /// Kept, though Piton found no merge.
    Unseen,
}

/// What moves a delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryEvent {
    /// It's on its way; again is fine.
    Submit,
    /// It landed, also after it was dropped.
    Land(Merge),
    Drop(DropDelivery),
    /// Its attempt ended.
    AttemptEnded(AttemptEnd),
    /// Its attempt goes on: what the end dropped is back, submitted when it has a pull request.
    AttemptReopened {
        has_pull_request: bool,
    },
}

impl DeliveryState {
    /// The state after `event`.
    pub fn next(self, event: DeliveryEvent) -> Result<DeliveryState, ItemRefusal> {
        use DeliveryState::{Dropped, Merged, MergedAnyway, Open, Submitted};
        match (self, event) {
            (Open | Submitted, DeliveryEvent::Submit) => Ok(Submitted),
            (
                Open | Submitted | Dropped(DropReason::AttemptDropped | DropReason::LandedUnseen),
                DeliveryEvent::Land(merge),
            ) => Ok(Merged(merge)),
            (Dropped(DropReason::GivenUp), DeliveryEvent::Land(merge)) => Ok(MergedAnyway {
                merge,
                dropped: DropDelivery::GivenUp,
            }),
            (Dropped(DropReason::Replaced), DeliveryEvent::Land(merge)) => Ok(MergedAnyway {
                merge,
                dropped: DropDelivery::Replaced,
            }),
            (Open | Submitted, DeliveryEvent::Drop(DropDelivery::GivenUp)) => Ok(Dropped(DropReason::GivenUp)),
            (Open | Submitted, DeliveryEvent::Drop(DropDelivery::Replaced)) => Ok(Dropped(DropReason::Replaced)),
            (Open | Submitted, DeliveryEvent::AttemptEnded(AttemptEnd::Dropped)) => {
                Ok(Dropped(DropReason::AttemptDropped))
            }
            (Open | Submitted, DeliveryEvent::AttemptEnded(AttemptEnd::Unseen)) => {
                Ok(Dropped(DropReason::LandedUnseen))
            }
            (
                Dropped(DropReason::AttemptDropped | DropReason::LandedUnseen),
                DeliveryEvent::AttemptReopened { has_pull_request },
            ) => Ok(match has_pull_request {
                true => Submitted,
                false => Open,
            }),
            // What merged, or was dropped by itself, stays so whatever its attempt does.
            (state @ (Merged(_) | MergedAnyway { .. } | Dropped(_)), DeliveryEvent::AttemptEnded(_))
            | (
                state @ (Open
                | Submitted
                | Merged(_)
                | MergedAnyway { .. }
                | Dropped(DropReason::GivenUp | DropReason::Replaced)),
                DeliveryEvent::AttemptReopened { .. },
            ) => Ok(state),
            (
                Merged(_) | MergedAnyway { .. },
                DeliveryEvent::Submit | DeliveryEvent::Land(_) | DeliveryEvent::Drop(_),
            ) => Err(ItemRefusal::DeliveryMerged),
            (Dropped(_), DeliveryEvent::Submit | DeliveryEvent::Drop(_)) => Err(ItemRefusal::DeliveryDropped),
        }
    }

    /// What it is to its attempt.
    pub fn outcome(&self) -> DeliveryOutcome {
        match self {
            DeliveryState::Open | DeliveryState::Submitted => DeliveryOutcome::UnderWay,
            DeliveryState::Merged(_) => DeliveryOutcome::Shipped,
            DeliveryState::Dropped(_) | DeliveryState::MergedAnyway { .. } => DeliveryOutcome::Discarded,
        }
    }
}

/// What a delivery is to its attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryOutcome {
    /// It can still ship: an attempt has one such delivery at a time.
    UnderWay,
    /// It's work the attempt meant to ship, and did.
    Shipped,
    /// It isn't the attempt's work any more, also when it merged anyway.
    Discarded,
}

/// A repository on a forge, its host included: `github:github.com/owner/name`, in lower case, since GitHub's names have
/// none.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ForgeRepository(String);

impl ForgeRepository {
    /// `name` (`owner/name`) on GitHub at `host`. None when either isn't one.
    pub fn github(host: &str, name: &str) -> Option<Self> {
        Self::parse(&format!("github:{host}/{name}"))
    }

    /// One as [`ForgeRepository::as_str`] writes it.
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.strip_prefix("github:")?.split('/').collect();
        let named = |part: &&str| !part.is_empty() && !part.contains(['#', ':']) && !part.contains(char::is_whitespace);
        match parts.len() == 3 && parts.iter().all(named) {
            true => Some(ForgeRepository(text.to_lowercase())),
            false => None,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A pull request to record for a delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    pub repository: ForgeRepository,
    pub number: u64,
    pub url: String,
    pub title: String,
}

/// A pull request's state and checks as last read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullRequestRead {
    pub state: PullState,
    pub checks: Option<Checks>,
    pub at: u64,
}

/// The forge's copy of a delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub repository: ForgeRepository,
    pub number: u64,
    pub url: String,
    pub title: String,
    /// None until it's read.
    pub read: Option<PullRequestRead>,
}

/// What a read of the forge found a pull request to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundPullRequest {
    Draft,
    Open,
    /// Closed without merging.
    Closed,
    /// Merged, with where, as which commit, and when.
    Merged {
        target: String,
        commit: String,
        at: u64,
    },
}

/// One read of a pull request, at `at` (Unix ms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestReading {
    pub found: FoundPullRequest,
    pub checks: Option<Checks>,
    pub at: u64,
}

/// What a read of a pull request changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadingOutcome {
    /// Nothing: a newer read is kept.
    Outdated,
    /// Its state and checks.
    Kept(PullRequestRead),
    /// It merged since, which nobody recorded yet: its delivery lands too.
    Lands { read: PullRequestRead, landed: Landed },
}

impl PullRequestReading {
    /// What this read changes for a pull request last read as `known`, of a delivery at `delivery`.
    pub fn outcome(self, known: Option<PullRequestRead>, delivery: &DeliveryState) -> ReadingOutcome {
        let (checks, read_at) = (self.checks, self.at);
        let kept = |state| PullRequestRead {
            state,
            checks,
            at: read_at,
        };
        let before = match known {
            Some(known) if known.at > read_at => return ReadingOutcome::Outdated,
            Some(known) => Some(known.state),
            None => None,
        };
        match (self.found, before) {
            // It stays merged. And only the merge itself lands the delivery, never its checks later: the work may have been
            // reopened since.
            (
                FoundPullRequest::Draft
                | FoundPullRequest::Open
                | FoundPullRequest::Closed
                | FoundPullRequest::Merged { .. },
                Some(PullState::Merged),
            ) => ReadingOutcome::Kept(kept(PullState::Merged)),
            (FoundPullRequest::Draft, Some(PullState::Draft | PullState::Open | PullState::Closed) | None) => {
                ReadingOutcome::Kept(kept(PullState::Draft))
            }
            (FoundPullRequest::Open, Some(PullState::Draft | PullState::Open | PullState::Closed) | None) => {
                ReadingOutcome::Kept(kept(PullState::Open))
            }
            (FoundPullRequest::Closed, Some(PullState::Draft | PullState::Open | PullState::Closed) | None) => {
                ReadingOutcome::Kept(kept(PullState::Closed))
            }
            (
                FoundPullRequest::Merged { target, commit, at },
                Some(PullState::Draft | PullState::Open | PullState::Closed) | None,
            ) => match delivery {
                // Whoever merged it recorded that already.
                DeliveryState::Merged(_) | DeliveryState::MergedAnyway { .. } => {
                    ReadingOutcome::Kept(kept(PullState::Merged))
                }
                DeliveryState::Open | DeliveryState::Submitted | DeliveryState::Dropped(_) => ReadingOutcome::Lands {
                    read: kept(PullState::Merged),
                    landed: Landed {
                        target,
                        commit,
                        how: MergeWay::PullRequest,
                        at,
                    },
                },
            },
        }
    }
}

/// A delivery to add. It's open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDelivery {
    pub branch: String,
    pub target: String,
    /// What a part does; none for a whole attempt's.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub id: DeliveryId,
    /// Its place in its attempt, from 1.
    pub position: u32,
    /// What a part does. None for a whole attempt's, and for one dropped before its attempt shipped in parts, also when it
    /// merged anyway.
    pub title: Option<String>,
    pub branch: String,
    pub target: String,
    pub state: DeliveryState,
    /// When it was first submitted, whatever became of it since.
    pub submitted_at: Option<u64>,
    /// In the order they were recorded.
    pub pull_requests: Vec<PullRequest>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every state with every event.
    #[test]
    fn a_delivery_ships_once() {
        use DeliveryState::{Dropped, Merged, MergedAnyway, Open, Submitted};
        use DropReason::{AttemptDropped, GivenUp, LandedUnseen, Replaced};
        let merge = |at| Merge {
            target: "main".into(),
            commit: None,
            how: MergeWay::Local,
            at,
        };
        let events = [
            DeliveryEvent::Submit,
            DeliveryEvent::Land(merge(2)),
            DeliveryEvent::Drop(DropDelivery::GivenUp),
            DeliveryEvent::Drop(DropDelivery::Replaced),
            DeliveryEvent::AttemptEnded(AttemptEnd::Dropped),
            DeliveryEvent::AttemptEnded(AttemptEnd::Unseen),
            DeliveryEvent::AttemptReopened { has_pull_request: true },
            DeliveryEvent::AttemptReopened {
                has_pull_request: false,
            },
        ];
        let landed = || Ok(Merged(merge(2)));
        let gone = || Err(ItemRefusal::DeliveryDropped);
        let shipped = || Err(ItemRefusal::DeliveryMerged);
        let live = |state: DeliveryState| {
            [
                Ok(Submitted),
                landed(),
                Ok(Dropped(GivenUp)),
                Ok(Dropped(Replaced)),
                Ok(Dropped(AttemptDropped)),
                Ok(Dropped(LandedUnseen)),
                Ok(state.clone()),
                Ok(state),
            ]
        };
        // Dropped with its attempt, it comes back with it.
        let ended = |why| {
            let stays = || Ok(Dropped(why));
            let (with_pull, without) = (Ok(Submitted), Ok(Open));
            [gone(), landed(), gone(), gone(), stays(), stays(), with_pull, without]
        };
        let dropped = |why, dropped| {
            let stays = || Ok(Dropped(why));
            let anyway = Ok(MergedAnyway {
                merge: merge(2),
                dropped,
            });
            [gone(), anyway, gone(), gone(), stays(), stays(), stays(), stays()]
        };
        let merged = |state: DeliveryState| {
            let stays = || Ok(state.clone());
            [
                shipped(),
                shipped(),
                shipped(),
                shipped(),
                stays(),
                stays(),
                stays(),
                stays(),
            ]
        };
        let anyway = MergedAnyway {
            merge: merge(1),
            dropped: DropDelivery::GivenUp,
        };
        for (state, after) in [
            (Open, live(Open)),
            (Submitted, live(Submitted)),
            (Merged(merge(1)), merged(Merged(merge(1)))),
            (anyway.clone(), merged(anyway)),
            (Dropped(GivenUp), dropped(GivenUp, DropDelivery::GivenUp)),
            (Dropped(Replaced), dropped(Replaced, DropDelivery::Replaced)),
            (Dropped(AttemptDropped), ended(AttemptDropped)),
            (Dropped(LandedUnseen), ended(LandedUnseen)),
        ] {
            for (event, after) in events.iter().zip(after) {
                assert_eq!(state.clone().next(event.clone()), after, "{state:?} {event:?}");
            }
        }
    }

    /// Only a merge nobody recorded lands a delivery, and no read takes a merge or a newer read back.
    #[test]
    fn a_reading_lands_a_delivery_once() {
        let merge = || Merge {
            target: "main".into(),
            commit: None,
            how: MergeWay::Local,
            at: 1,
        };
        let states = [PullState::Draft, PullState::Open, PullState::Closed, PullState::Merged];
        let deliveries = [
            (DeliveryState::Open, true),
            (DeliveryState::Submitted, true),
            (DeliveryState::Dropped(DropReason::GivenUp), true),
            (DeliveryState::Merged(merge()), false),
            (
                DeliveryState::MergedAnyway {
                    merge: merge(),
                    dropped: DropDelivery::Replaced,
                },
                false,
            ),
        ];
        let found = [
            (FoundPullRequest::Draft, PullState::Draft),
            (FoundPullRequest::Open, PullState::Open),
            (FoundPullRequest::Closed, PullState::Closed),
            (
                FoundPullRequest::Merged {
                    target: "main".into(),
                    commit: "c1".into(),
                    at: 5,
                },
                PullState::Merged,
            ),
        ];
        let read = |state, at| PullRequestRead {
            state,
            checks: None,
            at,
        };
        for (found, state) in found {
            for known in std::iter::once(None).chain(states.map(Some)) {
                for (delivery, unrecorded) in &deliveries {
                    let outcome = |at| {
                        let reading = PullRequestReading {
                            found: found.clone(),
                            checks: None,
                            at,
                        };
                        reading.outcome(known.map(|state| read(state, 10)), delivery)
                    };
                    let what = format!("{found:?} after {known:?} for {delivery:?}");
                    if known.is_some() {
                        assert_eq!(outcome(9), ReadingOutcome::Outdated, "{what}");
                    }
                    let was_merged = known == Some(PullState::Merged);
                    let kept = read(if was_merged { PullState::Merged } else { state }, 10);
                    match outcome(10) {
                        ReadingOutcome::Lands { read, landed } => {
                            assert!(state == PullState::Merged && !was_merged && *unrecorded, "{what}");
                            assert_eq!((read, landed.commit.as_str(), landed.at), (kept, "c1", 5), "{what}");
                        }
                        ReadingOutcome::Kept(read) => {
                            assert!(state != PullState::Merged || was_merged || !unrecorded, "{what}");
                            assert_eq!(read, kept, "{what}");
                        }
                        ReadingOutcome::Outdated => panic!("{what}"),
                    }
                }
            }
        }
    }

    #[test]
    fn a_repository_is_one_whatever_its_case() {
        let repository = ForgeRepository::github("GitHub.com", "Owner/Name").unwrap();
        assert_eq!(repository.as_str(), "github:github.com/owner/name");
        assert_eq!(ForgeRepository::parse(repository.as_str()), Some(repository));
        for name in ["name", "owner/", "a/b/c", "a b/c", "o/r#1"] {
            assert_eq!(ForgeRepository::github("github.com", name), None, "{name}");
        }
        assert_eq!(ForgeRepository::parse("gitlab:gitlab.com/a/b"), None);
    }
}
