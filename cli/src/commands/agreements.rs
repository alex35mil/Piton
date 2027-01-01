//! `piton agreements status|allow|deny|reset`: what a project's files propose, and the user's answers
//! (`crate::agreements`). An answer names a subject by the ID `status` printed, which is of everything it showed.

use std::{path::PathBuf, process::ExitCode};

use super::{
    AgreementsAction,
    control::{control, report},
};
use crate::{
    agreements::{Answer, Standing},
    config::DaemonConfig,
    daemon::{Agreements, ControlRequest, ControlResponse},
};

pub async fn run(action: AgreementsAction, config: &DaemonConfig) -> ExitCode {
    // Absolute here: the daemon runs in another folder.
    let (AgreementsAction::Status { workspace, .. }
    | AgreementsAction::Allow { workspace, .. }
    | AgreementsAction::Deny { workspace, .. }
    | AgreementsAction::Reset { workspace }) = &action;
    let workspace = workspace.clone().unwrap_or_else(|| PathBuf::from("."));
    let workspace = match std::path::absolute(&workspace) {
        Ok(workspace) => workspace,
        Err(e) => {
            eprintln!("piton: can't tell which project {} is: {e}", workspace.display());
            return ExitCode::FAILURE;
        }
    };
    let (request, json) = match action {
        AgreementsAction::Status { json, .. } => (ControlRequest::AgreementsStatus { workspace }, json),
        AgreementsAction::Allow { id, .. } => (
            ControlRequest::AgreementsAnswer {
                workspace,
                id,
                answer: Answer::Allowed,
            },
            false,
        ),
        AgreementsAction::Deny { id, .. } => (
            ControlRequest::AgreementsAnswer {
                workspace,
                id,
                answer: Answer::Denied,
            },
            false,
        ),
        AgreementsAction::Reset { .. } => (ControlRequest::AgreementsReset { workspace }, false),
    };
    match control(&config.socket, request).await {
        Ok(ControlResponse::Agreements { agreements }) => {
            match json {
                true => println!("{}", serde_json::to_string(&agreements).unwrap_or_default()),
                false => print(&agreements),
            }
            ExitCode::SUCCESS
        }
        other => report(other),
    }
}

fn print(agreements: &Agreements) {
    println!("{}", agreements.source.display());
    if let Some(lands_by) = agreements.lands_by {
        println!("work lands by {}", lands_by.describe());
    }
    if agreements.subjects.is_empty() {
        println!("nothing needs your agreement");
    }
    for subject in &agreements.subjects {
        let standing = match subject.standing {
            Standing::Allowed => "allowed",
            Standing::Denied => "not allowed",
            Standing::Undecided => "not decided",
        };
        println!("\n{} ({standing})", subject.title);
        for line in &subject.lines {
            println!("  {line}");
        }
        println!("  ID: {}", subject.id);
    }
    for problem in &agreements.problems {
        println!("\ncan't tell: {problem}");
    }
}
