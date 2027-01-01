//! `piton trust status|allow|deny|reset`, and the trust question `piton start` asks in a terminal.

use std::{io::IsTerminal, path::PathBuf, process::ExitCode};

use super::{
    TrustAction,
    control::{control, report},
};
use crate::{
    apps::TrustDecisionWire,
    config::{DaemonConfig, TrustSubject},
    daemon::{ControlRequest, ControlResponse},
    trust::{Asked, NotCovered, Shown, TrustNeeded, TrustState},
};

pub async fn run(action: TrustAction, config: &DaemonConfig) -> ExitCode {
    let here = |workspace: Option<PathBuf>| workspace.or_else(|| std::env::current_dir().ok()).unwrap_or_default();
    let (folder, fnox, local_files) = match &action {
        TrustAction::Status { folder, fnox, .. }
        | TrustAction::Allow { folder, fnox, .. }
        | TrustAction::Deny { folder, fnox, .. } => (*folder, *fnox, false),
        TrustAction::Reset {
            folder,
            fnox,
            local_files,
            ..
        } => (*folder, *fnox, *local_files),
    };
    let about = match (folder, fnox, local_files) {
        (false, false, _) => TrustSubject::Repository,
        (true, false, false) => TrustSubject::Folder,
        (false, true, false) => TrustSubject::Fnox,
        (true, _, _) | (_, true, _) => {
            eprintln!("piton: --folder, --fnox, and --local-files don't go together");
            return ExitCode::from(2);
        }
    };
    match action {
        TrustAction::Status { workspace, json, .. } => {
            let response = control(
                &config.socket,
                ControlRequest::TrustStatus {
                    workspace: here(workspace),
                    about,
                },
            )
            .await;
            match response {
                Ok(ControlResponse::Trust {
                    source,
                    repository,
                    trust,
                }) => {
                    match json {
                        true => println!(
                            "{}",
                            serde_json::json!({"source": source, "repository": repository, "trust": trust})
                        ),
                        false => print_state(&source, &trust),
                    }
                    ExitCode::SUCCESS
                }
                other => report(other),
            }
        }
        TrustAction::Allow {
            workspace,
            grants,
            repository,
            ..
        } => {
            let shown = (grants, repository);
            decide(config, here(workspace), about, TrustDecisionWire::Trusted, shown).await
        }
        TrustAction::Deny {
            workspace,
            grants,
            repository,
            ..
        } => {
            let shown = (grants, repository);
            decide(config, here(workspace), about, TrustDecisionWire::Declined, shown).await
        }
        TrustAction::Reset {
            workspace,
            local_files: true,
            ..
        } => {
            let workspace = here(workspace);
            match control(&config.socket, ControlRequest::TrustLocalFiles { workspace }).await {
                Ok(ControlResponse::Trust { source, .. }) => {
                    println!("{}: its local files are your own", source.display());
                    ExitCode::SUCCESS
                }
                other => report(other),
            }
        }
        TrustAction::Reset {
            workspace,
            local_files: false,
            ..
        } => {
            match control(
                &config.socket,
                ControlRequest::TrustReset {
                    workspace: here(workspace),
                    about,
                },
            )
            .await
            {
                Ok(ControlResponse::Trust { source, .. }) => {
                    println!("{}: the next launch asks", source.display());
                    ExitCode::SUCCESS
                }
                other => report(other),
            }
        }
    }
}

/// Records a decision for `shown`, the grants (a JSON list) and the repository another client displayed, so the daemon
/// refuses when either changed since; without them, for what's there now (what `status` printed to the user).
async fn decide(
    config: &DaemonConfig,
    workspace: PathBuf,
    about: TrustSubject,
    decision: TrustDecisionWire,
    shown: (Option<String>, Option<u64>),
) -> ExitCode {
    let shown = match shown {
        (Some(json), Some(repository)) => match serde_json::from_str::<crate::config::Grants>(&json) {
            Ok(grants) => Shown { repository, grants },
            Err(e) => {
                eprintln!("piton: --grants must be a JSON list of grants: {e}");
                return ExitCode::from(2);
            }
        },
        (Some(_), None) | (None, Some(_)) => {
            eprintln!("piton: give --grants and --repository together, both from `piton trust status --json`");
            return ExitCode::from(2);
        }
        (None, None) => match control(
            &config.socket,
            ControlRequest::TrustStatus {
                workspace: workspace.clone(),
                about,
            },
        )
        .await
        {
            Ok(ControlResponse::Trust {
                source,
                repository,
                trust,
            }) => match repository {
                Some(repository) => Shown {
                    repository,
                    grants: grants_of(&trust),
                },
                None => {
                    eprintln!("piton: no answer can be kept, so nothing was recorded");
                    print_state(&source, &trust);
                    return ExitCode::FAILURE;
                }
            },
            other => return report(other),
        },
    };
    match control(
        &config.socket,
        ControlRequest::TrustDecide {
            workspace,
            about,
            decision,
            repository: shown.repository,
            grants: shown.grants,
        },
    )
    .await
    {
        Ok(ControlResponse::Trust { source, trust, .. }) => {
            print_state(&source, &trust);
            ExitCode::SUCCESS
        }
        Ok(ControlResponse::TrustChanged { source, trust, .. }) => {
            eprintln!(
                "piton: {} or its grants changed since they were shown; nothing was recorded",
                source.display()
            );
            print_state(&source, &trust);
            ExitCode::from(EXIT_CHANGED)
        }
        other => report(other),
    }
}

/// Exit code of `piton trust allow|deny --grants --repository` when what was shown changed since.
pub const EXIT_CHANGED: u8 = 4;

fn grants_of(trust: &TrustState) -> crate::config::Grants {
    match trust {
        TrustState::NothingToTrust => Default::default(),
        TrustState::Trusted { grants, .. }
        | TrustState::Declined { grants, .. }
        | TrustState::NotCovered { grants, .. }
        | TrustState::Needed { grants, .. } => grants.clone(),
    }
}

fn print_state(source: &std::path::Path, trust: &TrustState) {
    let (word, grants, resources, added) = match trust {
        TrustState::NothingToTrust => {
            println!(
                "{}: nothing to trust (no committed grants, no project files pi loads)",
                source.display()
            );
            return;
        }
        TrustState::Trusted { grants, resources, .. } => ("trusted", grants, resources, None),
        TrustState::Declined { grants, resources } => ("declined", grants, resources, None),
        TrustState::NotCovered { why, grants, resources } => {
            let word = match why {
                NotCovered::UnknownClone => {
                    "a worker Piton didn't make, which the trust in its project doesn't cover".to_string()
                }
                NotCovered::UnclearSettings { reason } => {
                    format!("left out, since nobody can tell which repository its settings come from ({reason})")
                }
            };
            println!("{}: {word}", source.display());
            for line in contents(grants, resources, None) {
                println!("{line}");
            }
            return;
        }
        TrustState::Needed {
            asked,
            grants,
            resources,
            added,
            ..
        } => {
            let word = match asked {
                Asked::FirstTime | Asked::NewGrants => "not decided",
                Asked::AnotherRepository => "not decided (you answered for another repository that was here)",
            };
            (word, grants, resources, Some(added))
        }
    };
    println!("{}: {word}", source.display());
    for line in contents(grants, resources, added) {
        println!("{line}");
    }
}

/// What trusting it lets in, as lines: its grants (new ones marked), pi's project files, MCP servers.
fn contents(
    grants: &crate::config::Grants,
    resources: &crate::trust::Resources,
    added: Option<&crate::config::Grants>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !grants.is_empty() {
        lines.push("grants:".to_string());
        lines.extend(
            crate::trust::lines(grants, added.unwrap_or(grants))
                .into_iter()
                .map(|line| format!("  {line}")),
        );
    }
    if !resources.pi.is_empty() {
        lines.push("pi's project files (extensions run code in pi's process):".to_string());
        lines.extend(resources.pi.iter().map(|path| format!("  {path}")));
    }
    if !resources.mcp_servers.is_empty() {
        lines.push("MCP servers in .piton/:".to_string());
        lines.extend(resources.mcp_servers.iter().map(|name| format!("  {name}")));
    }
    lines
}

/// What the user answered at the terminal.
pub enum Answer {
    Trust,
    DontTrust,
    Cancel,
}

/// Asks in the terminal when stdin and stderr are one; `None` when there's nobody to ask.
pub fn ask(needed: &TrustNeeded) -> Option<Answer> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return None;
    }
    let source = needed.source.display();
    match needed.asked {
        Asked::FirstTime | Asked::NewGrants => {}
        Asked::AnotherRepository => eprintln!("{source} isn't the repository you answered for before."),
    }
    match needed.about {
        TrustSubject::Repository => eprintln!("{source} isn't trusted yet. Trusting it applies:"),
        TrustSubject::Folder => eprintln!(
            "The settings of {source} are in a Git repository, so Piton can't tell whether they're yours. Trusting them \
             applies, in every project below:"
        ),
        TrustSubject::Fnox => eprintln!(
            "fnox files for {source} are in a Git repository. fnox uses your secrets, and runs outside the sandbox. \
             Trusting them applies, until they change:"
        ),
    }
    let added = match needed.added.len() == needed.grants.len() {
        true => None,
        false => Some(&needed.added),
    };
    for line in contents(&needed.grants, &needed.resources, added) {
        eprintln!("{line}");
    }
    let no = match needed.about {
        TrustSubject::Repository | TrustSubject::Folder => "its restrictions only",
        TrustSubject::Fnox => "your own fnox files only",
    };
    eprint!("Trust it? [y]es, [n]o ({no}), [c]ancel: ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok()?;
    Some(match line.trim().to_lowercase().as_str() {
        "y" | "yes" => Answer::Trust,
        "n" | "no" => Answer::DontTrust,
        _ => Answer::Cancel,
    })
}

/// Records `answer` for the grants the user was shown.
pub async fn answer(config: &DaemonConfig, needed: &TrustNeeded, answer: &Answer) -> Result<(), ExitCode> {
    let decision = match answer {
        Answer::Trust => TrustDecisionWire::Trusted,
        Answer::DontTrust => TrustDecisionWire::Declined,
        Answer::Cancel => return Err(ExitCode::from(1)),
    };
    match control(
        &config.socket,
        ControlRequest::TrustDecide {
            workspace: needed.source.clone(),
            about: needed.about,
            decision,
            repository: needed.repository,
            grants: needed.grants.clone(),
        },
    )
    .await
    {
        Ok(ControlResponse::Trust { .. }) => Ok(()),
        // Changed while asked: the start asks again with what's there now.
        Ok(ControlResponse::TrustChanged { source, .. }) => {
            eprintln!("piton: {} or its grants changed while you were asked", source.display());
            Ok(())
        }
        other => Err(report(other)),
    }
}
