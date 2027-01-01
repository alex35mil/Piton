//! Bringing a branch in a source checkout up to its remote after a pull request into it shipped. The rules are
//! `project/update.rs`'s; a session's workflow asks for it (`agent/source_updates.rs`).

use std::{path::Path, sync::Arc};

use serde::Serialize;

use super::Daemon;
use crate::{
    project::{
        depot::Depot,
        place::CheckoutPlace,
        update::{self, Blocked, GitRunner, Sha, SourceAnswer, SourcePlan, UpdateError},
    },
    session::lock,
};

/// What an update came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceUpdated {
    /// It already had the remote's commit.
    Current,
    /// It's at the remote's commit now.
    Updated { target: Sha },
    /// The remote no longer has the branch: nothing to update.
    Gone,
    /// Left as it is: updating it would touch or lose the user's work, or their setting says no.
    Left { reason: String },
    /// Neither the project's default branch nor a base its workflow records name.
    NotTracked,
}

/// Why a branch wasn't updated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceUpdateError {
    /// The update changes protected files: ask the user, then send it again with their answer.
    #[error(transparent)]
    Blocked(Box<Blocked>),
    #[error("{message}")]
    Failed { message: String },
}

fn failed(e: impl std::fmt::Display) -> SourceUpdateError {
    SourceUpdateError::Failed { message: e.to_string() }
}

impl Daemon {
    /// Brings `branch` in `source` up to its remote. It holds the source's lock, so it never runs beside a worker's
    /// creation there.
    pub async fn update_source_branch(
        self: &Arc<Self>,
        source: &Path,
        branch: &str,
        answer: SourceAnswer,
    ) -> Result<SourceUpdated, SourceUpdateError> {
        let started = std::time::Instant::now();
        let outcome = self.update_branch(source, branch, answer).await;
        let at = format!("source {}: {branch}", source.display());
        let took = started.elapsed().as_millis();
        match &outcome {
            Ok(SourceUpdated::Current) => crate::log!("{at}: up to date ({took}ms)"),
            Ok(SourceUpdated::Updated { target }) => crate::log!("{at}: updated to {target} ({took}ms)"),
            Ok(SourceUpdated::Gone) => crate::log!("{at}: origin no longer has it ({took}ms)"),
            Ok(SourceUpdated::Left { reason }) => crate::log!("{at}: left as it is: {reason} ({took}ms)"),
            Ok(SourceUpdated::NotTracked) => {
                crate::log!("{at}: not updated: not the default branch or a workflow's base")
            }
            Err(SourceUpdateError::Blocked(blocked)) => {
                crate::log!("{at}: asks about protected files: {}", blocked.files.join(", "))
            }
            Err(SourceUpdateError::Failed { message }) => crate::log!("{at}: not updated: {message} ({took}ms)"),
        }
        outcome
    }

    async fn update_branch(
        self: &Arc<Self>,
        source: &Path,
        branch: &str,
        answer: SourceAnswer,
    ) -> Result<SourceUpdated, SourceUpdateError> {
        // An agent names the branch: only ones the user's work ships into.
        let tracked = {
            let (daemon, source, branch) = (self.clone(), source.to_path_buf(), branch.to_string());
            tokio::task::spawn_blocking(move || daemon.ships_into(&source, &branch))
                .await
                .map_err(failed)??
        };
        if !tracked {
            return Ok(SourceUpdated::NotTracked);
        }
        let _held = self.source_lock(source).await.map_err(failed)?;
        let place = CheckoutPlace::kept_source(source).map_err(failed)?;
        let opened = self.open_depot(&place).await.map_err(failed)?;
        let (git, depot) = self.checkout_git(&place, opened).await.map_err(failed)?;
        let filter = self.source_filter(source);
        let rule = crate::project::protected_files_rule(source, &self.config().paths, &filter).map_err(failed)?;
        let (source, branch) = (source.to_path_buf(), branch.to_string());
        tokio::task::spawn_blocking(move || bring_up(&git, &depot, &source, &branch, &answer, rule))
            .await
            .map_err(failed)?
    }

    /// Whether `branch` is `source`'s default branch or one its workflow records name as a base.
    fn ships_into(&self, source: &Path, branch: &str) -> Result<bool, SourceUpdateError> {
        // A source with no known default branch still has its records.
        if crate::project::default_branch(source).is_ok_and(|default| default == branch) {
            return Ok(true);
        }
        let bases = lock(&self.state).base_branches(source).map_err(failed)?;
        Ok(bases.contains(branch))
    }
}

/// Plans and applies one update. Blocking: Git.
fn bring_up(
    git: &dyn GitRunner,
    depot: &Depot,
    source: &Path,
    branch: &str,
    answer: &SourceAnswer,
    rule: crate::config::PermissionMode,
) -> Result<SourceUpdated, SourceUpdateError> {
    let plan = match update::plan_source(git, depot, source, branch, answer, rule) {
        Ok(plan) => plan,
        Err(UpdateError::Blocked(blocked)) => return Err(SourceUpdateError::Blocked(blocked)),
        // The user's own rule, not a failure.
        Err(e @ UpdateError::Denied { .. }) => return Ok(SourceUpdated::Left { reason: e.to_string() }),
        Err(
            e @ (UpdateError::Connection { .. }
            | UpdateError::Authentication { .. }
            | UpdateError::Fetch { .. }
            | UpdateError::NoBranch { .. }
            | UpdateError::Apply { .. }
            | UpdateError::Merge { .. }
            | UpdateError::Checkout { .. }
            | UpdateError::Ref { .. }),
        ) => return Err(failed(e)),
    };
    update::apply(git, source, &plan).map_err(failed)?;
    Ok(match plan {
        SourcePlan::Current => SourceUpdated::Current,
        SourcePlan::FastForward { target, .. }
        | SourcePlan::MoveRef { target, .. }
        | SourcePlan::Create { target, .. } => SourceUpdated::Updated { target },
        SourcePlan::Gone { .. } => SourceUpdated::Gone,
        SourcePlan::Stale { reason } => SourceUpdated::Left { reason },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::PermissionMode,
        project::update::tests::{Recorder, approve, push, repos},
    };

    fn update(source: &Path, answer: SourceAnswer, rule: PermissionMode) -> Result<SourceUpdated, SourceUpdateError> {
        let depot = crate::project::depot::tests::of(source);
        bring_up(&Recorder::default(), &depot, source, "main", &answer, rule)
    }

    #[test]
    fn an_update_says_what_it_came_to() {
        let (_dir, source, upstream) = repos();
        let ask = || SourceAnswer::Ask;
        assert_eq!(update(&source, ask(), PermissionMode::Ask), Ok(SourceUpdated::Current));
        let target = push(&upstream, &[("src/lib.rs", Some("x"))]);
        assert_eq!(
            update(&source, ask(), PermissionMode::Ask),
            Ok(SourceUpdated::Updated { target })
        );

        // Protected files: asked, approved for that commit, or the user's rule.
        let target = push(&upstream, &[(".piton/config.toml", Some(""))]);
        assert!(matches!(
            update(&source, ask(), PermissionMode::Ask),
            Err(SourceUpdateError::Blocked(b)) if b.target == target
        ));
        assert!(matches!(
            update(&source, ask(), PermissionMode::Deny),
            Ok(SourceUpdated::Left { reason }) if reason.contains("update_protected_files")
        ));
        // An approval of other files than it changes now asks again.
        let other = approve(&target, &[".pi/settings.json"]);
        assert!(matches!(
            update(&source, other, PermissionMode::Ask),
            Err(SourceUpdateError::Blocked(b)) if b.files == [".piton/config.toml"]
        ));
        let approved = approve(&target, &[".piton/config.toml"]);
        assert_eq!(
            update(&source, approved, PermissionMode::Ask),
            Ok(SourceUpdated::Updated { target })
        );

        // The user's uncommitted work stays, and says why.
        push(&upstream, &[("src/lib.rs", Some("y"))]);
        std::fs::write(source.join("README"), "edited").unwrap();
        assert!(matches!(
            update(&source, ask(), PermissionMode::Ask),
            Ok(SourceUpdated::Left { reason }) if reason.contains("uncommitted")
        ));
    }
}
