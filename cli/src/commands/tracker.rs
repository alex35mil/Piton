//! `piton tracker status|connect|disconnect`: a project's connection to its tracker (`crate::tracker::connection`). At a
//! terminal, `connect` shows the tracker and asks what's exchanged. Without one it takes both answers and the ID `status`
//! printed, so a script connects only what it saw.

use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    process::ExitCode,
};

use super::{
    TrackerAction,
    control::{control, report},
};
use crate::{
    config::{DaemonConfig, tables::sync::OthersIssues},
    daemon::{ControlRequest, ControlResponse, Named, Said, Stands, TrackerStatus},
    tracker::connection::{ComesIn, Exchange},
};

pub async fn run(action: TrackerAction, config: &DaemonConfig) -> ExitCode {
    let (TrackerAction::Status { workspace, .. }
    | TrackerAction::Connect { workspace, .. }
    | TrackerAction::Disconnect { workspace }) = &action;
    // Absolute here: the daemon runs in another folder.
    let workspace = workspace.clone().unwrap_or_else(|| PathBuf::from("."));
    let workspace = match std::path::absolute(&workspace) {
        Ok(workspace) => workspace,
        Err(e) => {
            eprintln!("piton: can't tell which project {} is: {e}", workspace.display());
            return ExitCode::FAILURE;
        }
    };
    let (request, json) = match action {
        TrackerAction::Status { json, .. } => (ControlRequest::TrackerStatus { workspace }, json),
        TrackerAction::Disconnect { .. } => (ControlRequest::TrackerDisconnect { workspace }, false),
        TrackerAction::Connect {
            bring_in,
            new_items,
            others,
            id,
            ..
        } => {
            let given = Given {
                bring_in,
                new_items,
                others,
                id,
            };
            match chosen(config, &workspace, given).await {
                Ok((id, exchange)) => (
                    ControlRequest::TrackerConnect {
                        workspace,
                        id,
                        exchange,
                    },
                    false,
                ),
                Err(code) => return code,
            }
        }
    };
    match control(&config.socket, request).await {
        Ok(ControlResponse::Tracker { tracker, note }) => {
            match json {
                true => println!("{}", serde_json::to_string(&tracker).unwrap_or_default()),
                false => print(&tracker),
            }
            if let Some(note) = note {
                println!("\n{note}");
            }
            ExitCode::SUCCESS
        }
        other => report(other),
    }
}

/// What the command line said.
#[derive(Debug, Default)]
struct Given {
    bring_in: Option<String>,
    new_items: Option<String>,
    others: Option<String>,
    id: Option<String>,
}

/// An answer's options: each one's name, and what it means.
type Options<'a> = &'a [(&'a str, &'a str)];

/// Who's asked what the command line didn't say: the question and its options, to the chosen one's name.
type Asker<'a> = &'a mut dyn FnMut(&str, Options<'_>) -> Option<String>;

/// The tracker to connect, by the ID of what was shown, and what's exchanged: from the command line, and the rest asked at
/// the terminal.
async fn chosen(config: &DaemonConfig, workspace: &Path, given: Given) -> Result<(String, Exchange), ExitCode> {
    let failed = |message: String| {
        eprintln!("piton: {message}");
        ExitCode::FAILURE
    };
    let asks = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let shown = match (&given.id, asks) {
        (Some(id), _) => id.clone(),
        (None, false) => {
            let needs = "nobody to ask here: give --id (from `piton tracker status`), --bring-in, and --new-items";
            return Err(failed(needs.into()));
        }
        (None, true) => {
            let request = ControlRequest::TrackerStatus {
                workspace: workspace.to_path_buf(),
            };
            let status = match control(&config.socket, request).await {
                Ok(ControlResponse::Tracker { tracker, .. }) => tracker,
                other => return Err(report(other)),
            };
            match (status.tracker, status.sync) {
                (Named::CantConnect { why }, _) | (_, Said::Unreadable { why }) => return Err(failed(why)),
                (Named::Tracker { id: None, .. }, _) => return Err(failed("your settings can't be read".into())),
                (
                    Named::Tracker {
                        id: Some(id),
                        name,
                        lines,
                    },
                    Said::Exchange { .. },
                ) => {
                    eprintln!("The tracker of {}: {name}", status.source.display());
                    for line in lines {
                        eprintln!("  {line}");
                    }
                    id
                }
            }
        }
    };
    let mut terminal = ask;
    let asker: Option<Asker<'_>> = match asks {
        true => Some(&mut terminal),
        false => None,
    };
    choose(given, asker).map(|exchange| (shown, exchange)).map_err(failed)
}

/// What's exchanged, as the user says it: on the command line, and the rest by `asker`. When they gave no ID, what was just
/// shown is confirmed last, however much the command line said.
fn choose(given: Given, mut asker: Option<Asker<'_>>) -> Result<Exchange, String> {
    const CANCELED: &str = "nothing is connected";
    let mut answer =
        |given: Option<String>, name: &str, question: &str, unasked: Option<&str>, options: Options<'_>| match (
            given, &mut asker, unasked,
        ) {
            (Some(given), _, _) => match options.iter().any(|(option, _)| *option == given) {
                true => Ok(given),
                false => Err(format!("{name} doesn't take {given:?}")),
            },
            (None, Some(ask), _) => ask(question, options).ok_or_else(|| CANCELED.to_string()),
            (None, None, Some(unasked)) => Ok(unasked.to_string()),
            (None, None, None) => Err(format!("nobody to ask here: give {name}")),
        };
    let bring_in = answer(
        given.bring_in,
        "--bring-in",
        "What comes in?",
        None,
        &[
            ("picked", "only the issues you pick"),
            ("assigned-to-me", "what's assigned to you"),
            ("everything", "every issue"),
        ],
    )?;
    let comes_in = match (bring_in.as_str(), given.others) {
        ("everything", others) => {
            let others = answer(
                others,
                "--others",
                "Where do other people's issues go?",
                Some("inbox"),
                &[
                    ("inbox", "they wait for you to accept or decline them"),
                    ("backlog", "straight to Backlog"),
                ],
            )?;
            ComesIn::Everything {
                others_issues: match others.as_str() {
                    "backlog" => OthersIssues::Backlog,
                    _ => OthersIssues::Inbox,
                },
            }
        }
        (_, Some(_)) => return Err("--others goes only with --bring-in everything".into()),
        ("assigned-to-me", None) => ComesIn::AssignedToMe,
        (_, None) => ComesIn::Picked,
    };
    let new_items = answer(
        given.new_items,
        "--new-items",
        "Are new items shared on the tracker?",
        None,
        &[
            ("private", "they stay in Piton until you share them"),
            ("shared", "they appear on the tracker"),
        ],
    )?;
    let exchange = Exchange {
        comes_in,
        share_new_items: new_items == "shared",
    };
    if given.id.is_none() {
        let question = format!("Connect to this tracker? {}", exchange.lines().join(". "));
        let options = [("no", "connect nothing"), ("yes", "connect, with exactly this")];
        let confirmed = answer(None, "--id", &question, None, &options)?;
        if confirmed != "yes" {
            return Err(CANCELED.into());
        }
    }
    Ok(exchange)
}

/// Asks at the terminal: the option's number or name. None for anything else.
fn ask(question: &str, options: Options<'_>) -> Option<String> {
    eprintln!("\n{question}");
    for (at, (option, meaning)) in options.iter().enumerate() {
        eprintln!("  {}. {option}: {meaning}", at + 1);
    }
    eprint!("Number, or nothing to cancel: ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).ok()?;
    option(line.trim(), options)
}

/// The option `line` names, by its number or its name.
fn option(line: &str, options: Options<'_>) -> Option<String> {
    let named = options
        .iter()
        .enumerate()
        .find(|(at, (option, _))| line == *option || line == (at + 1).to_string());
    named.map(|(_, (option, _))| option.to_string())
}

fn print(status: &TrackerStatus) {
    println!("{}", status.source.display());
    match &status.state {
        Stands::NotConnected { declined: false } => println!("not connected"),
        Stands::NotConnected { declined: true } => {
            println!("not connected: you said no. `piton tracker connect` connects it all the same")
        }
        Stands::Connected { place } => println!("connected to {place}. Nothing is read or sent yet"),
        Stands::Paused { place, why } => {
            println!("connected to {place}, and paused: nothing comes in or goes out");
            for why in why {
                println!("  {why}");
            }
            println!("  `piton tracker connect` connects it as it is now, `piton tracker disconnect` ends it");
        }
    }
    match &status.tracker {
        Named::CantConnect { why } => println!("\n{why}"),
        Named::Tracker { id, name, lines } => {
            println!("\nThe project's tracker: {name}");
            for line in lines {
                println!("  {line}");
            }
            if let Some(id) = id {
                println!("  ID, of this and your settings below: {id}");
            }
        }
    }
    match &status.sync {
        Said::Unreadable { why } => println!("\ncan't tell what's exchanged: {why}"),
        Said::Exchange { exchange } => {
            println!("\nYour settings:");
            for line in exchange.lines() {
                println!("  {line}");
            }
        }
    }
    for ignored in &status.ignored {
        println!("\n{ignored}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a user who types `lines` connects with, and whether all of them were asked for.
    fn typed(given: Given, lines: &[&str]) -> Result<Exchange, String> {
        let mut lines = lines.iter();
        let mut asker = |question: &str, options: Options<'_>| {
            let line = lines.next().unwrap_or_else(|| panic!("asked too much: {question}"));
            option(line, options)
        };
        let chosen = choose(given, Some(&mut asker));
        assert_eq!(lines.next(), None, "asked too little");
        chosen
    }

    fn given(bring_in: Option<&str>, others: Option<&str>, new_items: Option<&str>, id: Option<&str>) -> Given {
        let text = |given: Option<&str>| given.map(str::to_string);
        Given {
            bring_in: text(bring_in),
            new_items: text(new_items),
            others: text(others),
            id: text(id),
        }
    }

    #[test]
    fn a_terminal_asks_for_the_rest_and_then_confirms() {
        let wide = Exchange {
            comes_in: ComesIn::Everything {
                others_issues: OthersIssues::Backlog,
            },
            share_new_items: true,
        };
        assert_eq!(typed(Given::default(), &["everything", "2", "shared", "yes"]), Ok(wide));
        assert_eq!(typed(Given::default(), &["1", "1", "2"]), Ok(Exchange::NARROWEST));
        // Everything was said on the command line, but not that it's for what was just shown.
        let all = || given(Some("picked"), None, Some("private"), None);
        assert_eq!(typed(all(), &["yes"]), Ok(Exchange::NARROWEST));
        for no in ["no", "1", "", "y"] {
            assert!(typed(all(), &[no]).is_err(), "{no:?}");
        }
        // An empty line anywhere cancels.
        assert!(typed(Given::default(), &[""]).is_err());
        assert!(typed(Given::default(), &["picked", ""]).is_err());
        // With the ID, it was shown before.
        let named = given(Some("picked"), None, Some("private"), Some("x"));
        assert_eq!(typed(named, &[]), Ok(Exchange::NARROWEST));
    }

    #[test]
    fn without_a_terminal_nothing_is_guessed_but_the_inbox() {
        let said = |bring_in, others, new_items| choose(given(bring_in, others, new_items, Some("x")), None);
        assert_eq!(
            said(Some("everything"), None, Some("private")),
            Ok(Exchange {
                comes_in: ComesIn::Everything {
                    others_issues: OthersIssues::Inbox
                },
                share_new_items: false
            })
        );
        for (refused, why) in [
            (said(None, None, Some("private")), "give --bring-in"),
            (said(Some("picked"), None, None), "give --new-items"),
            (said(Some("all"), None, Some("private")), "doesn't take"),
            (said(Some("picked"), Some("inbox"), Some("private")), "only with"),
            (
                choose(given(Some("picked"), None, Some("private"), None), None),
                "give --id",
            ),
        ] {
            assert!(refused.as_ref().is_err_and(|e| e.contains(why)), "{refused:?}");
        }
    }
}
