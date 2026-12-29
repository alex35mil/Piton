//! The commands a session's prompt takes after a `/`: extension commands, prompt templates, and skills, under the names
//! the user types ([`Command`]). A live session's come from its pi (`get_commands`); before a session runs, `commands.mjs`
//! asks pi's SDK for the same in the workspace's launch, and the answer is kept until a file it came from changes.
//!
//! A skill goes by its short name, `/task`, which the `skill-commands` extension turns into a request for it. pi's names
//! win: a skill whose name an extension command or a prompt template has is listed as `/skill:<name>`.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::lookup::{self, Key, Script, ScriptError};
use crate::launch::oneoff;

/// What a command is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// An extension's command.
    Command,
    /// A prompt template.
    Prompt,
    Skill,
}

/// A command as the apps list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// What follows the `/`.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub kind: Kind,
}

/// The commands a session has, in pi's order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandList {
    pub commands: Vec<Command>,
}

/// One of pi's `get_commands`.
#[derive(Debug, Deserialize)]
struct PiCommand {
    name: String,
    #[serde(default)]
    description: Option<String>,
    source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Extension,
    Prompt,
    Skill,
}

/// What pi's names of skills start with.
const SKILL: &str = "skill:";

/// What the names of the commands the pi package registers for the daemon's own use start with (`piton-messages`,
/// `piton-mcp`).
const INTERNAL: &str = "piton-";

/// Why a workspace's commands couldn't be listed; the apps say that they couldn't.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ListError {
    pub message: String,
}

impl From<ScriptError> for ListError {
    fn from(e: ScriptError) -> Self {
        ListError { message: e.to_string() }
    }
}

impl CommandList {
    /// From pi's `get_commands` data.
    pub fn from_pi(data: &serde_json::Value) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Data {
            commands: Vec<PiCommand>,
        }
        Ok(Self::of(Data::deserialize(data)?.commands))
    }

    fn of(all: Vec<PiCommand>) -> Self {
        let extensions: HashSet<String> = names(&all, Source::Extension);
        let prompts: HashSet<String> = names(&all, Source::Prompt);
        let commands = all
            .into_iter()
            .filter_map(|command| {
                let (name, kind) = match command.source {
                    Source::Extension if command.name.starts_with(INTERNAL) => return None,
                    Source::Extension => (command.name, Kind::Command),
                    // pi runs the extension's command: the template can't be reached.
                    Source::Prompt if extensions.contains(&command.name) => return None,
                    Source::Prompt => (command.name, Kind::Prompt),
                    Source::Skill => match command.name.strip_prefix(SKILL) {
                        Some(short) if !extensions.contains(short) && !prompts.contains(short) => {
                            (short.to_string(), Kind::Skill)
                        }
                        Some(_) | None => (command.name, Kind::Skill),
                    },
                };
                Some(Command {
                    name,
                    description: command.description.filter(|d| !d.trim().is_empty()),
                    kind,
                })
            })
            .collect();
        CommandList { commands }
    }
}

fn names(commands: &[PiCommand], source: Source) -> HashSet<String> {
    commands
        .iter()
        .filter(|c| c.source == source)
        .map(|c| c.name.clone())
        .collect()
}

/// Lists, each kept while the files it came from are as they were. A failed list isn't kept.
pub type Cache = lookup::Cache<Key, CommandList>;

/// Where commands can appear that the answer's own files don't cover: folders that had none.
pub fn folders(agent_dir: &Path, home: &Path, checkout: &Path) -> Vec<PathBuf> {
    let mut files = super::providers::watched(agent_dir, checkout);
    files.extend(["skills", "prompts"].map(|name| agent_dir.join(name)));
    files.extend([".pi/skills", ".pi/prompts", ".agents/skills"].map(|name| checkout.join(name)));
    files.push(home.join(".agents/skills"));
    files
}

const MARKER: &str = "__PITON_COMMANDS__";

/// The script's answer: the commands, and the files and folders they came from.
#[derive(Debug, Deserialize)]
struct Answer {
    commands: Vec<PiCommand>,
    files: Vec<PathBuf>,
}

/// Lists the commands in `launch`, in `key`'s workspace, with the files and folders they came from.
pub async fn list(
    launch: &oneoff::Launch,
    tokens: &std::sync::Arc<crate::agent::Tokens>,
    args: &[String],
    key: &Key,
) -> Result<(CommandList, Vec<PathBuf>), ListError> {
    let script = Script {
        source: include_str!("commands.mjs"),
        args: Vec::new(),
        input: serde_json::to_string(&args[1..]).expect("pi arguments are strings"),
    };
    let out = lookup::run_script(
        launch,
        tokens,
        &args[0],
        &key.package,
        &key.workspace,
        key.project_trusted,
        script,
    )
    .await?;
    let answer: Answer = lookup::answer(&out, MARKER)?;
    Ok((CommandList::of(answer.commands), answer.files))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn listed(commands: serde_json::Value) -> Vec<(String, Kind)> {
        CommandList::from_pi(&json!({"commands": commands}))
            .unwrap()
            .commands
            .into_iter()
            .map(|c| (c.name, c.kind))
            .collect()
    }

    #[test]
    fn a_skill_goes_by_its_short_name_unless_a_command_has_it() {
        let of = |name: &str, source: &str| json!({"name": name, "source": source, "sourceInfo": {}});
        assert_eq!(
            listed(json!([
                of("deploy", "extension"),
                of("piton-mcp", "extension"),
                of("deploy", "prompt"),
                of("review", "prompt"),
                of("skill:task", "skill"),
                of("skill:review", "skill"),
                of("skill:deploy", "skill"),
            ])),
            [
                ("deploy".into(), Kind::Command),
                ("review".into(), Kind::Prompt),
                ("task".into(), Kind::Skill),
                ("skill:review".into(), Kind::Skill),
                ("skill:deploy".into(), Kind::Skill),
            ]
        );
    }

    #[test]
    fn a_list_writes_what_the_apps_read() {
        let list = CommandList::from_pi(&json!({"commands": [
            {"name": "skill:task", "description": "Do it", "source": "skill"},
            {"name": "x", "description": " ", "source": "prompt"},
        ]}))
        .unwrap();
        assert_eq!(
            json!(list),
            json!({"commands": [
                {"name": "task", "description": "Do it", "kind": "skill"},
                {"name": "x", "kind": "prompt"},
            ]})
        );
    }
}
