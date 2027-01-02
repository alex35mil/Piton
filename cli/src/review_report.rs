//! What a reviewer found: its findings and its signoff. The apps' card of a review shows them (`session/tool_view.rs`), also of
//! one that's no item's, and an item's review keeps them as a [`ReviewReport`] (`work/review.rs`).
//!
//! The pi package asks the reviewer for this form and checks its answer (`extensions/review/engine/findings.ts`). Its fields
//! are camelCase there and snake_case here.

use serde::{Deserialize, Serialize};

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub id: String,
    pub title: String,
    pub severity: Severity,
    pub problem: String,
    #[serde(alias = "useCase")]
    pub use_case: String,
    pub impact: String,
    pub resolution: String,
    /// The decision only the user can make, when there is one.
    #[serde(alias = "userDecision", default, skip_serializing_if = "Option::is_none")]
    pub user_decision: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocking,
    Note,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signoff {
    Approved,
    Blocked,
}

/// A whole report whose parts fit together, by the same rules as the pi package's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub struct ReviewReport {
    findings: Vec<Finding>,
    signoff: Signoff,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unchecked {
    findings: Vec<Finding>,
    signoff: Signoff,
}

/// Why a report's parts don't fit together.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReportError {
    /// Findings are answered by their number, so each has its own.
    #[error("finding {place} has to be F{place}, and is {id:?}")]
    Numbering { place: usize, id: String },
    #[error("finding {id} has an empty text")]
    EmptyText { id: String },
    #[error("an approved review has a blocking finding")]
    ApprovedWithBlocking,
    #[error("a blocked review has no blocking finding")]
    BlockedWithoutBlocking,
}

impl ReviewReport {
    pub fn new(findings: Vec<Finding>, signoff: Signoff) -> Result<Self, ReportError> {
        for (index, finding) in findings.iter().enumerate() {
            let (place, id) = (index + 1, finding.id.clone());
            if id != format!("F{place}") {
                return Err(ReportError::Numbering { place, id });
            }
            let texts = [
                &finding.title,
                &finding.problem,
                &finding.use_case,
                &finding.impact,
                &finding.resolution,
            ];
            if texts
                .into_iter()
                .chain(&finding.user_decision)
                .any(|text| text.trim().is_empty())
            {
                return Err(ReportError::EmptyText { id });
            }
        }
        let blocking = findings.iter().any(|finding| match finding.severity {
            Severity::Blocking => true,
            Severity::Note => false,
        });
        match (signoff, blocking) {
            (Signoff::Approved, true) => Err(ReportError::ApprovedWithBlocking),
            (Signoff::Blocked, false) => Err(ReportError::BlockedWithoutBlocking),
            (Signoff::Approved, false) | (Signoff::Blocked, true) => Ok(Self { findings, signoff }),
        }
    }

    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    pub fn signoff(&self) -> Signoff {
        self.signoff
    }
}

impl TryFrom<Unchecked> for ReviewReport {
    type Error = ReportError;

    fn try_from(Unchecked { findings, signoff }: Unchecked) -> Result<Self, ReportError> {
        Self::new(findings, signoff)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A report with one finding, or none when it approves.
    pub(crate) fn report(signoff: Signoff) -> ReviewReport {
        let findings = match signoff {
            Signoff::Approved => vec![],
            Signoff::Blocked => vec![finding("F1", Severity::Blocking)],
        };
        ReviewReport::new(findings, signoff).unwrap()
    }

    pub(crate) fn finding(id: &str, severity: Severity) -> Finding {
        Finding {
            id: id.into(),
            title: "Payout can start before review".into(),
            severity,
            problem: "The check runs after the payout.".into(),
            use_case: "A user asks for a payout.".into(),
            impact: "Money leaves without a review.".into(),
            resolution: "Check first.".into(),
            user_decision: None,
        }
    }

    /// As the pi package writes one to `report.json`, and back as it's kept.
    #[test]
    fn the_packages_report_is_read_and_kept() {
        let written = json!({"findings": [{"id": "F1", "title": "t", "severity": "blocking", "problem": "p",
            "useCase": "u", "impact": "i", "resolution": "r", "userDecision": null}], "signoff": "blocked"});
        let report: ReviewReport = serde_json::from_value(written).unwrap();
        assert_eq!(report.signoff(), Signoff::Blocked);
        assert_eq!(report.findings()[0].use_case, "u");
        let kept = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<ReviewReport>(&kept).unwrap(), report);
    }

    #[test]
    fn a_report_that_doesnt_fit_together_is_refused() {
        use Severity::{Blocking, Note};
        let of = |findings: Vec<Finding>, signoff| ReviewReport::new(findings, signoff);
        assert!(of(vec![finding("F1", Note)], Signoff::Approved).is_ok());
        assert!(of(vec![finding("F1", Note), finding("F2", Blocking)], Signoff::Blocked).is_ok());
        assert_eq!(
            of(vec![finding("F1", Blocking)], Signoff::Approved),
            Err(ReportError::ApprovedWithBlocking)
        );
        for findings in [vec![], vec![finding("F1", Note)]] {
            assert_eq!(of(findings, Signoff::Blocked), Err(ReportError::BlockedWithoutBlocking));
        }
        for ids in [vec!["F2"], vec!["F1", "F1"], vec!["F1", "F3"]] {
            let findings = ids.iter().map(|id| finding(id, Note)).collect();
            assert!(
                matches!(of(findings, Signoff::Approved), Err(ReportError::Numbering { .. })),
                "{ids:?}"
            );
        }
        let empty = |change: fn(&mut Finding)| {
            let mut finding = finding("F1", Note);
            change(&mut finding);
            assert_eq!(
                of(vec![finding], Signoff::Approved),
                Err(ReportError::EmptyText { id: "F1".into() })
            );
        };
        empty(|finding| finding.title = " ".into());
        empty(|finding| finding.problem = String::new());
        empty(|finding| finding.use_case = "\n".into());
        empty(|finding| finding.impact = String::new());
        empty(|finding| finding.resolution = String::new());
        empty(|finding| finding.user_decision = Some(" ".into()));
        // Read as JSON, the same holds, and so do the fields there are.
        let refused = |value: Value| assert!(serde_json::from_value::<ReviewReport>(value).is_err());
        refused(json!({"findings": [], "signoff": "blocked"}));
        refused(json!({"findings": [], "signoff": "approved", "score": 3}));
    }
}
