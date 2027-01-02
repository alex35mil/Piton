//! `piton worker create|ls|delete`: workers through the daemon. `piton worker info` answers here, without it: it reads
//! the checkout's Git config and the layout as the daemon does, and the worker's row from the state database read-only.
//! With `--json` each prints the response for
//! scripts and editor tooling (nvim's `cli.lua`); refusals exit 4 so callers can tell them from failures.

use std::{path::PathBuf, process::ExitCode};

use super::{
    WorkerAction,
    control::{control, report},
};
use crate::{
    config::DaemonConfig,
    daemon::{ControlRequest, ControlResponse},
    project::update::{ProtectedFilesAnswer, Sha},
};

/// Exit code for a refused worker operation, so callers can tell it from a failure.
const EXIT_REFUSED: u8 = 4;

pub async fn run(config: &DaemonConfig, action: WorkerAction, json: bool) -> ExitCode {
    let here = || std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let sha = |value: String| Sha::try_from(value).map_err(|e| format!("--approve-protected-files: {e}"));
    let request = match action {
        WorkerAction::Info { path } => {
            let path = path.unwrap_or_else(here);
            let db = config.state_db();
            let rows = move |source: &std::path::Path| match crate::state::read_workers(&db, source) {
                Ok(rows) => rows,
                Err(e) => {
                    eprintln!("piton: can't read the workers piton recorded: {e}");
                    Vec::new()
                }
            };
            let response =
                match tokio::task::spawn_blocking(move || crate::project::worker_containing(&path, &rows)).await {
                    Ok(Ok(worker)) => ControlResponse::Worker { worker },
                    Ok(Err(refusal)) => ControlResponse::WorkerRefused { refusal },
                    Err(e) => return report(Err(e.to_string())),
                };
            return print(response, json);
        }
        WorkerAction::Create {
            name,
            source,
            label,
            item_id,
            approve_protected_files,
        } => {
            let update = match approve_protected_files.map(sha).transpose() {
                Ok(None) => ProtectedFilesAnswer::Ask,
                Ok(Some(target)) => ProtectedFilesAnswer::Approve { target },
                Err(message) => return report(Err(message)),
            };
            ControlRequest::WorkerCreate(crate::project::CreateRequest {
                source: source.unwrap_or_else(here),
                name,
                label,
                item_id,
                update,
            })
        }
        WorkerAction::Ls { source } => ControlRequest::WorkerList {
            source: source.unwrap_or_else(here),
        },
        WorkerAction::Delete {
            path,
            force,
            with_children,
            seen,
        } => {
            let seen = seen.as_deref().map(crate::project::deletion::DeleteSeen::decode);
            match seen.transpose() {
                Ok(seen) => ControlRequest::WorkerDelete {
                    path,
                    force,
                    with_children,
                    seen,
                },
                Err(message) => return report(Err(message)),
            }
        }
    };
    let response = match control(&config.socket, request).await {
        Ok(response) => response,
        Err(message) => return report(Err(message)),
    };
    print(response, json)
}

/// Prints a worker command's response, as JSON or as lines, and returns its exit code.
fn print(response: ControlResponse, json: bool) -> ExitCode {
    let code = match &response {
        ControlResponse::Worker { .. } | ControlResponse::Workers { .. } | ControlResponse::WorkerDeleted { .. } => {
            ExitCode::SUCCESS
        }
        ControlResponse::WorkerRefused { .. } => ExitCode::from(EXIT_REFUSED),
        ControlResponse::Sessions { .. }
        | ControlResponse::Created { .. }
        | ControlResponse::StartedInChat { .. }
        | ControlResponse::Drafted { .. }
        | ControlResponse::Stopped { .. }
        | ControlResponse::Logging { .. }
        | ControlResponse::TrustNeeded { .. }
        | ControlResponse::Trust { .. }
        | ControlResponse::TrustChanged { .. }
        | ControlResponse::Agreements { .. }
        | ControlResponse::ProjectMoved { .. }
        | ControlResponse::Tracker { .. }
        | ControlResponse::Error { .. } => ExitCode::from(1),
    };
    if json {
        println!("{}", serde_json::to_string(&response).unwrap_or_default());
        return code;
    }
    match response {
        ControlResponse::Worker { worker } => {
            println!("{}", worker.path.display());
            eprintln!("piton: base {}", worker.base.describe());
        }
        ControlResponse::Workers { workers, not_removed } => {
            for w in workers {
                println!(
                    "{}  {}  sessions={}",
                    w.worker.path.display(),
                    w.worker.label,
                    w.sessions.len()
                );
            }
            for left in not_removed {
                let path = left.path.display();
                println!("{path}  deleted, but not all of its files: {}", left.message);
                eprintln!("piton: `piton worker delete {path}` removes what's left");
            }
        }
        ControlResponse::WorkerDeleted { stopped } => {
            if stopped > 0 {
                println!("stopped {stopped} session(s)");
            }
        }
        ControlResponse::WorkerRefused { refusal } => {
            eprintln!("piton: {refusal}");
            if let crate::project::WorkerRefusal::Leftovers { lines, flagged, .. } = &refusal {
                for line in lines {
                    eprintln!("  {line}");
                }
                if !flagged.is_empty() {
                    eprintln!("  Flagged sessions:");
                }
                for line in flagged {
                    eprintln!("  {line}");
                }
            }
            if let crate::project::WorkerRefusal::HasChildren { children, .. } = &refusal {
                for child in children {
                    eprintln!("  {child}");
                }
                eprintln!("  To delete them all, run the command again with --with-children");
            }
            if let crate::project::WorkerRefusal::ProtectedFilesUpdate(blocked) = &refusal {
                eprintln!(
                    "  Approving lets Piton write exactly these files from {}; the rest of the update, hooks \
                     included, runs in the sandbox. To approve, run the command again with --approve-protected-files \
                     {}",
                    blocked.target, blocked.target
                );
            }
        }
        other @ (ControlResponse::Sessions { .. }
        | ControlResponse::Created { .. }
        | ControlResponse::StartedInChat { .. }
        | ControlResponse::Drafted { .. }
        | ControlResponse::Stopped { .. }
        | ControlResponse::Logging { .. }
        | ControlResponse::TrustNeeded { .. }
        | ControlResponse::Trust { .. }
        | ControlResponse::TrustChanged { .. }
        | ControlResponse::Agreements { .. }
        | ControlResponse::ProjectMoved { .. }
        | ControlResponse::Tracker { .. }
        | ControlResponse::Error { .. }) => return report(Ok(other)),
    }
    code
}
