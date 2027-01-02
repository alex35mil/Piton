//! `piton project move`: the user moves a project to another folder (`daemon/project_moves.rs`).

use std::process::ExitCode;

use super::{
    ProjectAction,
    control::{control, report},
};
use crate::{
    config::DaemonConfig,
    daemon::{ControlRequest, ControlResponse},
};

pub async fn run(action: ProjectAction, config: &DaemonConfig) -> ExitCode {
    let ProjectAction::Move { from, to } = action;
    // Absolute here: the daemon runs in another folder.
    let (from, to) = match (std::path::absolute(&from), std::path::absolute(&to)) {
        (Ok(from), Ok(to)) => (from, to),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("piton: can't tell which folders these are: {e}");
            return ExitCode::FAILURE;
        }
    };
    match control(&config.socket, ControlRequest::ProjectMove { from, to }).await {
        Ok(ControlResponse::ProjectMoved { moved }) => {
            println!("{} is at {} now", moved.project.name, moved.project.path.display());
            match moved.workers {
                0 => {}
                1 => println!("1 worker came along"),
                workers => println!("{workers} workers came along"),
            }
            println!("Piton asks whether you trust it there when you next use it");
            if let Some(note) = moved.note {
                println!("note: {note}");
            }
            ExitCode::SUCCESS
        }
        other => report(other),
    }
}
