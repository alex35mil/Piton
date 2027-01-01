//! An incoming-PR review the pi package's `/pr` tools recorded for a checkout ([`unpublished_review`]), whose work a
//! worker's deletion names. A contract with the pi package; see "Workers" in docs/design.md. The record only ever adds to
//! what a deletion lists. Reading is forgiving: a missing, unreadable, or unknown record means "no review", never a refusal.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{SHARED_PATH, leftovers::UnpublishedReview, untrusted_text};

/// The largest record read, in bytes: they have a few hashes, and what the tools said.
const RECORD_LIMIT: u64 = 8 * 1024 * 1024;

/// The review recorded for this checkout when it has commits or progress that are on no branch and not published: a rebase,
/// or a fix commit. Records for other checkouts don't count, nor do the phases whose work Git shows. The record is
/// `.piton/.local/pull-requests/<number>/checkout.json`; the fields read here are a contract with
/// `pi/workflows/extensions/pr/state.ts`.
pub fn unpublished_review(checkout: &Path) -> Option<UnpublishedReview> {
    let records = checkout.join(SHARED_PATH).join("pull-requests");
    let canonical = std::fs::canonicalize(checkout).ok()?;
    std::fs::read_dir(&records).ok()?.flatten().find_map(|entry| {
        let number: u64 = entry.file_name().to_str()?.parse().ok()?;
        let text = untrusted_text(&entry.path().join("checkout.json"), RECORD_LIMIT).ok()??;
        let record: ReviewRecord = serde_json::from_str(&text).ok()?;
        if std::fs::canonicalize(&record.location.root).ok()? != canonical {
            return None;
        }
        let work = match record.phase {
            ReviewPhase::Prepared | ReviewPhase::ContributorReview | ReviewPhase::Fixes | ReviewPhase::Restored => {
                return None;
            }
            ReviewPhase::Rebasing => "rebase",
            ReviewPhase::Rebased => "rebase result",
            ReviewPhase::CommittingFixes | ReviewPhase::CommittedFixes => "fix commit",
        };
        Some(UnpublishedReview { number, work })
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum ReviewPhase {
    Prepared,
    ContributorReview,
    Fixes,
    Rebasing,
    Rebased,
    CommittingFixes,
    CommittedFixes,
    Restored,
}

#[derive(Deserialize)]
struct ReviewRecord {
    phase: ReviewPhase,
    location: ReviewLocation,
}

#[derive(Deserialize)]
struct ReviewLocation {
    root: PathBuf,
}
