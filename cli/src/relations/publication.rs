//! What an entity's worked-out Status still owes the tracker ([`Publication`]), kept with the entity so a restart loses nothing.
//! The value itself isn't kept: what's written is always the Status worked out at that moment, so only the newest is sent.
//! `daemon/status_publishing.rs` drives it.

use serde::{Deserialize, Serialize};

use super::{INTENT_HOLDS_MS, Lifecycle, TrackerItemStatus};

/// How long after a publish the tracker is checked (ms). An automation that a push, a pull request, or a close sets off has
/// had its turn by then.
pub const CHECKED_AFTER_MS: u64 = INTENT_HOLDS_MS;
/// How long after a publish a check still takes what it finds for an automation's doing (ms). One that comes later (the Mac
/// slept, or the daemon was stopped) may find what someone did meanwhile.
const AUTOMATIONS_WITHIN_MS: u64 = 5 * 60_000;

/// Where an entity's Status stands with the tracker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Publication {
    /// Nothing to do: the tracker has it, or someone moved the item since.
    Settled,
    /// To be written; with why the last try failed, when one did.
    Owed {
        attempt: Attempt,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        problem: Option<String>,
    },
    /// Written at this time (Unix ms), not checked yet.
    Published { at: u64, attempt: Attempt },
}

/// Which write of a value it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attempt {
    First,
    /// The tracker showed something else at the check: written once more, then left alone.
    PutBack,
}

/// What a read of the tracker means for an entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// Its publication is this now; the stage stays.
    Publication(Publication),
    /// The write is too young to judge: a read at this time (Unix ms) decides.
    Wait { until: u64 },
    /// Someone finished it on the tracker.
    Finished(Finish),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    Shipped,
    Canceled,
}

impl Publication {
    /// A value to write for the first time.
    pub fn owed() -> Self {
        Publication::Owed {
            attempt: Attempt::First,
            problem: None,
        }
    }

    /// What a read at `at` that found `status` means, when `expected` is the worked-out Status.
    pub fn seen(&self, status: &TrackerItemStatus, expected: Lifecycle, at: u64) -> Seen {
        let same = *status == TrackerItemStatus::Lifecycle { lifecycle: expected };
        match self {
            // The tracker doesn't have the value yet, so what it shows is old.
            Publication::Owed { .. } => Seen::Publication(self.clone()),
            Publication::Published { at: written, .. } if at < written.saturating_add(CHECKED_AFTER_MS) => Seen::Wait {
                until: written.saturating_add(CHECKED_AFTER_MS),
            },
            Publication::Published { .. } if same => Seen::Publication(Publication::Settled),
            Publication::Published {
                attempt: Attempt::First,
                at: written,
            } if at < written.saturating_add(AUTOMATIONS_WITHIN_MS) => Seen::Publication(Publication::Owed {
                attempt: Attempt::PutBack,
                problem: None,
            }),
            Publication::Published {
                attempt: Attempt::First | Attempt::PutBack,
                ..
            }
            | Publication::Settled => match status {
                TrackerItemStatus::Lifecycle {
                    lifecycle: Lifecycle::Done,
                } if !same => Seen::Finished(Finish::Shipped),
                TrackerItemStatus::Lifecycle {
                    lifecycle: Lifecycle::Canceled,
                } if !same => Seen::Finished(Finish::Canceled),
                TrackerItemStatus::Lifecycle {
                    lifecycle:
                        Lifecycle::Backlog
                        | Lifecycle::Todo
                        | Lifecycle::InProgress
                        | Lifecycle::InReview
                        | Lifecycle::Done
                        | Lifecycle::Canceled,
                }
                | TrackerItemStatus::Unmapped { .. } => Seen::Publication(Publication::Settled),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(lifecycle: Lifecycle) -> TrackerItemStatus {
        TrackerItemStatus::Lifecycle { lifecycle }
    }

    #[test]
    fn a_value_that_changed_after_a_publish_is_put_back_once() {
        let published = |attempt| Publication::Published { at: 1_000, attempt };
        let late = 1_000 + CHECKED_AFTER_MS;
        let review = Lifecycle::InReview;
        for other in [status(Lifecycle::InProgress), status(Lifecycle::Done)] {
            assert_eq!(
                published(Attempt::First).seen(&other, review, late - 1),
                Seen::Wait { until: late },
                "an automation may still act"
            );
            assert_eq!(
                published(Attempt::First).seen(&other, review, late),
                Seen::Publication(Publication::Owed {
                    attempt: Attempt::PutBack,
                    problem: None
                })
            );
        }
        assert_eq!(
            published(Attempt::First).seen(&status(review), review, late),
            Seen::Publication(Publication::Settled)
        );
        assert_eq!(
            published(Attempt::PutBack).seen(&status(Lifecycle::InProgress), review, late),
            Seen::Publication(Publication::Settled),
            "left alone"
        );
        assert_eq!(
            published(Attempt::PutBack).seen(&status(Lifecycle::Done), review, late),
            Seen::Finished(Finish::Shipped)
        );
    }

    #[test]
    fn a_check_that_comes_late_takes_what_it_finds_for_someone_s_decision() {
        let published = Publication::Published {
            at: 1_000,
            attempt: Attempt::First,
        };
        let late = 1_000 + AUTOMATIONS_WITHIN_MS;
        let review = Lifecycle::InReview;
        assert_eq!(
            published.seen(&status(Lifecycle::Canceled), review, late),
            Seen::Finished(Finish::Canceled)
        );
        assert_eq!(
            published.seen(&status(Lifecycle::Todo), review, late),
            Seen::Publication(Publication::Settled)
        );
    }

    #[test]
    fn only_a_finish_on_the_tracker_reaches_the_work() {
        let seen = |found, expected| Publication::Settled.seen(&found, expected, 1);
        let going = Lifecycle::InProgress;
        assert_eq!(seen(status(Lifecycle::Done), going), Seen::Finished(Finish::Shipped));
        assert_eq!(
            seen(status(Lifecycle::Canceled), going),
            Seen::Finished(Finish::Canceled)
        );
        for (found, expected) in [
            (status(Lifecycle::Todo), going),
            (status(Lifecycle::InReview), going),
            (TrackerItemStatus::Unmapped { name: "QA".into() }, going),
            (status(Lifecycle::Done), Lifecycle::Done),
            (status(Lifecycle::InProgress), Lifecycle::Done),
        ] {
            assert_eq!(seen(found, expected), Seen::Publication(Publication::Settled));
        }
        let owed = Publication::owed();
        assert_eq!(
            owed.seen(&status(Lifecycle::Done), going, 1),
            Seen::Publication(owed.clone()),
            "it's older than what Piton still has to write"
        );
    }
}
