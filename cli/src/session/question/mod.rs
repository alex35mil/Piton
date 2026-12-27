//! A question for the user, typed: what every kind of question becomes before a client shows it. A kind says what it asks
//! as one [`Question`] and reads the answer back ([`answer::Checked`]) in its own terms; the session's queue
//! (`questions.rs`) decides when it shows.
//!
//! - `view` clients (the apps) get it as it is and answer with an [`answer::Answer`].
//! - `rpc` clients (`piton attach`, so pi.nvim) get pi's dialogs, one step at a time ([`rpc`]).
//! - pi's own dialogs become questions too ([`extension`]), and so do the forms code in pi's process sends
//!   (`agent/form.rs`).
//!
//! It holds everything a client shows, so a client decides nothing: what an option changes comes with the option
//! ([`Reveals`]).

pub mod answer;
pub mod extension;
pub mod rpc;

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

use self::answer::{Given, Kind};
use crate::code::Language;

/// What a question is for: how long it waits, and its place in the queue. A class goes ahead of the ones after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// It pauses an action, which doesn't happen without a yes. It times out after `approvals.timeout`.
    Approval,
    /// Whoever asked waits for what the user says. It never times out by itself.
    Input,
    /// Nothing waits on it. It never times out.
    Notice,
}

/// Whose a question from code in pi's process is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    /// Whatever runs: the run's, during one, and it ends with it.
    Run,
    /// A command the user ran: it stays when a run ends or is aborted.
    Command,
}

/// A question, without what the queue adds when it shows ([`Shown`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub class: Class,
    /// What's asked, in one line of plain text.
    pub title: String,
    pub asker: Asker,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Subject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<Detail>,
    /// A web page the question is about, to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    /// The first is what a plain yes gives ([`Question::plain_yes`]).
    pub answers: Vec<Offered>,
}

/// A question as `view` clients get it in the session state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    /// The same for as long as the question is open, however often it shows. One that comes back asking something else
    /// has a new one, so an answer is always to what the user saw.
    pub id: String,
    #[serde(flatten)]
    pub question: Question,
    /// When it times out, in Unix milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline: Option<u64>,
    /// How many questions wait behind it.
    pub waiting: usize,
}

/// Who brought the question, with why when they said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Asker {
    Agent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Piton itself: it noticed something.
    Piton,
    /// Code in pi's process: an extension, a workflow tool.
    Extension {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl Asker {
    pub fn reason(&self) -> Option<&str> {
        match self {
            Asker::Agent { reason } | Asker::Extension { reason } => {
                reason.as_deref().map(str::trim).filter(|r| !r.is_empty())
            }
            Asker::Piton => None,
        }
    }
}

/// What the question is about, shown in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Subject {
    Command {
        command: String,
    },
    /// The new content of one file or more: their diffs are `session.file_review`'s, in the same order.
    Changes {
        files: Vec<ChangedFile>,
    },
    Host {
        host: String,
    },
    /// A tool call: its name, its MCP server, and its arguments by name.
    ToolCall {
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server: Option<String>,
        arguments: BTreeMap<String, String>,
    },
    /// A revision of a preview the agent showed (`crate::previews`), to open.
    Preview {
        preview: crate::previews::PreviewId,
        revision: crate::previews::RevisionNumber,
        title: String,
    },
    /// Anything else: a path, a worker, a tracker item.
    Text {
        text: String,
    },
}

/// A file a question would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// What to know about this file: what it controls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
}

impl ChangedFile {
    /// The file at `path`, with nothing to note about it.
    pub fn at(path: &Path) -> Self {
        Self {
            path: path.display().to_string(),
            language: Language::from_path(path).map(|language| language.name().to_string()),
            notes: Vec::new(),
        }
    }

    /// Its path, and what to know about it.
    pub fn text(&self) -> String {
        std::iter::once(self.path.as_str())
            .chain(self.notes.iter().map(|note| note.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Subject {
    /// It in plain text.
    pub fn text(&self) -> String {
        match self {
            Subject::Command { command } => command.clone(),
            Subject::Changes { files } => files.iter().map(ChangedFile::text).collect::<Vec<_>>().join("\n"),
            Subject::Host { host } => host.clone(),
            Subject::ToolCall {
                tool,
                server,
                arguments,
            } => {
                let name = match server {
                    Some(server) => format!("{tool}, on {server}"),
                    None => tool.clone(),
                };
                std::iter::once(name)
                    .chain(arguments.iter().map(|(name, value)| format!("{name}: {value}")))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Subject::Preview { title, revision, .. } => format!("{title} (revision {revision})"),
            Subject::Text { text } => text.clone(),
        }
    }
}

/// A sentence that helps to answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    #[serde(default)]
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Plain,
    /// It opens more than it seems.
    Warning,
    /// Work is lost.
    Loss,
}

impl Note {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Plain,
        }
    }

    pub fn warning(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Warning,
        }
    }

    pub fn loss(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: Tone::Loss,
        }
    }
}

/// A list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detail {
    pub title: String,
    pub lines: Vec<String>,
    #[serde(default)]
    pub role: DetailRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailRole {
    /// It helps to answer: a client may fold it, or cut it short where it can't fold.
    #[default]
    Context,
    /// Part of what a yes approves: every client shows all of it.
    Approved,
}

impl Detail {
    pub fn context(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            role: DetailRole::Context,
        }
    }

    pub fn approved(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            role: DetailRole::Approved,
        }
    }
}

/// Something the user fills in. Its id is unique in the question, the revealed ones included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub id: String,
    /// Empty when the question's title says it.
    #[serde(default)]
    pub label: String,
    #[serde(flatten)]
    pub input: Input,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    /// One of the options, or the user's own answer when it takes one.
    Choice(Choice),
    /// Any number of the options.
    Choices {
        options: Vec<Choosable>,
        #[serde(default)]
        chosen: Vec<String>,
    },
    Text(Text),
    /// Several choices, each with its value already chosen.
    Settings {
        settings: Vec<Setting>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub options: Vec<Choosable>,
    /// What's chosen as it opens; none when the user has to choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<Picked>,
    /// Whether the user can type an answer of their own.
    #[serde(default)]
    pub own: bool,
}

/// A choice's value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picked {
    /// An option, by its id.
    Option(String),
    /// The user's own answer.
    Own(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choosable {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default, skip_serializing_if = "Reveals::is_empty")]
    pub reveals: Reveals,
}

impl Choosable {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            recommended: false,
            reveals: Reveals::default(),
        }
    }
}

/// What the question also shows while an option is chosen.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Reveals {
    /// Asked instead of the question's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<Detail>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saves: Option<Saves>,
}

impl Reveals {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What an answer saves, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saves {
    pub file: String,
    /// The entry's text, in order.
    pub entry: Vec<EntryPart>,
}

/// A piece of a saved entry. What the user fills in is part of it, so it reads as it will be saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryPart {
    Text(String),
    /// The value of the text field with this id, inside a TOML string: `\` and `"` are escaped.
    Value(String),
    /// The text for the option that choice `field` has.
    Chosen {
        field: String,
        texts: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    /// What it holds as it opens.
    #[serde(default)]
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub multiline: bool,
    /// Whether an empty one is refused.
    #[serde(default)]
    pub required: bool,
}

/// One row of an [`Input::Settings`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(flatten)]
    pub choice: Choice,
}

/// An answer the question offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offered {
    pub label: String,
    #[serde(flatten)]
    pub answer: Offer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Offer {
    Once {
        /// Whether work is lost by it.
        #[serde(default)]
        loses_work: bool,
    },
    UntilSettled,
    Session,
    /// Saved: `fields` say what for and where (an option's [`Reveals::saves`]).
    Always {
        fields: Vec<Field>,
    },
    Deny {
        /// Whether the user can say why, for the agent.
        #[serde(default)]
        reason: bool,
    },
    Yes,
    No,
    /// What the fields hold.
    Send,
    /// No answer: whoever asked hears it was dismissed.
    Dismiss,
}

impl Offer {
    pub fn kind(&self) -> Kind {
        match self {
            Offer::Once { .. } => Kind::Once,
            Offer::UntilSettled => Kind::UntilSettled,
            Offer::Session => Kind::Session,
            Offer::Always { .. } => Kind::Always,
            Offer::Deny { .. } => Kind::Deny,
            Offer::Yes => Kind::Yes,
            Offer::No => Kind::No,
            Offer::Send => Kind::Send,
            Offer::Dismiss => Kind::Dismiss,
        }
    }

    /// It under `label`, as a question offers it.
    pub fn labeled(self, label: impl Into<String>) -> Offered {
        Offered {
            label: label.into(),
            answer: self,
        }
    }
}

impl Question {
    pub fn offers(&self, kind: Kind) -> Option<&Offered> {
        self.answers.iter().find(|offered| offered.answer.kind() == kind)
    }
}

impl Choice {
    fn picked(&self, picked: &Picked) -> Option<&Choosable> {
        match picked {
            Picked::Option(id) => self.options.iter().find(|option| option.id == *id),
            Picked::Own(_) => None,
        }
    }
}

impl Field {
    /// What it holds as it opens; none for a choice the user has to make. A setting with no value yet is left out.
    fn opens_with(&self) -> Option<Given> {
        match &self.input {
            Input::Choice(choice) => choice.chosen.clone().map(Given::Picked),
            Input::Choices { chosen, .. } => Some(Given::Chosen(chosen.clone())),
            Input::Text(text) => Some(Given::Text(text.value.clone())),
            Input::Settings { settings } => Some(Given::Settings(
                settings
                    .iter()
                    .filter_map(|setting| Some((setting.id.clone(), setting.choice.chosen.clone()?)))
                    .collect(),
            )),
        }
    }

    /// The options `given` has chosen: what they reveal shows with the field. None when `given` isn't this field's kind.
    fn chosen<'a>(&'a self, given: &Given) -> Vec<&'a Choosable> {
        match (&self.input, given) {
            (Input::Choice(choice), Given::Picked(picked)) => choice.picked(picked).into_iter().collect(),
            (Input::Choices { options, .. }, Given::Chosen(chosen)) => {
                options.iter().filter(|option| chosen.contains(&option.id)).collect()
            }
            (Input::Settings { settings }, Given::Settings(values)) => settings
                .iter()
                .filter_map(|setting| setting.choice.picked(values.get(&setting.id)?))
                .collect(),
            (
                Input::Choice(_) | Input::Choices { .. } | Input::Text(_) | Input::Settings { .. },
                Given::Picked(_) | Given::Chosen(_) | Given::Text(_) | Given::Settings(_),
            ) => Vec::new(),
        }
    }
}

/// `fields`, each followed by the ones its chosen options reveal: what the user sees with `values` filled in.
pub fn visible<'a>(fields: &'a [Field], values: &BTreeMap<String, Given>) -> Vec<&'a Field> {
    let mut out = Vec::new();
    for field in fields {
        out.push(field);
        for option in values
            .get(&field.id)
            .map(|given| field.chosen(given))
            .unwrap_or_default()
        {
            out.extend(visible(&option.reveals.fields, values));
        }
    }
    out
}
