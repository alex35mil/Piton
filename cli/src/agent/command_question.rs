//! The question for a command: the agent asks to rerun a bash call after the sandbox blocked it, Piton asks after one
//! failed on a block, or code in pi's process asks to run a program outside the session's sandbox. The user chooses where
//! it runs (a widened sandbox or the host) and whether to save that for the command. Only a client can answer; the agent
//! can ask but never approve.
//!
//! What it asks is a [`Question`] like every other kind's; its answer reads back as an [`Answer`].

use serde::Serialize;

use super::{
    answer::Once,
    block::{PersistScope, ScopeFiles, scope_of},
};
use crate::{
    config::CommandPattern,
    launch::env::WritableVars,
    session::question::{
        Asker, Choice, Choosable, Class, Detail, EntryPart, Field, Input, Note, Offer, Picked, Question, Reveals,
        Subject, Text,
        answer::{Checked, Kind, Unfit},
    },
};

/// The choice of where it runs.
const RUNTIME: &str = "runtime";
/// The commands a saved entry matches.
const PATTERN: &str = "pattern";

/// Where an approved rerun runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// The session's sandbox with everything lifted except the floor (`all`).
    Sandbox,
    /// The host, with no sandbox.
    Host,
}

impl Target {
    fn id(self) -> &'static str {
        match self {
            Target::Sandbox => "sandbox",
            Target::Host => "host",
        }
    }
}

/// What the sandbox side opens: everything but the floor (a bash call's rerun), or the `[sandbox]` entries a run from
/// pi's process named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Widening {
    All,
    Grants(Box<crate::config::GrantEntries>),
}

/// What running there means. `again` for a rerun; a run from pi's process runs once.
fn wording(target: Target, widening: &Widening, again: bool) -> String {
    let runs = match again {
        true => "It runs again",
        false => "It runs",
    };
    match (target, widening) {
        (Target::Sandbox, Widening::All) => format!(
            "{runs} in the sandbox with everything open except protected files, configuration, and the daemon's state."
        ),
        (Target::Sandbox, Widening::Grants(grants)) => format!(
            "{runs} in the sandbox with these entries added: {}. Protected files, configuration, the daemon's state, and \
             what your own entries close stay closed.",
            describe_grants(grants)
        ),
        (Target::Host, Widening::All | Widening::Grants(_)) => format!(
            "{runs} on the host with no sandbox, as you, including whatever the agent wrote into the files it runs and \
             the environment variables those files set."
        ),
    }
}

fn grants_table(grants: &crate::config::GrantEntries) -> toml::Table {
    match toml::Value::try_from(grants) {
        Ok(toml::Value::Table(table)) => table,
        Ok(_) | Err(_) => toml::Table::new(),
    }
}

/// A widening's entries as one line of TOML, `allow_git_control_files = true, filesystem = { "/x" = "write" }`.
fn describe_grants(grants: &crate::config::GrantEntries) -> String {
    let parts: Vec<String> = grants_table(grants)
        .iter()
        .map(|(key, value)| format!("{key} = {value}"))
        .collect();
    match parts.is_empty() {
        true => "(none)".into(),
        false => parts.join(", "),
    }
}

/// A command's question, before it's asked.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandQuestion {
    pub command: String,
    /// Who asked: the agent's rerun request, Piton itself after the command failed on a block it recorded, or code in
    /// pi's process.
    pub asker: Asker,
    /// The refusals the kernel recorded for the call's last run (`operation path`), as context.
    pub refusals: Vec<String>,
    /// What the command opens, for `open`, or the presets that are off and open everything that was blocked.
    pub note: Option<String>,
    /// The session's environment variables set by files the agent could write: shown on the host side.
    pub writable_vars: Vec<WritableVars>,
    /// Where it opens.
    pub runtime: Target,
    /// What the sandbox side opens.
    pub widening: Widening,
    /// Where "always" saves.
    pub files: ScopeFiles,
}

/// The user's answer: run it once where chosen (a rerun is one run the daemon bounds), run this exact command there
/// without asking for the rest of the session, save a `[[sandbox.commands]]` entry and run it, or deny, with why.
pub type Answer = super::answer::Answer<Once<Target>, Target, Always, Option<String>>;

impl super::answer::Offer for Target {
    const OFFERED: bool = true;
}

impl super::answer::Offer for Always {
    const OFFERED: bool = true;
}

/// An "always" answer: run it, and save a `[[sandbox.commands]]` entry for `pattern` in `scope`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Always {
    pub target: Target,
    pub scope: PersistScope,
    pub pattern: CommandPattern,
}

impl CommandQuestion {
    /// Whether it ran before: a bash call that's asked about ran already, a program from pi's process didn't.
    fn again(&self) -> bool {
        match self.asker {
            Asker::Agent { .. } | Asker::Piton => true,
            Asker::Extension { .. } => false,
        }
    }

    fn title(&self, target: Target) -> &'static str {
        match (target, self.again()) {
            (Target::Sandbox, true) => "Run this again in a wider sandbox?",
            (Target::Sandbox, false) => "Run this in a wider sandbox?",
            (Target::Host, true) => "Run this again on the host, outside the sandbox?",
            (Target::Host, false) => "Run this on the host, outside the sandbox?",
        }
    }

    /// The side `target`, with what it means and what it brings.
    fn side(&self, target: Target, label: &str) -> Choosable {
        let variables = match target {
            Target::Sandbox => Vec::new(),
            Target::Host => self
                .writable_vars
                .iter()
                .map(|group| {
                    let title = match &group.source {
                        Some(file) => format!("Variables set by {}, which the agent can edit", file.display()),
                        None => "Variables set by a tool that named no file".into(),
                    };
                    Detail::context(title, group.names.clone())
                })
                .collect(),
        };
        Choosable {
            reveals: Reveals {
                title: Some(self.title(target).into()),
                notes: vec![Note::plain(wording(target, &self.widening, self.again()))],
                details: variables,
                ..Reveals::default()
            },
            ..Choosable::new(target.id(), label)
        }
    }

    /// The `[[sandbox.commands]]` entry "always" saves, as the user fills it in.
    fn entry(&self) -> Vec<EntryPart> {
        let grant = match &self.widening {
            Widening::All => "\"all\"".to_string(),
            Widening::Grants(grants) => toml::Value::Table(grants_table(grants)).to_string(),
        };
        vec![
            EntryPart::Text("[[sandbox.commands]]\nmatch = \"bash(".into()),
            EntryPart::Value(PATTERN.into()),
            EntryPart::Text(")\"\n".into()),
            EntryPart::Chosen {
                field: RUNTIME.into(),
                texts: [
                    (
                        Target::Sandbox.id().to_string(),
                        format!("runtime = \"sandbox\"\ngrant = {grant}"),
                    ),
                    (Target::Host.id().to_string(), "runtime = \"host\"".to_string()),
                ]
                .into(),
            },
        ]
    }

    pub fn question(&self) -> Question {
        let refusals = Detail::context("What the sandbox blocked", self.refusals.clone());
        let pattern = Field {
            id: PATTERN.into(),
            label: "Commands that match (`*` is any text)".into(),
            input: Input::Text(Text {
                value: suggested_pattern(&self.command),
                placeholder: None,
                multiline: false,
                required: true,
            }),
        };
        Question {
            class: Class::Approval,
            title: self.title(self.runtime).into(),
            asker: self.asker.clone(),
            subject: Some(Subject::Command {
                command: self.command.clone(),
            }),
            notes: self
                .note
                .iter()
                .map(|note| Note::plain(format!("It {note}.")))
                .collect(),
            details: Some(refusals).filter(|d| !d.lines.is_empty()).into_iter().collect(),
            link: None,
            fields: vec![Field {
                id: RUNTIME.into(),
                label: "Run in".into(),
                input: Input::Choice(Choice {
                    options: vec![self.side(Target::Sandbox, "Sandbox"), self.side(Target::Host, "Host")],
                    chosen: Some(Picked::Option(self.runtime.id().into())),
                    own: false,
                }),
            }],
            answers: vec![
                Offer::Once { loses_work: false }.labeled("Allow once"),
                Offer::Session.labeled("Allow for this session"),
                Offer::Always {
                    fields: vec![pattern, self.files.field(|_| self.entry())],
                }
                .labeled("Always allow"),
                Offer::Deny { reason: true }.labeled("Deny"),
            ],
        }
    }
}

/// The user's answer to a command's question.
pub fn read_answer(answer: &Checked) -> Result<Answer, Unfit> {
    let target = || match answer.option(RUNTIME)? {
        id if id == Target::Sandbox.id() => Ok(Target::Sandbox),
        id if id == Target::Host.id() => Ok(Target::Host),
        _ => Err(Unfit::NotAValue(RUNTIME.into())),
    };
    Ok(match answer.answer {
        Kind::Once => Answer::Narrowest(Once(target()?)),
        Kind::Session => Answer::Session(target()?),
        Kind::Always => Answer::Always(Always {
            target: target()?,
            scope: scope_of(answer)?,
            pattern: CommandPattern::new(answer.text(PATTERN)?).map_err(|why| Unfit::Invalid {
                field: PATTERN.into(),
                why,
            })?,
        }),
        Kind::Deny => Answer::Deny(answer.reason.clone()),
        other @ (Kind::UntilSettled | Kind::Yes | Kind::No | Kind::Send | Kind::Dismiss) => {
            return Err(Unfit::NotOffered(other));
        }
    })
}

/// The command and its subcommand plus ` *`: `git push origin main` → `git push *`, `husky install` → `husky install *`.
/// A first word that looks like an option or a path stops the subcommand.
pub(super) fn suggested_pattern(command: &str) -> String {
    let words: Vec<&str> = command.split_whitespace().collect();
    let take = match words.get(1) {
        Some(sub) if !sub.starts_with('-') && !sub.contains('/') && !sub.contains('=') => 2,
        Some(_) | None => 1,
    };
    let head = words.iter().take(take).copied().collect::<Vec<_>>().join(" ");
    match head.is_empty() {
        true => command.trim().to_string(),
        false => format!("{head} *"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::session::question::rpc::Steps;

    fn question(runtime: Target) -> CommandQuestion {
        CommandQuestion {
            command: "husky install".into(),
            asker: Asker::Agent {
                reason: Some("hooks".into()),
            },
            refusals: vec!["file-write-create /h/1".into()],
            note: Some("opens https://x in your browser".into()),
            writable_vars: vec![
                WritableVars {
                    source: Some("/w/mise.toml".into()),
                    names: vec!["V01".into()],
                },
                WritableVars {
                    source: None,
                    names: vec!["PATH".into()],
                },
            ],
            runtime,
            widening: Widening::All,
            files: ScopeFiles {
                project: "/w/.piton/config.local.toml".into(),
                global: "/g/config.toml".into(),
            },
        }
    }

    fn text(question: &CommandQuestion) -> String {
        let typed = question.question();
        Steps::new(&typed).dialog(&typed, "d")["title"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn read(answer: Value) -> Result<Answer, Unfit> {
        let question = question(Target::Sandbox).question();
        read_answer(&question.check(serde_json::from_value(answer).unwrap())?)
    }

    /// A run from pi's process: no "again", and its sandbox side names the entries it adds and saves them.
    #[test]
    fn a_run_from_pi_s_process_names_its_widening() {
        let grants: crate::config::GrantEntries = toml::from_str("allow_git_control_files = true\n").unwrap();
        let pi = CommandQuestion {
            command: "git branch -D x".into(),
            asker: Asker::Extension {
                reason: Some("delete the shipped branch".into()),
            },
            refusals: Vec::new(),
            note: None,
            widening: Widening::Grants(Box::new(grants)),
            ..question(Target::Sandbox)
        };
        let text = text(&pi);
        assert!(text.starts_with("Run this in a wider sandbox?"), "{text}");
        assert!(text.contains("entries added: allow_git_control_files = true"), "{text}");
        assert!(text.contains("Why: delete the shipped branch"), "{text}");
        assert!(text.contains("grant = { allow_git_control_files = true }"), "{text}");
        assert!(!text.contains("again"), "{text}");
    }

    #[test]
    fn suggests_the_command_and_subcommand() {
        assert_eq!(suggested_pattern("git push origin main"), "git push *");
        assert_eq!(suggested_pattern("husky install"), "husky install *");
        assert_eq!(suggested_pattern("mise install node@22"), "mise install *");
        assert_eq!(suggested_pattern("ls -la"), "ls *");
        assert_eq!(suggested_pattern("./run.sh x"), "./run.sh x *");
        assert_eq!(suggested_pattern("node ./build.js"), "node *");
        assert_eq!(suggested_pattern("cargo build --release"), "cargo build *");
        assert_eq!(suggested_pattern("make"), "make *");
    }

    /// The sandbox side says what it lifts; the host side what it runs with, the agent-writable variables included.
    #[test]
    fn each_side_says_what_it_means() {
        let sandbox = text(&question(Target::Sandbox));
        for part in [
            "Run this again in a wider sandbox?",
            "Why: hooks",
            "It opens https://x in your browser.",
            "- file-write-create /h/1",
            "match = \"bash(husky install *)\", runtime = \"sandbox\", grant = \"all\"` in /w/.piton/config.local.toml",
        ] {
            assert!(sandbox.contains(part), "{part} in {sandbox}");
        }
        assert!(!sandbox.contains("V01"), "{sandbox}");
        let host = text(&question(Target::Host));
        for part in [
            "on the host",
            "no sandbox, as you",
            "/w/mise.toml",
            "- V01",
            "- PATH",
            "runtime = \"host\"`",
        ] {
            assert!(host.contains(part), "{part} in {host}");
        }
    }

    /// The entry the question shows is the one that's saved.
    #[test]
    fn the_entry_shown_is_the_one_saved() {
        let shown = "[[sandbox.commands]]\nmatch = \"bash(husky install *)\"\nruntime = \"sandbox\"\ngrant = \"all\"";
        let file: toml::Table = toml::from_str(shown).unwrap();
        let saved = crate::config::CommandGrant {
            pattern: CommandPattern::new("husky install *").unwrap(),
            runtime: crate::config::CommandRuntime::Sandbox(crate::config::Grant::All(crate::config::AllGrant::All)),
        };
        assert_eq!(file["sandbox"]["commands"][0], toml::Value::try_from(&saved).unwrap());
    }

    /// Every option pi.nvim gets comes to an answer that reads back, a no included.
    #[test]
    fn every_option_in_pi_nvim_answers() {
        use crate::session::question::rpc::every_option;
        for runtime in [Target::Sandbox, Target::Host] {
            assert_eq!(
                every_option(&question(runtime).question()),
                [Kind::Once, Kind::Session, Kind::Always, Kind::Always, Kind::Deny]
            );
        }
    }

    #[test]
    fn answers_read_back() {
        let at = |runtime: &str| json!({"runtime": {"option": runtime}});
        assert_eq!(
            read(json!({"answer": "once", "fields": at("host")})),
            Ok(Answer::Narrowest(Once(Target::Host)))
        );
        assert_eq!(
            read(json!({"answer": "session", "fields": at("sandbox")})),
            Ok(Answer::Session(Target::Sandbox))
        );
        assert_eq!(
            read(json!({"answer": "deny", "reason": "later"})),
            Ok(Answer::Deny(Some("later".into())))
        );
        let always = |pattern: &str| {
            read(json!({"answer": "always", "fields": {
                "runtime": {"option": "host"}, "scope": {"option": "project"}, "pattern": pattern
            }}))
        };
        assert_eq!(
            always("log show *"),
            Ok(Answer::Always(Always {
                target: Target::Host,
                scope: PersistScope::Project,
                pattern: CommandPattern::new("log show *").unwrap(),
            }))
        );
        assert!(matches!(always("a\nb"), Err(Unfit::Invalid { .. })));
        assert_eq!(always("  "), Err(Unfit::Missing(PATTERN.into())));
        assert!(
            read(json!({"answer": "once"})).is_err(),
            "where it runs is part of the answer"
        );
        assert!(read(json!({"answer": "once", "fields": at("vm")})).is_err());
    }
}
