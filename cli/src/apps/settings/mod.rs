//! The settings list the apps show and change: keys of the global tier's files (configuration). One catalog says, for
//! each key, which file it lives in (its scope), its type, whether a change applies to the next launch or needs a
//! restart, whether the apps may change it, and where Settings shows it: its section, subsection, and title. Reads and
//! writes go through [`crate::config`]; this module only describes the list. A value the files merge entry by entry (a
//! map, the presets, `workers.clone.skipped_paths`, the model profiles) is listed and changed one entry at a time: [`entries`]. The
//! model settings reach the apps as model choices, not as the files' text: [`models`]. The user's theme token
//! overrides aren't catalog entries: each is a client setting of its own, keyed by where it applies and its token
//! ([`customization`]).

mod command_line;
mod customization;
mod entries;
mod flags;
mod models;

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

#[cfg(test)]
pub use self::customization::{list as customizations, tokens as theme_tokens};
#[cfg(test)]
pub use self::entries::{EffectiveOption, OptionSource, Overridden};
pub use self::{
    customization::{CustomizationError, CustomizationInfo, TokenInfo},
    entries::{EntryEdit, EntryInfo, EntryRequest, validate_entry, write_entry},
};
use crate::config::{
    Choice, DaemonConfig, Device, DeviceSection, EditError, GlobalConfig, KeyChange, ListChoice, Paths, PerDevice,
    Placement, Resolved, Scope, Sharing, WidgetChoice,
};

/// When a changed value takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Applies {
    /// At once, or for the next launch.
    Live,
    /// When the daemon restarts.
    Restart,
}

/// The value's shape, for validating a change and for the apps' controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ValueType {
    Bool,
    Text,
    /// A command as one line, as typed in a terminal; the file has its list of arguments ([`command_line`]).
    CommandLine,
    /// A list of text; how the files combine it is `merge`'s (not sent: the setting's location says it).
    TextList {
        #[serde(skip)]
        merge: Merge,
    },
    /// A whole number from `min` to `max`, changed `step` at a time; `unit` after it (`pt`, `%`).
    Integer {
        min: i64,
        max: i64,
        step: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<&'static str>,
    },
    /// A whole number, as `Integer`'s, or a word that stands for no number of its own (`"window"`: the model's).
    IntegerOrWord {
        min: i64,
        max: i64,
        step: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<&'static str>,
        /// The number a change from the word starts with.
        start: i64,
        /// What the control calls a number, beside the word's title.
        number_title: &'static str,
        word: Choice,
    },
    /// A length of time as text (`"10s"`); `"never"` too when `never`.
    Duration {
        never: bool,
    },
    Choice {
        options: &'static [Choice],
    },
    /// Several of the listed choices, each once, each its name or a table with its name and its options. Merged entry by
    /// entry (option by option for the same choice).
    ChoiceList {
        choices: &'static [ListChoice],
    },
    /// A table of keys (paths, hosts, names) to one of the listed values: one row per entry. Merged entry by entry.
    Map {
        values: &'static [Choice],
        /// An example key, for an empty key field.
        placeholder: &'static str,
    },
    /// A list of pairs of text (`[active, done]`), which the nearer file replaces whole. The same pair may repeat.
    TextPairs {
        /// An example of each half, for an empty pair's fields.
        placeholders: [&'static str; 2],
    },
    /// The models new sessions start with: a profile by its name, or a model choice ([`models`]).
    Models,
    /// The model profiles: a table of names to model choices. Merged entry by entry.
    ModelProfiles,
    /// The kinds of flags: a table of keys to a name, a short one, one of `colors`, and one of `priorities`, or `false`, over the `defaults`.
    /// Merged entry by entry; a new one is added by its name ([`flags`]).
    Flags {
        colors: &'static [Choice],
        priorities: &'static [Choice],
        defaults: &'static [crate::session::flag::DefaultKind],
    },
    /// The session's widgets, in order: a list of the listed ones, each once, each its name or a table with its `name`
    /// and, for one that extends, `extended`.
    SessionWidgets {
        widgets: &'static [WidgetChoice],
    },
    /// A theme token's value (a customization): `token` names its type, which decides the control (a color, a number,
    /// a font, a keyword).
    Token {
        #[serde(rename = "token_type")]
        token: customization::TokenValueType,
    },
}

/// How the global pair (`config.toml` and `config.local.toml`) combines a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merge {
    /// The nearer file's list replaces the other's. Folders, shown by name, as the project picker lists them; the file
    /// keeps its own order.
    Whole,
    /// The nearer file's list replaces the other's, and its order is what it says.
    Ordered,
    /// Items from both files are kept.
    PerEntry,
}

impl ValueType {
    /// How the files combine a value of this type: whole (the nearer file's), or entry by entry, in a map or list.
    pub fn shape(self) -> Option<crate::config::EntryShape> {
        match self {
            ValueType::Map { .. } | ValueType::ModelProfiles | ValueType::Flags { .. } => {
                Some(crate::config::EntryShape::Map)
            }
            ValueType::ChoiceList { .. } | ValueType::TextList { merge: Merge::PerEntry } => {
                Some(crate::config::EntryShape::List)
            }
            Bool
            | Text
            | ValueType::CommandLine
            | ValueType::TextList {
                merge: Merge::Whole | Merge::Ordered,
            }
            | ValueType::Integer { .. }
            | ValueType::IntegerOrWord { .. }
            | ValueType::Duration { .. }
            | ValueType::Choice { .. }
            | ValueType::TextPairs { .. }
            | ValueType::Models
            | ValueType::SessionWidgets { .. }
            | ValueType::Token { .. } => None,
        }
    }
}

/// The sections of Settings, in the order it lists them. Each setting belongs to one; the apps draw each section's
/// settings and add the device's own rows (the connection, the version) to the sections that have them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    General,
    Connection,
    Appearance,
    Workspace,
    Keyboard,
    Projects,
    Sessions,
    Chats,
    Workers,
    Workflows,
    Sandbox,
    Pi,
    Integrations,
    Logging,
}

/// The groups Settings lists its sections under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// The apps themselves: this host's state, the connection, how they look and behave.
    App,
    /// How agents run: sessions, chats, workers, workflows, the sandbox.
    Agents,
    /// How the daemon runs on this host.
    System,
}

impl Section {
    pub const ALL: [Section; 14] = [
        Section::General,
        Section::Connection,
        Section::Appearance,
        Section::Workspace,
        Section::Keyboard,
        Section::Projects,
        Section::Sessions,
        Section::Chats,
        Section::Workers,
        Section::Workflows,
        Section::Sandbox,
        Section::Pi,
        Section::Integrations,
        Section::Logging,
    ];

    pub fn group(self) -> Group {
        match self {
            Section::General | Section::Connection | Section::Appearance | Section::Workspace | Section::Keyboard => {
                Group::App
            }
            Section::Projects
            | Section::Sessions
            | Section::Chats
            | Section::Workflows
            | Section::Sandbox
            | Section::Workers => Group::Agents,
            Section::Integrations | Section::Pi | Section::Logging => Group::System,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Connection => "Connection",
            Section::Appearance => "Appearance",
            Section::Workspace => "Workspace",
            Section::Keyboard => "Keyboard",
            Section::Projects => "Projects",
            Section::Sessions => "Sessions",
            Section::Chats => "Chats",
            Section::Workflows => "Workflows",
            Section::Sandbox => "Sandbox",
            Section::Workers => "Workers",
            Section::Integrations => "Integrations",
            Section::Pi => "Pi",
            Section::Logging => "Logging",
        }
    }
}

impl Section {
    /// Whether `device` lists it. Keyboard isn't the iPhone's: shortcuts are recorded on a hardware keyboard, which
    /// an iPhone rarely has; its shortcuts still apply there, set from the Mac or an iPad.
    pub fn shows_on(self, device: crate::config::Device) -> bool {
        match (self, device) {
            (Section::Keyboard, crate::config::Device::Iphone) => false,
            (Section::Keyboard, crate::config::Device::Mac | crate::config::Device::Ipad)
            | (
                Section::General
                | Section::Connection
                | Section::Appearance
                | Section::Workspace
                | Section::Projects
                | Section::Sessions
                | Section::Chats
                | Section::Workflows
                | Section::Sandbox
                | Section::Workers
                | Section::Integrations
                | Section::Pi
                | Section::Logging,
                _,
            ) => true,
        }
    }
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::App => "App",
            Group::Agents => "Agents",
            Group::System => "System",
        }
    }
}

/// A section as the apps list it: its group and title, and its subsections, in [`Section::ALL`]'s order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SectionInfo {
    pub section: Section,
    pub group: Group,
    pub group_title: &'static str,
    pub title: &'static str,
    /// The subsections its settings are placed in, in the catalog's order.
    pub subsections: Vec<SubsectionInfo>,
}

/// A subsection: its title, and where its settings live in the files, shown faintly beside the title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubsectionInfo {
    pub title: &'static str,
    /// The file and the table its keys share: `config.host.toml › [integrations.tailscale]`; the keys themselves when
    /// they share none.
    pub caption: String,
}

/// The sections `device` lists, in order.
pub fn sections(device: crate::config::Device) -> Vec<SectionInfo> {
    Section::ALL
        .iter()
        .filter(|&&section| section.shows_on(device))
        .map(|&section| SectionInfo {
            section,
            group: section.group(),
            group_title: section.group().title(),
            title: section.title(),
            subsections: subsections(section),
        })
        .collect()
}

/// `section`'s subsections, each with its caption.
fn subsections(section: Section) -> Vec<SubsectionInfo> {
    let mut titles: Vec<&'static str> = Vec::new();
    for entry in CATALOG.iter().filter(|entry| entry.place.section == section) {
        if !titles.contains(&entry.place.subsection) {
            titles.push(entry.place.subsection);
        }
    }
    titles
        .into_iter()
        .map(|title| {
            let entries: Vec<&CatalogEntry> = CATALOG
                .iter()
                .filter(|entry| entry.place.section == section && entry.place.subsection == title)
                .collect();
            SubsectionInfo {
                title,
                caption: caption(&entries),
            }
        })
        .collect()
}

/// Where `entries` live: their file, then the table they share, else their keys.
fn caption(entries: &[&CatalogEntry]) -> String {
    let mut files: Vec<&str> = entries.iter().map(|entry| entry.scope.shared_name()).collect();
    files.dedup();
    let keys: Vec<crate::config::KeyPath> = entries.iter().map(|entry| catalog_key(entry.key)).collect();
    // The parts every key's table shares. A map is a table of its own (`[sandbox.filesystem]`); any other key's name
    // (its last part) never counts.
    let shared = entries
        .iter()
        .zip(&keys)
        .fold(None::<Vec<String>>, |shared, (entry, key)| {
            let table = match entry.value_type {
                ValueType::Map { .. } | ValueType::ModelProfiles | ValueType::Flags { .. } => key.parts(),
                Bool
                | Text
                | ValueType::CommandLine
                | ValueType::TextList { .. }
                | ValueType::Integer { .. }
                | ValueType::IntegerOrWord { .. }
                | ValueType::Duration { .. }
                | ValueType::Choice { .. }
                | ValueType::ChoiceList { .. }
                | ValueType::TextPairs { .. }
                | ValueType::Models
                | ValueType::SessionWidgets { .. }
                | ValueType::Token { .. } => &key.parts()[..key.parts().len() - 1],
            };
            Some(match shared {
                None => table.to_vec(),
                Some(shared) => shared
                    .iter()
                    .zip(table)
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a.clone())
                    .collect(),
            })
        });
    let place = match shared.filter(|table| !table.is_empty()) {
        Some(table) => format!("[{}]", crate::config::KeyPath::new(table)),
        None => keys.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "),
    };
    format!("{} › {place}", files.join(", "))
}

/// Where Settings shows a setting: its section, the subsection in it (a table of the file, named for people), and
/// whether it waits under the subsection's Advanced fold. A section's subsections are listed in the catalog's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Place {
    pub section: Section,
    pub subsection: &'static str,
    pub advanced: bool,
    /// The session widget it belongs to, when it's one widget's: a phone shows it on that widget's page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget: Option<&'static str>,
}

/// A setting shown in `subsection` of `section`.
const fn at(section: Section, subsection: &'static str) -> Place {
    Place {
        section,
        subsection,
        advanced: false,
        widget: None,
    }
}

impl Place {
    /// The same place, under the subsection's Advanced fold.
    const fn advanced(self) -> Place {
        Place { advanced: true, ..self }
    }

    /// The same place, for a setting of the session widget named `widget`.
    const fn of_widget(self, widget: &'static str) -> Place {
        Place {
            widget: Some(widget),
            ..self
        }
    }
}

#[derive(Debug)]
pub struct CatalogEntry {
    /// The key as written in its file (`pi.stop.kill_after` is `[pi.stop] kill_after`).
    pub key: &'static str,
    /// The file family it lives in.
    pub scope: Scope,
    pub value_type: ValueType,
    pub applies: Applies,
    /// Where Settings shows it.
    pub place: Place,
    /// Its name in Settings, in words: "Keep Mac Awake", not `daemon.keep_awake`.
    pub title: &'static str,
    /// One line under the title, when the title alone doesn't say what it does.
    pub description: Option<&'static str>,
    /// The value when no file sets it, from the daemon's defaults.
    default: fn(&DaemonConfig) -> Value,
}

const fn catalog_entry_of(
    scope: Scope,
    key: &'static str,
    place: Place,
    title: &'static str,
    value_type: ValueType,
    applies: Applies,
    default: fn(&DaemonConfig) -> Value,
) -> CatalogEntry {
    CatalogEntry {
        key,
        scope,
        value_type,
        applies,
        place,
        title,
        description: None,
        default,
    }
}

const fn host(
    key: &'static str,
    place: Place,
    title: &'static str,
    value_type: ValueType,
    applies: Applies,
    default: fn(&DaemonConfig) -> Value,
) -> CatalogEntry {
    catalog_entry_of(Scope::Host, key, place, title, value_type, applies, default)
}

const fn client(key: &'static str, place: Place, title: &'static str, value_type: ValueType) -> CatalogEntry {
    catalog_entry_of(Scope::Client, key, place, title, value_type, Applies::Live, null)
}

const fn project(
    key: &'static str,
    place: Place,
    title: &'static str,
    value_type: ValueType,
    default: fn(&DaemonConfig) -> Value,
) -> CatalogEntry {
    catalog_entry_of(Scope::Project, key, place, title, value_type, Applies::Live, default)
}

impl CatalogEntry {
    /// The same entry with a line under its title.
    const fn described(self, description: &'static str) -> CatalogEntry {
        CatalogEntry {
            description: Some(description),
            ..self
        }
    }
}

fn empty(_: &DaemonConfig) -> Value {
    json!([])
}

fn null(_: &DaemonConfig) -> Value {
    Value::Null
}

use Applies::{Live, Restart};
use ValueType::{Bool, Text};

/// A list of folders the nearer file replaces whole.
const FOLDER_LIST: ValueType = ValueType::TextList { merge: Merge::Whole };

/// A port.
const PORT: ValueType = ValueType::Integer {
    min: 1,
    max: 65535,
    step: 1,
    unit: None,
};
/// A widget zone's edge, in percent; the file's check keeps warning below danger.
const PERCENT: ValueType = ValueType::Integer {
    min: 1,
    max: 100,
    step: 1,
    unit: Some("%"),
};
/// A corner size, in points.
const CORNER: ValueType = ValueType::Integer {
    min: 0,
    max: 24,
    step: 1,
    unit: Some("pt"),
};
/// The base text size, in points.
const TEXT_POINTS: ValueType = ValueType::Integer {
    min: 10,
    max: 24,
    step: 1,
    unit: Some("pt"),
};
/// The conversation column's width: the file's check (`ColumnWidth::RANGE`).
const COLUMN_WIDTH: ValueType = ValueType::Integer {
    min: *crate::config::ColumnWidth::RANGE.start() as i64,
    max: *crate::config::ColumnWidth::RANGE.end() as i64,
    step: 20,
    unit: Some("pt"),
};

/// How many sessions may work at once.
const WORKING_SESSIONS: ValueType = ValueType::Integer {
    min: 1,
    max: 50,
    step: 1,
    unit: None,
};
/// A chat's context budget; the file's check only refuses 0.
const CONTEXT_BUDGET: ValueType = ValueType::IntegerOrWord {
    min: 10_000,
    max: 1_000_000,
    step: 10_000,
    unit: Some("tokens"),
    start: 100_000,
    number_title: "Tokens",
    word: Choice {
        title: Some("Model's Window"),
        ..Choice::plain("window")
    },
};
/// How many exchanges a chat's new session carries over.
const EXCHANGES: ValueType = ValueType::Integer {
    min: 0,
    max: 20,
    step: 1,
    unit: None,
};
/// A carried message's cap.
const MESSAGE_CHARS: ValueType = ValueType::Integer {
    min: 100,
    max: 20_000,
    step: 100,
    unit: Some("chars"),
};
/// How many results a chat's history search returns.
const SEARCH_HITS: ValueType = ValueType::Integer {
    min: 1,
    max: 50,
    step: 1,
    unit: None,
};
/// A search result's cap.
const RESULT_CHARS: ValueType = ValueType::Integer {
    min: 50,
    max: 5_000,
    step: 50,
    unit: Some("chars"),
};
/// A chat's memory budget.
const MEMORY_TOKENS: ValueType = ValueType::Integer {
    min: 100,
    max: 20_000,
    step: 100,
    unit: Some("tokens"),
};
/// How a chat's agent saves to its memory.
const WRITE_MODE: ValueType = ValueType::Choice {
    options: &crate::config::tables::chats::WriteMode::CHOICES,
};

const DURATION: ValueType = ValueType::Duration { never: false };

/// A `[sandbox]` map of keys to `allow` or `deny`, with an example key for an empty field.
const fn effect_map(placeholder: &'static str) -> ValueType {
    ValueType::Map {
        values: &crate::config::Effect::CHOICES,
        placeholder,
    }
}

fn empty_map(_: &DaemonConfig) -> Value {
    json!({})
}

const TIME_STAMPS: &str = "Tell the agent each message's date and time, and the gap since the last one";
const IDLE_GAP: &str = "A message after a gap this long starts a new session";
const BUDGET: &str = "Past it, a new session starts; at the model's window, pi compacts instead";
const CARRIED: &str = "The last exchanges a new session starts with";
const CARRIED_LENGTH: &str = "Longer carried messages are cut to this";
const SEARCH: &str = "Let the agent search the chat's earlier sessions";
const RESULTS: &str = "The most results one search returns";
const RESULT_LENGTH: &str = "Longer results are cut to this";
const MEMORY_BUDGET: &str = "Past this size, the agent can only shrink the memory";

use Section::{
    Appearance, Chats, Connection, General, Integrations, Logging, Pi, Projects, Sandbox, Sessions, Workers, Workflows,
    Workspace,
};

const PUSH_ENABLED: &str = "notifications.push.enabled";
const PUSH_RELAY: &str = "notifications.push.relay";

/// Every setting the apps show, in the order Settings lists them: by section, then by subsection in the order each
/// first appears, then as listed.
pub static CATALOG: &[CatalogEntry] = &[
    // General
    host(
        "daemon.keep_awake",
        at(General, "Daemon"),
        "Keep Mac Awake",
        Bool,
        Live,
        |c| json!(c.keep_awake),
    )
    .described("Hold the Mac awake while sessions are live, so the phone can reach them"),
    host(
        "daemon.login_shell",
        at(General, "Daemon"),
        "Login Shell",
        Bool,
        Restart,
        |c| json!(c.env.login_shell),
    )
    .described("Sessions start with your login shell's environment ($SHELL -l)"),
    host("backups.folder", at(General, "Backups"), "Folder", Text, Live, null).described(
        "Every day, Piton copies its own data into piton-backups in this folder, which has to exist. Empty: Piton's own \
         folder",
    ),
    host(
        PUSH_ENABLED,
        at(General, "Notifications"),
        "Push Notifications",
        Bool,
        Live,
        |c| json!(c.push.turned_on()),
    )
    .described(
        "Tell all your devices, also while Piton is closed. The text passes through the relay and Apple. When off, a Mac \
         shows notifications itself while Piton is open.",
    ),
    host(
        PUSH_RELAY,
        at(General, "Notifications"),
        "Relay Address",
        Text,
        Live,
        null,
    )
    .described("Where push notifications are sent, to be handed to Apple"),
    // Connection
    // Unset: what the daemon does without a file's say, used when installed (`integration_defaults`).
    host(
        "integrations.tailscale.enabled",
        at(Connection, "Tailscale"),
        "Tailscale",
        Bool,
        Restart,
        null,
    )
    .described("Serve the apps on this Mac's tailnet addresses"),
    host(
        "integrations.tailscale.command",
        at(Connection, "Tailscale").advanced(),
        "Command",
        ValueType::CommandLine,
        Restart,
        |c| json!(c.integrations.tailscale.command),
    )
    .described(INTEGRATION_COMMAND),
    host(
        "integrations.tailscale.port",
        at(Connection, "Tailscale").advanced(),
        "Port",
        PORT,
        Restart,
        |c| json!(c.integrations.tailnet.port),
    ),
    host(
        "integrations.tailscale.heartbeat",
        at(Connection, "Tailscale").advanced(),
        "Heartbeat",
        DURATION,
        Restart,
        |c| json!(c.integrations.tailnet.heartbeat),
    )
    .described("Ping each app this often; drop it after three unanswered pings"),
    host(
        "integrations.tailscale.retry",
        at(Connection, "Tailscale").advanced(),
        "Retry",
        DURATION,
        Restart,
        |c| json!(c.integrations.tailnet.retry),
    )
    .described("While Tailscale isn't up, try again this often"),
    // Appearance
    // Unset (`null`): the built-in theme, the system's appearance, the theme's palettes and fonts.
    client("appearance.theme", at(Appearance, "Theme"), "Theme", Text),
    catalog_entry_of(
        Scope::Client,
        "appearance.mode",
        at(Appearance, "Theme"),
        "Mode",
        ValueType::Choice {
            options: &Choice::plain_all(["system", "light", "dark"]),
        },
        Live,
        |_| json!("system"),
    ),
    client("appearance.dark_palette", at(Appearance, "Theme"), "Dark Palette", Text),
    client(
        "appearance.light_palette",
        at(Appearance, "Theme"),
        "Light Palette",
        Text,
    ),
    // The user's fonts: overrides of the font tokens for every theme.
    client(TEXT_FONT, at(Appearance, "Fonts"), "Text Font", Text),
    client(CODE_FONT, at(Appearance, "Fonts"), "Code Font", Text),
    client(TEXT_SIZE, at(Appearance, "Fonts"), "Text Size", TEXT_POINTS).described("Most text sizes and spacing follow it"),
    // The corner style and each style's sizes: overrides of the shape tokens for every theme. Unset: the theme's.
    client(
        CORNER_STYLE,
        at(Appearance, "Shape"),
        "Corners",
        ValueType::Choice {
            options: &Choice::plain_all(crate::config::CornerStyle::NAMES),
        },
    ),
    client(CORNER_ROUND_S, at(Appearance, "Shape").advanced(), "Round Controls", CORNER),
    client(CORNER_ROUND_M, at(Appearance, "Shape").advanced(), "Round Overlays", CORNER),
    client(CORNER_ROUND_L, at(Appearance, "Shape").advanced(), "Round Panels", CORNER),
    client(
        CORNER_CHAMFER_S,
        at(Appearance, "Shape").advanced(),
        "Chamfered Controls",
        CORNER,
    ),
    client(
        CORNER_CHAMFER_M,
        at(Appearance, "Shape").advanced(),
        "Chamfered Overlays",
        CORNER,
    ),
    client(
        CORNER_CHAMFER_L,
        at(Appearance, "Shape").advanced(),
        "Chamfered Panels",
        CORNER,
    ),
    // Workspace
    catalog_entry_of(
        Scope::Client,
        SESSION_CARDS,
        at(Workspace, "Session List"),
        "Cards",
        ValueType::Choice {
            options: &crate::config::SessionCards::CHOICES,
        },
        Live,
        |_| json!(crate::config::SessionCards::default()),
    )
    .described("How much a session list card shows"),
    // The range is the file's check (`ColumnWidth::RANGE`).
    catalog_entry_of(
        Scope::Client,
        COLUMN_MAX_WIDTH,
        at(Workspace, "Conversation"),
        "Max Width",
        COLUMN_WIDTH,
        Live,
        |_| json!(crate::config::ColumnWidth::DEFAULT),
    )
    .described("The widest the conversation and prompt box get"),
    catalog_entry_of(
        Scope::Client,
        DIFF_LAYOUT,
        at(Workspace, "Explorer"),
        "Diff Layout",
        ValueType::Choice {
            options: &crate::config::DiffLayout::CHOICES,
        },
        Live,
        |_| json!(crate::config::DiffLayout::default()),
    )
    .described("How a diff opens on the Mac and iPad; on iPhone it's always inline"),
    host(
        "workspace.runs.verbs.built_in",
        at(Workspace, "Run Verbs"),
        "Built-In Verbs",
        Bool,
        Live,
        |_| json!(true),
    )
    .described("Pick from Piton's own verbs too; off, only from yours"),
    host(
        "workspace.runs.verbs.custom",
        at(Workspace, "Run Verbs"),
        "Custom Verbs",
        ValueType::TextPairs {
            placeholders: ["Brewing coffee", "Brewed coffee"],
        },
        Live,
        empty,
    )
    .described("Each pair is what a run shows while it works, then once it's done"),
    // Unset (`null`): every widget, in the apps' order; none extended.
    client(
        SESSION_WIDGETS,
        at(Workspace, "Widgets"),
        "Shown",
        ValueType::SessionWidgets {
            widgets: &crate::config::SessionWidget::CHOICES,
        },
    )
    .described("What a session's view shows, in this order"),
    // The widgets' bars, in percent, each bar a subsection of its own; the file's check keeps each in 1...100 and
    // warning below danger.
    host(
        "workspace.widgets.context.zones.warning",
        at(Workspace, "Context Zones").of_widget("context"),
        "Warning",
        PERCENT,
        Live,
        |c| json!(c.zones.context.warning),
    )
    .described("The Context widget's bar turns yellow from this percent"),
    host(
        "workspace.widgets.context.zones.danger",
        at(Workspace, "Context Zones").of_widget("context"),
        "Danger",
        PERCENT,
        Live,
        |c| json!(c.zones.context.danger),
    )
    .described("The Context widget's bar turns red from this percent"),
    host(
        "workspace.widgets.limits.zones.warning",
        at(Workspace, "Limits Zones").of_widget("limits"),
        "Warning",
        PERCENT,
        Live,
        |c| json!(c.zones.limits.warning),
    )
    .described("The 5-hour and weekly limits bars turn yellow from this percent"),
    host(
        "workspace.widgets.limits.zones.danger",
        at(Workspace, "Limits Zones").of_widget("limits"),
        "Danger",
        PERCENT,
        Live,
        |c| json!(c.zones.limits.danger),
    )
    .described("The 5-hour and weekly limits bars turn red from this percent"),
    // Projects
    host(
        "projects.folders",
        at(Projects, "Projects"),
        "Folders",
        FOLDER_LIST,
        Live,
        empty,
    )
    .described("Where the apps browse and start sessions"),
    host(
        "projects.favorites",
        at(Projects, "Projects"),
        "Favorites",
        FOLDER_LIST,
        Live,
        empty,
    )
    .described("Projects the new-session picker offers first"),
    // Sessions
    // Unset (`null`): pi's own defaults.
    project(
        models::MODELS,
        at(Sessions, "Defaults"),
        "Models",
        ValueType::Models,
        null,
    )
    .described("What new sessions start with, and chats that follow the default"),
    project(
        "sessions.defaults.checkout",
        at(Sessions, "Defaults"),
        "Checkout",
        ValueType::Choice {
            options: &crate::config::tables::sessions::Checkout::CHOICES,
        },
        |_| json!(crate::config::tables::sessions::Checkout::NewWorker),
    )
    .described("Where a new session works"),
    project(
        "sessions.defaults.runtime",
        at(Sessions, "Defaults"),
        "Runtime",
        ValueType::Choice {
            options: &crate::launch::SessionRuntime::CHOICES,
        },
        |_| json!(crate::launch::SessionRuntime::Sandbox),
    )
    .described("What a new session runs in"),
    project(
        models::PROFILES,
        at(Sessions, "Model Profiles"),
        "Profiles",
        ValueType::ModelProfiles,
        empty_map,
    )
    .described("Named models to choose together, here and in the model menu"),
    host(
        flags::FLAGS,
        at(Sessions, "Flags"),
        "Flags",
        ValueType::Flags {
            colors: &crate::session::flag::FlagColor::CHOICES,
            priorities: &crate::session::flag::FlagPriority::CHOICES,
            defaults: &crate::session::flag::DEFAULTS,
        },
        Live,
        empty_map,
    )
    .described("What you flag sessions with, in the order you're offered them"),
    // Drawn by the flags' editor, as their rows' order.
    host(
        "sessions.flag_order",
        at(Sessions, "Flags"),
        "Order",
        ValueType::TextList { merge: Merge::Ordered },
        Live,
        |c| json!(c.flags.order()),
    )
    .described("The order you're offered the flags in"),
    host(
        "sessions.status_labels.starting",
        at(Sessions, "Status Labels"),
        "Starting",
        Text,
        Live,
        |c| json!(c.status_labels.starting),
    )
    .described("A new session for a tracker item, until its workflow starts"),
    host(
        "sessions.status_labels.planning",
        at(Sessions, "Status Labels"),
        "Planning",
        Text,
        Live,
        |c| json!(c.status_labels.planning),
    )
    .described("The work is being planned"),
    host(
        "sessions.status_labels.implementing",
        at(Sessions, "Status Labels"),
        "Implementing",
        Text,
        Live,
        |c| json!(c.status_labels.implementing),
    )
    .described("The work is being done, reviewed, or fixed"),
    host(
        "sessions.status_labels.blocked",
        at(Sessions, "Status Labels"),
        "Blocked",
        Text,
        Live,
        |c| json!(c.status_labels.blocked),
    )
    .described("The agent stopped, and other work has to finish first"),
    host(
        "sessions.status_labels.ready",
        at(Sessions, "Status Labels"),
        "Ready",
        Text,
        Live,
        |c| json!(c.status_labels.ready),
    )
    .described("The result is reviewed and reported"),
    host(
        "sessions.status_labels.shipped",
        at(Sessions, "Status Labels"),
        "Shipped",
        Text,
        Live,
        |c| json!(c.status_labels.shipped),
    )
    .described("The work is merged or completed"),
    host(
        "sessions.status_labels.canceled",
        at(Sessions, "Status Labels"),
        "Canceled",
        Text,
        Live,
        |c| json!(c.status_labels.canceled),
    )
    .described("The work was given up"),
    host(
        "sessions.status_labels.working",
        at(Sessions, "Status Labels"),
        "Working",
        Text,
        Live,
        |c| json!(c.status_labels.working),
    )
    .described("The agent runs, on no workflow or on finished work"),
    host(
        "sessions.status_labels.idle",
        at(Sessions, "Status Labels"),
        "Idle",
        Text,
        Live,
        |c| json!(c.status_labels.idle),
    )
    .described("The agent waits for your next message"),
    host(
        "sessions.status_labels.needs_input",
        at(Sessions, "Status Labels"),
        "Needs Input",
        Text,
        Live,
        |c| json!(c.status_labels.needs_input),
    )
    .described("The agent asks you something"),
    host(
        "sessions.status_labels.stopping",
        at(Sessions, "Status Labels"),
        "Stopping",
        Text,
        Live,
        |c| json!(c.status_labels.stopping),
    )
    .described("The session is being stopped"),
    host(
        "sessions.status_labels.stopped",
        at(Sessions, "Status Labels"),
        "Stopped",
        Text,
        Live,
        |c| json!(c.status_labels.stopped),
    )
    .described("No agent runs"),
    project(
        "sessions.defaults.gates.plan",
        at(Sessions, "Gates"),
        "Plan",
        Bool,
        no_wait,
    )
    .described("Wait for your approval of a Task's plan before implementing it"),
    project(
        "sessions.defaults.gates.submit",
        at(Sessions, "Gates"),
        "Submit",
        Bool,
        waits,
    )
    .described("Wait for you to commit, push, and open the pull request"),
    project(
        "sessions.defaults.gates.ship",
        at(Sessions, "Gates"),
        "Ship",
        Bool,
        waits,
    )
    .described("Wait for you to merge, mark it Done, and clean up"),
    project(
        "sessions.permissions.start_session",
        at(Sessions, "Permissions"),
        "Start Session",
        PERMISSION_MODE,
        ask,
    )
    .described("An agent starts a session you asked it for, in a new worker when it needs one"),
    project(
        "sessions.permissions.delete_worker",
        at(Sessions, "Permissions"),
        "Delete Worker",
        PERMISSION_MODE,
        ask,
    )
    .described(
        "An agent deletes a worker; one with uncommitted or unpushed work or flagged sessions asks you even when allowed",
    ),
    project(
        "sessions.max_working",
        at(Sessions, "Permissions"),
        "Max Working Sessions",
        WORKING_SESSIONS,
        |_| json!(crate::config::tables::sessions::DEFAULT_MAX_WORKING),
    )
    .described("An agent's start is refused while this many sessions work, yours included; your own never is"),
    host(
        "approvals.timeout",
        at(Sessions, "Approvals"),
        "Timeout",
        ValueType::Duration { never: true },
        Live,
        |c| json!(c.approval_timeout),
    )
    .described("How long an approval waits for you; then the action doesn't happen"),
    // Chats
    project(
        "chats.assistant.memory.write_mode",
        at(Chats, "Assistant"),
        "Memory Write Mode",
        WRITE_MODE,
        write_mode,
    )
    .described("How the agent saves to the chat's memory"),
    project(
        "chats.assistant.timestamps",
        at(Chats, "Assistant"),
        "Timestamps",
        Bool,
        on,
    )
    .described(TIME_STAMPS),
    project(
        "chats.assistant.idle_gap",
        at(Chats, "Assistant").advanced(),
        "Idle Gap",
        DURATION,
        idle_gap,
    )
    .described(IDLE_GAP),
    project(
        "chats.assistant.context_budget",
        at(Chats, "Assistant").advanced(),
        "Context Budget",
        CONTEXT_BUDGET,
        window,
    )
    .described(BUDGET),
    project(
        "chats.assistant.carry_over.exchanges",
        at(Chats, "Assistant").advanced(),
        "Carry-Over Exchanges",
        EXCHANGES,
        exchanges,
    )
    .described(CARRIED),
    project(
        "chats.assistant.carry_over.message_length",
        at(Chats, "Assistant").advanced(),
        "Carry-Over Message Length",
        MESSAGE_CHARS,
        message_chars,
    )
    .described(CARRIED_LENGTH),
    project(
        "chats.assistant.history_search.enabled",
        at(Chats, "Assistant").advanced(),
        "History Search",
        Bool,
        on,
    )
    .described(SEARCH),
    project(
        "chats.assistant.history_search.results",
        at(Chats, "Assistant").advanced(),
        "Search Results",
        SEARCH_HITS,
        hits,
    )
    .described(RESULTS),
    project(
        "chats.assistant.history_search.result_length",
        at(Chats, "Assistant").advanced(),
        "Search Result Length",
        RESULT_CHARS,
        result_chars,
    )
    .described(RESULT_LENGTH),
    project(
        "chats.assistant.memory.budget",
        at(Chats, "Assistant").advanced(),
        "Memory Budget",
        MEMORY_TOKENS,
        memory_budget,
    )
    .described(MEMORY_BUDGET),
    project(
        "chats.project.memory.write_mode",
        at(Chats, "Project Chats"),
        "Memory Write Mode",
        WRITE_MODE,
        write_mode,
    )
    .described("How the agent saves to the chat's memory; the project's threads follow it too"),
    project(
        "chats.project.timestamps",
        at(Chats, "Project Chats"),
        "Timestamps",
        Bool,
        on,
    )
    .described(TIME_STAMPS),
    project(
        "chats.project.idle_gap",
        at(Chats, "Project Chats").advanced(),
        "Idle Gap",
        DURATION,
        idle_gap,
    )
    .described(IDLE_GAP),
    project(
        "chats.project.context_budget",
        at(Chats, "Project Chats").advanced(),
        "Context Budget",
        CONTEXT_BUDGET,
        window,
    )
    .described(BUDGET),
    project(
        "chats.project.carry_over.exchanges",
        at(Chats, "Project Chats").advanced(),
        "Carry-Over Exchanges",
        EXCHANGES,
        exchanges,
    )
    .described(CARRIED),
    project(
        "chats.project.carry_over.message_length",
        at(Chats, "Project Chats").advanced(),
        "Carry-Over Message Length",
        MESSAGE_CHARS,
        message_chars,
    )
    .described(CARRIED_LENGTH),
    project(
        "chats.project.history_search.enabled",
        at(Chats, "Project Chats").advanced(),
        "History Search",
        Bool,
        on,
    )
    .described(SEARCH),
    project(
        "chats.project.history_search.results",
        at(Chats, "Project Chats").advanced(),
        "Search Results",
        SEARCH_HITS,
        hits,
    )
    .described(RESULTS),
    project(
        "chats.project.history_search.result_length",
        at(Chats, "Project Chats").advanced(),
        "Search Result Length",
        RESULT_CHARS,
        result_chars,
    )
    .described(RESULT_LENGTH),
    project(
        "chats.project.memory.budget",
        at(Chats, "Project Chats").advanced(),
        "Memory Budget",
        MEMORY_TOKENS,
        memory_budget,
    )
    .described(MEMORY_BUDGET),
    project(
        "chats.workstream.memory.write_mode",
        at(Chats, "Workstream Chats"),
        "Memory Write Mode",
        WRITE_MODE,
        write_mode,
    )
    .described("How the agent saves to the chat's memory"),
    project(
        "chats.workstream.timestamps",
        at(Chats, "Workstream Chats"),
        "Timestamps",
        Bool,
        on,
    )
    .described(TIME_STAMPS),
    project(
        "chats.workstream.memory.budget",
        at(Chats, "Workstream Chats"),
        "Memory Budget",
        MEMORY_TOKENS,
        memory_budget,
    )
    .described(MEMORY_BUDGET),
    // Workers
    project(
        "workers.permissions.update_protected_files",
        at(Workers, "Permissions"),
        "Update Protected Files",
        PERMISSION_MODE,
        ask,
    )
    .described("Piton changes .piton/ or .pi/ in a new worker clone or your checkout, whoever started it"),
    project(
        "workers.clone.skipped_paths",
        at(Workers, "Worker Clone"),
        "Skipped Paths",
        ValueType::TextList { merge: Merge::PerEntry },
        empty,
    )
    .described("Files and folders not copied into a new worker clone; each path is relative to the project"),
    // Workflows
    // Not the tracker and the forge: a project's own, never in the global files Settings edits.
    project(
        "workflows.enabled",
        at(Workflows, "Workflows"),
        "Workflows",
        Bool,
        on,
    )
    .described("The Epic and Task workflows, in projects that don't set it themselves"),
    // Unset (`null`): there's no default; a project's workflows need one.
    project(
        "workflows.branches.format",
        at(Workflows, "Branches"),
        "Format",
        ValueType::Choice {
            options: &crate::config::BranchFormat::CHOICES,
        },
        null,
    )
    .described("How workflows name a Task's or an Epic's branch"),
    project(
        "workflows.branches.username",
        at(Workflows, "Branches"),
        "Username",
        Text,
        null,
    )
    .described("The prefix in the format with a username"),
    // Sandbox
    project(
        "sandbox.profile",
        at(Sandbox, "Profile"),
        "Profile",
        ValueType::Choice {
            options: &crate::config::Profile::CHOICES,
        },
        |_| json!("standard"),
    )
    .described("The built-in entries the sandbox starts from"),
    project(
        "sandbox.presets",
        at(Sandbox, "Profile"),
        "Presets",
        ValueType::ChoiceList {
            choices: &crate::config::Preset::CHOICES,
        },
        empty,
    )
    .described("What a toolchain needs beyond the profile: its caches and state"),
    // Unset: what the global profile and presets give it (`project_value`).
    project(
        "sandbox.allow_tcp_listening",
        at(Sandbox, "Profile").advanced(),
        "TCP Listening",
        Bool,
        null,
    )
    .described("Dev servers and test daemons; reachable on every address, your network's too"),
    project(
        "sandbox.allow_git_control_files",
        at(Sandbox, "Profile").advanced(),
        "Git Control Files",
        Bool,
        null,
    )
    .described("Write Git's hooks and configuration, which Git on the host runs"),
    project(
        "sandbox.allow_launching_apps",
        at(Sandbox, "Profile").advanced(),
        "Launching Apps",
        Bool,
        null,
    )
    .described("Open files, apps, and links, and script other apps; what macOS starts runs outside the sandbox"),
    project(
        "sandbox.filesystem",
        at(Sandbox, "Filesystem"),
        "Paths",
        ValueType::Map {
            values: &crate::config::FileAccess::CHOICES,
            placeholder: "~/Library/Caches/tool",
        },
        empty_map,
    )
    .described("Each rule gives one file or folder an access level; a deeper path's rule wins over its folder's"),
    project(
        "sandbox.network.connections",
        at(Sandbox, "Network"),
        "Connections",
        effect_map("github.com"),
        empty_map,
    )
    .described("Each rule allows or blocks one host or port; Piton asks about hosts no rule covers"),
    project(
        "sandbox.network.unix_socket_connections",
        at(Sandbox, "Network").advanced(),
        "Unix Socket Connections",
        effect_map("$SSH_AUTH_SOCK"),
        empty_map,
    )
    .described("Each rule allows or blocks connecting to one socket, or the sockets in a folder"),
    project(
        "sandbox.network.unix_socket_bindings",
        at(Sandbox, "Network").advanced(),
        "Unix Socket Bindings",
        effect_map("~/project/run"),
        empty_map,
    )
    .described("Each rule allows or blocks creating sockets in one folder"),
    project(
        "sandbox.macos.services",
        at(Sandbox, "macOS Services"),
        "Services",
        effect_map("com.example.agent"),
        empty_map,
    )
    .described(
        "Each rule allows or blocks one macOS service, or a prefix (com.example.*); a service can drive its app",
    ),
    // Not `sandbox.silence`: its entries are tables (`{ target, process }`), edited in the file; a notice names each.
    // Pi
    host("pi.command", at(Pi, "Command"), "Command", ValueType::CommandLine, Live, |c| {
        json!(c.pi.command)
    })
    .described("The pi program, and arguments for its every run: sessions and title writing. Typed as in a terminal"),
    host("pi.args", at(Pi, "Command"), "Arguments", ValueType::CommandLine, Live, |c| {
        json!(c.pi.args)
    })
    .described("Added only when Pi runs a session. Typed as in a terminal"),
    host(
        "pi.stop.terminate_after",
        at(Pi, "Stop"),
        "Terminate After",
        DURATION,
        Live,
        |c| json!(c.stop.terminate_after),
    )
    .described("Time for Pi to finish once its input closes, before SIGTERM"),
    host(
        "pi.stop.kill_after",
        at(Pi, "Stop"),
        "Kill After",
        DURATION,
        Live,
        |c| json!(c.stop.kill_after),
    )
    .described("Time to exit after SIGTERM, before SIGKILL"),
    project(
        "tools.bash.timeout",
        at(Pi, "Bash Tool"),
        "Time Limit",
        ValueType::Duration { never: true },
        |_| json!(crate::config::tables::bash::DEFAULT_TIMEOUT),
    )
    .described(
        "For an agent's command, unless the agent gives it another. Over it, the command is stopped. A repository can \
         set its own",
    ),
    host(
        "tools.bash.memory_percent",
        at(Pi, "Bash Tool"),
        "Memory Limit",
        PERCENT,
        Live,
        |c| json!(c.bash_memory_percent),
    )
    .described(
        "Of this Mac's memory, for one command, your own ! commands included, and everything it starts. Over it, the \
         command is stopped",
    ),
    // Integrations
    host(
        "integrations.mise.enabled",
        at(Integrations, "mise"),
        "mise",
        Bool,
        Restart,
        null,
    )
    .described("Project environments: every launch gets its project's mise tools and variables, and new worker clones are trusted"),
    host(
        "integrations.mise.command",
        at(Integrations, "mise"),
        "Command",
        ValueType::CommandLine,
        Restart,
        |c| json!(c.integrations.mise.command),
    )
    .described(INTEGRATION_COMMAND),
    host(
        "integrations.fnox.enabled",
        at(Integrations, "fnox"),
        "fnox",
        Bool,
        Restart,
        null,
    )
    .described(
        "Credential proxy: Pi holds placeholders, and fnox puts the real secrets into the requests its rules allow (experimental)",
    ),
    host(
        "integrations.fnox.command",
        at(Integrations, "fnox"),
        "Command",
        ValueType::CommandLine,
        Restart,
        |c| json!(c.integrations.fnox.command),
    )
    .described(INTEGRATION_COMMAND),
    // Live: `piton mcp` reads the file on each write.
    host(
        "mcp_server.allow_configuration_changes",
        at(Integrations, "MCP Server"),
        "Configuration Changes",
        Bool,
        Live,
        |_| json!(false),
    )
    .described(
        "Let Piton's MCP server change settings outside a session, such as from an editor; never what agents may do",
    ),
    // Logging
    host(
        "logging.default_level",
        at(Logging, "Host"),
        "Default Level",
        ValueType::Choice {
            options: &crate::logging::Mode::CHOICES,
        },
        Live,
        |c| json!(c.logging.mode),
    )
    .described("The level after a temporary one expires or the daemon restarts"),
    host(
        "logging.file",
        at(Logging, "Host"),
        "Log File",
        Text,
        Restart,
        |c| json!(c.log),
    )
    .described("Five files at most, 2 MiB each"),
];

/// The text font override's key: a token's key is quoted.
pub const TEXT_FONT: &str = "appearance.tokens.\"font.body.family\"";
/// The code font override's key.
pub const CODE_FONT: &str = "appearance.tokens.\"font.mono.family\"";
/// The text size override's key: the base size the others derive from.
pub const TEXT_SIZE: &str = "appearance.tokens.\"font.body.size\"";
/// The corner style override's key.
pub const CORNER_STYLE: &str = "appearance.tokens.\"shape.corner\"";
/// Each corner style's size overrides' keys: a control's, an overlay's, a panel's.
pub const CORNER_ROUND_S: &str = "appearance.tokens.\"corner.round.s\"";
pub const CORNER_ROUND_M: &str = "appearance.tokens.\"corner.round.m\"";
pub const CORNER_ROUND_L: &str = "appearance.tokens.\"corner.round.l\"";
pub const CORNER_CHAMFER_S: &str = "appearance.tokens.\"corner.chamfer.s\"";
pub const CORNER_CHAMFER_M: &str = "appearance.tokens.\"corner.chamfer.m\"";
pub const CORNER_CHAMFER_L: &str = "appearance.tokens.\"corner.chamfer.l\"";

/// The conversation column's maximum width.
pub const COLUMN_MAX_WIDTH: &str = "workspace.conversation.max_width";
/// How the explorer opens a diff.
pub const DIFF_LAYOUT: &str = "workspace.explorer.diff_layout";
/// The session list's card density.
pub const SESSION_CARDS: &str = "workspace.session_list.cards";
/// The session's widgets, in order, with their options.
pub const SESSION_WIDGETS: &str = "workspace.widgets.shown";

/// What an integration's `command` is.
const INTEGRATION_COMMAND: &str = "Typed as in a terminal; the program is found through your login shell's PATH";

/// What Piton does with an agent's request (`[workers.permissions]`).
const PERMISSION_MODE: ValueType = ValueType::Choice {
    options: &crate::config::PermissionMode::CHOICES,
};

fn ask(_: &DaemonConfig) -> Value {
    json!("ask")
}

/// A `[sessions.defaults.gates]` key waiting for the user: unset is today's behavior.
fn waits(_: &DaemonConfig) -> Value {
    json!(true)
}

fn no_wait(_: &DaemonConfig) -> Value {
    json!(false)
}

/// The `[chats]` defaults: what a chat runs with when no file sets the key (`crate::chat`).
fn on(_: &DaemonConfig) -> Value {
    json!(true)
}

fn write_mode(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_WRITE_MODE)
}

fn idle_gap(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_IDLE_GAP)
}

fn window(_: &DaemonConfig) -> Value {
    json!(crate::config::tables::chats::WindowWord::Window)
}

fn exchanges(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_CARRY_OVER_EXCHANGES)
}

fn message_chars(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_CARRY_OVER_CHARS)
}

fn hits(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_SEARCH_HITS)
}

fn result_chars(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_SEARCH_CHARS)
}

fn memory_budget(_: &DaemonConfig) -> Value {
    json!(crate::chat::DEFAULT_MEMORY_BUDGET)
}

/// The entry for `key` in `scope`.
pub fn catalog_entry(scope: Scope, key: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|entry| entry.scope == scope && entry.key == key)
}

/// One setting as the apps see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SettingInfo {
    /// The key as written in its file.
    pub key: String,
    pub scope: Scope,
    /// The value in effect: the file's (for a client setting, on the connection's device), else the default.
    pub value: Value,
    /// Where the value is set.
    pub location: Location,
    pub value_type: ValueType,
    pub applies: AppliesInfo,
    /// Where Settings shows it.
    pub place: Place,
    /// Its name in Settings.
    pub title: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<&'static str>,
    /// Something the user should fix, shown with the setting: an integration enabled but not installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// For a list shown by name, where each shown item is in `value`, which keeps the file's order: a change writes the
    /// list whole, so the apps change the item in its own place. Absent when the order in the file means something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sorted: Option<Vec<usize>>,
}

/// Where a setting's value is set: which file of its scope's pair, or which device sections of the client file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Location {
    /// A host or project setting: the file of the pair that sets it; `None` when neither does (the default applies).
    File { placement: Option<Sharing> },
    /// A client setting: the value of every section the file sets, and the one in effect on the connection's device
    /// (`None`: no section applies, the default does).
    Devices {
        sections: BTreeMap<DeviceSection, Value>,
        section: Option<DeviceSection>,
    },
    /// A value the files merge entry by entry: each entry of each file, in key order, the local file's before the
    /// shared one's for the same entry.
    Entries { entries: Vec<EntryInfo> },
}

/// When a change takes effect, and for a restart-only key whether it changed since the daemon started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppliesInfo {
    Live,
    Restart { pending: bool },
}

/// A setting's identity in the list: its scope and key.
type Id = (Scope, &'static str);

/// What the files said at the last good read, and why they can't be used now if they can't.
#[derive(Debug)]
pub struct Snapshot {
    /// Values as the files set them, else the default. A client setting's is as written, with its device sections
    /// (`null` when unset): its default applies per device, where no section does (`client_defaults`).
    values: BTreeMap<Id, Value>,
    /// Each client setting's value on a device no section applies to.
    client_defaults: BTreeMap<Id, Value>,
    placements: BTreeMap<Id, Option<Sharing>>,
    /// Each per-entry setting's entries, per file.
    entries: BTreeMap<Id, Vec<EntryInfo>>,
    /// Each integration's `enabled` while no file sets it (`integration_defaults`).
    integration_defaults: BTreeMap<Id, Value>,
    /// Each list shown by name: its items' places in the value, in the order shown.
    sorted: BTreeMap<Id, Vec<usize>>,
    /// Restart-only values the daemon started with.
    started: BTreeMap<Id, Value>,
    /// Warnings by setting: each enabled integration that isn't installed, on its `enabled` key.
    warnings: BTreeMap<Id, String>,
    /// The client file's keymap blocks at the last good read.
    pub keyboard_shortcuts: Vec<crate::config::KeymapBlock>,
    /// The client file's `[appearance]` at the last good read: the theme selection and overrides.
    appearance: crate::config::AppearanceGroup,
    /// The themes at the last good read of `themes/`.
    themes: crate::config::ThemeCatalog,
    /// Why some file's latest version can't be used (its values are the last good ones).
    pub error: Option<String>,
}

impl Snapshot {
    /// Reads the global files as the daemon starts. `integrations` is each integration's state the daemon decided at
    /// start.
    pub fn new(paths: &Paths, integrations: &crate::integrations::Integrations) -> Self {
        let mut snapshot = Self {
            values: BTreeMap::new(),
            client_defaults: BTreeMap::new(),
            placements: BTreeMap::new(),
            entries: BTreeMap::new(),
            integration_defaults: integration_defaults(integrations),
            sorted: BTreeMap::new(),
            started: BTreeMap::new(),
            warnings: integration_warnings(integrations),
            keyboard_shortcuts: Vec::new(),
            appearance: crate::config::AppearanceGroup::default(),
            themes: crate::config::ThemeCatalog::built_in(),
            error: None,
        };
        snapshot.reload(paths);
        snapshot.started = snapshot.restart_values();
        snapshot
    }

    fn restart_values(&self) -> BTreeMap<Id, Value> {
        CATALOG
            .iter()
            .filter(|entry| entry.applies == Restart)
            .filter_map(|entry| {
                let id = (entry.scope, entry.key);
                self.values.get(&id).map(|value| (id, value.clone()))
            })
            .collect()
    }

    /// Rereads the global files. Each scope's file is read on its own: one that can't be used keeps its last good
    /// values and says why; the others update.
    pub fn reload(&mut self, paths: &Paths) {
        let GlobalConfig { host, client, project } = crate::config::global(paths);
        let defaults = DaemonConfig::defaults(paths.clone());
        let mut errors = Vec::new();
        if let Ok(client) = &client {
            self.keyboard_shortcuts = client.keyboard.shortcuts.clone();
            self.appearance = client.appearance.clone();
        }
        match crate::config::themes(paths) {
            Ok(themes) => self.themes = themes,
            Err(e) => errors.push(e.to_string()),
        }
        let scopes: [(Scope, Result<Value, String>); 3] = [
            (
                Scope::Host,
                host.map(|host| file_value(&host)).map_err(|e| e.to_string()),
            ),
            (
                Scope::Client,
                client.map(|client| file_value(&client)).map_err(|e| e.to_string()),
            ),
            (Scope::Project, project_value(project)),
        ];
        for (scope, value) in scopes {
            let placements = paths.global_files(scope).read().map_err(|e| e.to_string());
            match (value, placements) {
                (Ok(value), Ok(placements)) => {
                    for entry in CATALOG.iter().filter(|entry| entry.scope == scope) {
                        let id = (scope, entry.key);
                        let default = (entry.default)(&defaults);
                        let unset = match scope {
                            Scope::Host | Scope::Project => {
                                self.integration_defaults.get(&id).cloned().unwrap_or(default)
                            }
                            Scope::Client => {
                                self.client_defaults.insert(id, default);
                                Value::Null
                            }
                        };
                        let mut current = lookup(&value, entry.key).cloned().unwrap_or(unset);
                        if let ValueType::CommandLine = entry.value_type {
                            current = command_line::shown(&current);
                        }
                        let origin = placements.of(entry.key);
                        if let Some(shape) = entry.value_type.shape() {
                            self.entries.insert(id, entries::read(paths, entry, shape, &current));
                        }
                        if let ValueType::TextList { merge: Merge::Whole } = entry.value_type {
                            self.sorted.insert(id, by_name(&current, &paths.home));
                        }
                        self.values.insert(id, current);
                        self.placements.insert(id, origin);
                    }
                }
                (Err(error), _) | (_, Err(error)) => errors.push(error),
            }
        }
        self.error = (!errors.is_empty()).then(|| errors.join("; "));
    }

    /// The theme `device` draws with: the selection and overrides resolved against the themes. When it can't be
    /// resolved (a theme or palette that doesn't exist, a reference that doesn't fit), why: the app keeps the last
    /// theme it drew with.
    pub fn theme(&self, device: Device) -> ThemeState {
        let resolved = crate::config::resolve_theme(&self.themes, &self.appearance.selection(device), device)
            .map_err(|e| e.to_string());
        let contrast = match &resolved {
            Ok(theme) => contrast_warnings(theme),
            Err(_) => Vec::new(),
        };
        let customizations = match &resolved {
            Ok(theme) => customization::list(&self.appearance, theme, device),
            Err(_) => Vec::new(),
        };
        ThemeState {
            resolved,
            contrast,
            themes: self.themes.summaries(),
            tokens: customization::tokens(),
            customizations,
        }
    }

    /// The warning on the push switch while it's on with no address to send to.
    fn missing_relay(&self, id: Id) -> Option<String> {
        let written = |key| self.values.get(&(Scope::Host, key));
        let missing = id == (Scope::Host, PUSH_ENABLED)
            && written(PUSH_ENABLED) == Some(&json!(true))
            && written(PUSH_RELAY).is_none_or(Value::is_null);
        missing.then(|| "Nothing is pushed yet: enter a relay address below.".into())
    }

    /// The list as a client on `device` sees it: client settings resolved for that device.
    pub fn info(&self, device: Device) -> Vec<SettingInfo> {
        CATALOG
            .iter()
            .map(|entry| {
                let id = (entry.scope, entry.key);
                let written = self.values.get(&id).cloned().unwrap_or(Value::Null);
                let (value, location) = match (entry.scope, self.entries.get(&id)) {
                    (Scope::Host | Scope::Project, Some(entries)) => (
                        written,
                        Location::Entries {
                            entries: entries.clone(),
                        },
                    ),
                    (Scope::Host | Scope::Project, None) => (
                        written,
                        Location::File {
                            placement: self.placements.get(&id).copied().flatten(),
                        },
                    ),
                    (Scope::Client, Some(_) | None) => {
                        let (value, location) = resolve_client(&written, device);
                        let value = value.or_else(|| self.client_defaults.get(&id).cloned());
                        (value.unwrap_or(Value::Null), location)
                    }
                };
                let applies = match entry.applies {
                    Live => AppliesInfo::Live,
                    Restart => AppliesInfo::Restart {
                        pending: self.started.get(&id).is_some_and(|started| *started != value),
                    },
                };
                SettingInfo {
                    key: entry.key.into(),
                    scope: entry.scope,
                    location,
                    value_type: entry.value_type,
                    applies,
                    place: entry.place,
                    title: entry.title,
                    description: entry.description,
                    warning: self.warnings.get(&id).cloned().or_else(|| self.missing_relay(id)),
                    sorted: self.sorted.get(&id).cloned(),
                    value,
                }
            })
            .collect()
    }
}

/// The places of `folders` (a list of paths) by folder name, as the project picker orders them.
fn by_name(folders: &Value, home: &std::path::Path) -> Vec<usize> {
    let mut places: Vec<_> = folders
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(place, folder)| {
            let path = crate::config::expand_home(folder.as_str().unwrap_or_default(), home);
            let path = std::fs::canonicalize(&path).unwrap_or(path);
            (super::workspaces::by_name(&path), place)
        })
        .collect();
    places.sort();
    places.into_iter().map(|(_, place)| place).collect()
}

/// What the apps need to draw and to choose a theme.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThemeState {
    /// The theme in effect on the connection's device, or why the selection can't be used.
    #[serde(flatten, serialize_with = "resolved")]
    pub resolved: Result<crate::config::ResolvedTheme, String>,
    /// Pairs the resolved palettes don't keep readable (`contrast::PAIRS`): a warning, never a refusal.
    pub contrast: Vec<String>,
    /// Every theme, for the selects.
    pub themes: Vec<crate::config::ThemeSummary>,
    /// Every token the user can set, for Settings' token sections: its name, section, Advanced flag, and type.
    pub tokens: Vec<TokenInfo>,
    /// The overrides in effect on the connection's device: every theme's, the theme in use's own, and its palettes in
    /// use's colors, each with where it applies.
    pub customizations: Vec<CustomizationInfo>,
}

/// One line per pair a palette of `theme` falls short on, naming the palette (each once when light and dark share one).
fn contrast_warnings(theme: &crate::config::ResolvedTheme) -> Vec<String> {
    let palettes = match theme.light.id == theme.dark.id {
        true => vec![&theme.dark],
        false => vec![&theme.light, &theme.dark],
    };
    palettes
        .into_iter()
        .flat_map(|palette| {
            crate::config::check_contrast(palette).into_iter().map(move |s| {
                format!(
                    "{}: {} reads at {:.1}:1 (needs {}:1)",
                    palette.name, s.label, s.ratio, s.minimum
                )
            })
        })
        .collect()
}

/// `{"resolved": ...}` or `{"error": ...}`.
fn resolved<S: serde::Serializer>(
    value: &Result<crate::config::ResolvedTheme, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(1))?;
    match value {
        Ok(theme) => map.serialize_entry("resolved", theme)?,
        Err(error) => map.serialize_entry("error", error)?,
    }
    map.end()
}

/// Whether the daemon uses each integration while no file sets its `enabled` key: when it's installed, as the state
/// decided at start says. `null` for one a file turned off then: the daemon didn't look for it, so it's known once the
/// daemon restarts.
fn integration_defaults(integrations: &crate::integrations::Integrations) -> BTreeMap<Id, Value> {
    use crate::integrations::{Integration, IntegrationState, OffReason};
    Integration::ALL
        .iter()
        .map(|&integration| {
            let used = match integrations.get(integration) {
                IntegrationState::Used(_) => json!(true),
                IntegrationState::Off(OffReason::NotInstalled) | IntegrationState::Unavailable(_) => json!(false),
                IntegrationState::Off(OffReason::Disabled) => Value::Null,
            };
            ((Scope::Host, integration.enabled_key()), used)
        })
        .collect()
}

/// The warning for each integration enabled but not installed, on its `enabled` key.
fn integration_warnings(integrations: &crate::integrations::Integrations) -> BTreeMap<Id, String> {
    use crate::integrations::{Integration, IntegrationState};
    Integration::ALL
        .iter()
        .filter_map(|&integration| {
            let key = integration.enabled_key();
            match integrations.get(integration) {
                IntegrationState::Unavailable(unavailable) => Some(((Scope::Host, key), unavailable.to_string())),
                IntegrationState::Off(_) | IntegrationState::Used(_) => None,
            }
        })
        .collect()
}

/// A client setting's value as the file writes it (`null`: unset), read per device section.
fn per_device(written: &Value) -> Option<PerDevice<Value>> {
    match written {
        Value::Null => None,
        // The file was parsed with this schema, so its value reads back.
        Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            serde_json::from_value(written.clone()).ok()
        }
    }
}

/// A client setting as `device` sees it: its value there (`None`: the default applies) and every section the file sets.
fn resolve_client(written: &Value, device: Device) -> (Option<Value>, Location) {
    let value = per_device(written);
    let sections = DeviceSection::ALL
        .iter()
        .filter_map(|section| {
            value
                .as_ref()
                .and_then(|value| value.get(*section))
                .map(|v| (*section, v.clone()))
        })
        .collect();
    let resolved = value.as_ref().and_then(|value| value.resolve(device));
    (
        resolved.map(|(value, _)| value.clone()),
        Location::Devices {
            sections,
            section: resolved.map(|(_, section)| section),
        },
    )
}

/// A file's values in its own shape.
fn file_value<T: Serialize>(file: &T) -> Value {
    serde_json::to_value(file).unwrap_or_else(|_| json!({}))
}

/// The global `config.toml`'s tables the apps show, in the file's shape.
fn project_value(project: Result<Resolved, crate::config::ConfigError>) -> Result<Value, String> {
    let project = project.map_err(|e| e.to_string())?;
    let defaults = crate::daemon::SessionDefaults::resolve(&project).map_err(|e| e.to_string())?;
    let sessions = project.sessions.map_err(|e| e.to_string())?;
    let mut sessions_value = file_value(&sessions);
    if let (Some(selection), Some(value)) = (
        &sessions.defaults.models,
        sessions_value.pointer_mut("/defaults/models"),
    ) {
        *value = models::shown(selection, defaults.choice);
    }
    let sandbox = project.sandbox.map_err(|e| e.to_string())?;
    let workers = project.workers.map_err(|e| e.to_string())?;
    let chats = project.chats.map_err(|e| e.to_string())?;
    let tools = project.tools.map_err(|e| e.to_string())?;
    let mut workflows = json!({ "branches": file_value(&project.branches.map_err(|e| e.to_string())?) });
    workflows["enabled"] = match project.workflows.map_err(|e| e.to_string())? {
        crate::config::Workflows::On { .. } => json!(true),
        crate::config::Workflows::Off { .. } => json!(false),
    };
    let mut sandbox_value = file_value(&sandbox);
    // An unset switch shows what sessions get: the profile's, or a preset's that opens it.
    let profile = sandbox.profile.unwrap_or_default();
    for (key, set, switch) in [
        (
            "allow_tcp_listening",
            sandbox.allow_tcp_listening,
            crate::launch::sandbox::Switch::TcpListening,
        ),
        (
            "allow_git_control_files",
            sandbox.allow_git_control_files,
            crate::launch::sandbox::Switch::GitControlFiles,
        ),
        (
            "allow_launching_apps",
            sandbox.allow_launching_apps,
            crate::launch::sandbox::Switch::LaunchingApps,
        ),
    ] {
        let value = set.unwrap_or_else(|| {
            match crate::launch::sandbox::switch_base(switch, profile, &sandbox.presets, |p| p) {
                crate::launch::sandbox::SwitchBase::Profile | crate::launch::sandbox::SwitchBase::Preset(_) => true,
                crate::launch::sandbox::SwitchBase::Closed => false,
            }
        });
        if let Some(map) = sandbox_value.as_object_mut() {
            map.insert(key.into(), json!(value));
        }
    }
    Ok(json!({
        "sandbox": sandbox_value,
        "workers": file_value(&workers),
        "chats": file_value(&chats),
        "tools": { "bash": { "timeout": tools.bash.timeout } },
        "workflows": workflows,
        "sessions": sessions_value,
        "models": {"profiles": defaults.profiles},
    }))
}

fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    catalog_key(key)
        .parts()
        .iter()
        .try_fold(value, |value, part| value.get(part))
}

#[derive(Debug, thiserror::Error)]
pub enum SetError {
    #[error("unknown setting {key:?} in {scope:?}")]
    Unknown { scope: Scope, key: String },
    #[error("{key}: expected {expected}")]
    WrongType { key: String, expected: &'static str },
    /// Models that can't be read, with why: more reviewers than reviews run, say.
    #[error("{key}: expected {expected}: {reason}")]
    WrongModels {
        key: String,
        expected: &'static str,
        reason: String,
    },
    #[error("{key} has no Local choice: a client setting is set per device section")]
    NoLocal { key: String },
    #[error("{key} is a client setting: say which device section to set")]
    NoSection { key: String },
    #[error("{key} isn't a client setting: it has no device sections")]
    NotPerDevice { key: String },
    #[error("{key} is changed one entry at a time, in the file that holds it")]
    PerEntry { key: String },
    #[error("{key} is set whole: it has no entries")]
    Whole { key: String },
    #[error(transparent)]
    Models(#[from] crate::config::tables::models::UnwritableChoice),
    #[error("no profile is named {name:?}")]
    UnknownProfile { name: String },
    #[error("Defaults uses {name:?}: choose other models there first")]
    ProfileInUse { name: String },
    #[error("{0}")]
    Customization(#[from] CustomizationError),
    #[error(transparent)]
    Edit(#[from] EditError),
    #[error(transparent)]
    Entry(#[from] crate::config::EntryError),
}

/// A validated change to a global file.
#[derive(Debug)]
pub struct Change {
    pub scope: Scope,
    /// The key as written in its file: a catalog entry's, or a customization's (built from its target and token).
    pub key: String,
    /// The new value; `None` returns it to the default (for a client setting, removes the section).
    pub value: Option<Value>,
    pub target: Target,
}

/// Where a change goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A host or project setting: the file of its pair.
    File(Placement),
    /// A client setting: one device section, set from a client on `device` (see [`PerDevice::with_section`]).
    Section { section: DeviceSection, device: Device },
}

/// How the apps say where a change goes: `local` for a host or project setting, `section` for a client one. The
/// device is the connection's own.
#[derive(Debug, Clone, Copy)]
pub struct Destination {
    pub local: Option<bool>,
    pub section: Option<DeviceSection>,
    pub device: Device,
}

/// Checks a change from the apps: the key exists in its scope and may change, the value has its type (`null` resets
/// it), and the destination fits the scope: `local` only for a host or project setting, a `section` always and only
/// for a client one.
pub fn validate(scope: Scope, key: &str, value: &Value, destination: Destination) -> Result<Change, SetError> {
    if let (Scope::Client, Some(customization)) = (scope, customization::Customization::of_key(key)) {
        return customization::validate(customization?, value, destination);
    }
    let entry = catalog_entry(scope, key).ok_or_else(|| SetError::Unknown {
        scope,
        key: key.to_string(),
    })?;
    let value = match (value, entry.value_type.shape()) {
        (Value::Null, _) => None,
        // A whole value would put both files' entries in one: each entry is changed in its own file.
        (Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_), Some(_)) => {
            return Err(SetError::PerEntry { key: entry.key.into() });
        }
        (Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_), None) => {
            Some(check_type(entry, value)?)
        }
    };
    let target = match (scope, destination.local, destination.section) {
        // Cleared, a per-entry setting leaves both files.
        (Scope::Host | Scope::Project, None, None) if entry.value_type.shape().is_some() => {
            Target::File(Placement::Move(Sharing::Shared))
        }
        (Scope::Host | Scope::Project, _, Some(_)) => return Err(SetError::NotPerDevice { key: entry.key.into() }),
        (Scope::Host | Scope::Project, None, None) => Target::File(Placement::Current),
        (Scope::Host | Scope::Project, Some(true), None) => Target::File(Placement::Move(Sharing::Local)),
        (Scope::Host | Scope::Project, Some(false), None) => Target::File(Placement::Move(Sharing::Shared)),
        (Scope::Client, Some(_), _) => return Err(SetError::NoLocal { key: entry.key.into() }),
        (Scope::Client, None, None) => return Err(SetError::NoSection { key: entry.key.into() }),
        (Scope::Client, None, Some(section)) => Target::Section {
            section,
            device: destination.device,
        },
    };
    Ok(Change {
        scope,
        key: entry.key.into(),
        value,
        target,
    })
}

/// A catalog key as a key path: a TOML dotted key (a token's key is quoted).
fn catalog_key(key: &str) -> crate::config::KeyPath {
    crate::config::KeyPath::parse(key).expect("catalog keys are TOML keys")
}

/// The value has the entry's type, so the apps' controls and the file agree; it's returned in the file's form (the
/// session's widgets as the file writes them: a widget with no option set by its name).
fn check_type(entry: &CatalogEntry, value: &Value) -> Result<Value, SetError> {
    let (ok, expected) = match entry.value_type {
        Bool => (value.is_boolean(), "true or false"),
        Text => (value.is_string(), "a string"),
        ValueType::TextList { .. } => (
            value.as_array().is_some_and(|items| items.iter().all(Value::is_string)),
            "a list of strings",
        ),
        // The range the apps' stepper keeps to; the file's own check may be narrower (a zone's warning below its
        // danger).
        ValueType::Integer { min, max, .. } => (
            value.as_i64().is_some_and(|n| (min..=max).contains(&n)),
            "a whole number in its range",
        ),
        ValueType::IntegerOrWord { min, max, word, .. } => (
            value.as_str() == Some(word.name) || value.as_i64().is_some_and(|n| (min..=max).contains(&n)),
            "a whole number in its range, or its word",
        ),
        ValueType::Duration { never: false } => (
            value
                .as_str()
                .is_some_and(|text| text.parse::<crate::config::ConfigDuration>().is_ok()),
            "a duration like \"10s\"",
        ),
        ValueType::Duration { never: true } => (
            value
                .as_str()
                .is_some_and(|text| text.parse::<crate::config::Timeout>().is_ok()),
            "a duration like \"10s\", or \"never\"",
        ),
        ValueType::Choice { options } => (
            value
                .as_str()
                .is_some_and(|choice| options.iter().any(|o| o.name == choice)),
            "one of the listed choices",
        ),
        // Changed one entry at a time (`entries::check`); `validate` refuses a whole value first.
        ValueType::ChoiceList { .. } | ValueType::Map { .. } | ValueType::ModelProfiles | ValueType::Flags { .. } => {
            return Err(SetError::PerEntry { key: entry.key.into() });
        }
        ValueType::Models => return models::written(value),
        ValueType::CommandLine => return command_line::written(entry.key, value),
        // A customization isn't a catalog entry: `customization::validate` checks its value.
        ValueType::Token { .. } => return Err(SetError::Whole { key: entry.key.into() }),
        ValueType::TextPairs { .. } => (
            value.as_array().is_some_and(|pairs| {
                pairs.iter().all(|pair| {
                    pair.as_array().is_some_and(|pair| {
                        pair.len() == 2
                            && pair
                                .iter()
                                .all(|text| text.as_str().is_some_and(|text| !text.trim().is_empty()))
                    })
                })
            }),
            "a list of pairs of text",
        ),
        ValueType::SessionWidgets { .. } => {
            return <crate::config::SessionWidgets as serde::Deserialize>::deserialize(value)
                .map(|widgets| file_value(&widgets))
                .map_err(|_| SetError::WrongType {
                    key: entry.key.into(),
                    expected: "a list of widgets, each its name or a table with its name and options, each once",
                });
        }
    };
    match ok {
        true => Ok(value.clone()),
        false => Err(SetError::WrongType {
            key: entry.key.into(),
            expected,
        }),
    }
}

/// Writes a change to its global file. A client setting's section change rewrites the setting's whole value from the
/// file's current one.
pub fn write(paths: &Paths, change: &Change) -> Result<(), SetError> {
    let key = catalog_key(&change.key);
    match change.target {
        Target::File(placement) => {
            if let (models::MODELS, Some(value)) = (change.key.as_str(), &change.value) {
                models::check_models(paths, value)?;
            }
            let edit = KeyChange {
                key,
                value: change.value.clone(),
            };
            crate::config::set_global(paths, change.scope, &edit, placement)?;
        }
        Target::Section { section, device } => {
            let file = crate::config::client(paths).map_err(EditError::from)?;
            let current = lookup(&file_value(&file), &change.key).and_then(per_device);
            let value =
                PerDevice::with_section(current, section, change.value.clone(), device).map(|value| file_value(&value));
            crate::config::set_global(paths, Scope::Client, &KeyChange { key, value }, Placement::Current)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn paths(dir: &Path) -> Paths {
        Paths {
            home: dir.to_path_buf(),
            global: dir.join("piton"),
        }
    }

    fn info<'a>(list: &'a [SettingInfo], scope: Scope, key: &str) -> &'a SettingInfo {
        list.iter().find(|s| s.scope == scope && s.key == key).unwrap()
    }

    /// A host or project setting's file destination: `local` as the apps send it.
    fn file(local: Option<bool>) -> Destination {
        Destination {
            local,
            section: None,
            device: Device::Mac,
        }
    }

    /// A client setting's section, from a client on `device`.
    fn section(section: DeviceSection, device: Device) -> Destination {
        Destination {
            local: None,
            section: Some(section),
            device,
        }
    }

    fn placement(setting: &SettingInfo) -> Option<Sharing> {
        match &setting.location {
            Location::File { placement } => *placement,
            Location::Devices { .. } => panic!("{} is a client setting", setting.key),
            Location::Entries { .. } => panic!("{} is set per entry", setting.key),
        }
    }

    /// Every integration off: no warnings.
    fn no_tools() -> crate::integrations::Integrations {
        use crate::integrations::{IntegrationState, OffReason};
        crate::integrations::Integrations {
            mise: IntegrationState::Off(OffReason::Disabled),
            fnox: IntegrationState::Off(OffReason::Disabled),
            fnox_daemon: Default::default(),
            tailscale: IntegrationState::Off(OffReason::Disabled),
        }
    }

    /// An integration enabled but not installed shows its warning on its `enabled` key, and nowhere else.
    #[test]
    fn unavailable_integrations_are_warned_about() {
        use crate::integrations::{Integration, IntegrationState, Unavailable};
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let mut integrations = no_tools();
        integrations.tailscale = IntegrationState::Unavailable(Unavailable {
            integration: Integration::Tailscale,
            program: "tailscale".into(),
        });
        let list = Snapshot::new(&paths, &integrations).info(Device::Mac);
        let warning = info(&list, Scope::Host, "integrations.tailscale.enabled")
            .warning
            .clone()
            .unwrap();
        assert!(warning.contains("[integrations.tailscale] enabled = true"), "{warning}");
        assert_eq!(list.iter().filter(|s| s.warning.is_some()).count(), 1);
    }

    /// Push is off until turned on, and turned on with no address it says what's missing.
    #[test]
    fn push_says_when_it_needs_a_relay() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let shown = |text: &str| {
            std::fs::write(paths.global.join("config.host.toml"), text).unwrap();
            let list = Snapshot::new(&paths, &no_tools()).info(Device::Iphone);
            let setting = info(&list, Scope::Host, PUSH_ENABLED);
            (setting.value.clone(), setting.warning.is_some())
        };
        assert_eq!(shown(""), (json!(false), false));
        assert_eq!(
            shown("[notifications.push]\nrelay = \"https://r.example\"\n"),
            (json!(false), false)
        );
        assert_eq!(shown("[notifications.push]\nenabled = true\n"), (json!(true), true));
        let both = "[notifications.push]\nenabled = true\nrelay = \"https://r.example\"\n";
        assert_eq!(shown(both), (json!(true), false));
    }

    /// An integration no file sets shows whether the daemon uses it, and a change waits for a restart only when it
    /// changes that.
    #[test]
    fn unset_integrations_show_whether_they_are_used() {
        use crate::integrations::{IntegrationState, OffReason, Program};
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let file = paths.global.join("config.host.toml");
        let shown = |snapshot: &Snapshot| {
            let list = snapshot.info(Device::Mac);
            let setting = info(&list, Scope::Host, "integrations.mise.enabled");
            (setting.value.clone(), setting.applies, placement(setting))
        };
        let restart = |pending| AppliesInfo::Restart { pending };
        let with_mise = |mise| crate::integrations::Integrations { mise, ..no_tools() };

        let installed = with_mise(IntegrationState::Used(Program {
            program: "/bin/mise".into(),
            args: vec![],
        }));
        let mut snapshot = Snapshot::new(&paths, &installed);
        assert_eq!(shown(&snapshot), (json!(true), restart(false), None));
        std::fs::write(&file, "[integrations.mise]\nenabled = true\n").unwrap();
        snapshot.reload(&paths);
        let already_used = (json!(true), restart(false), Some(Sharing::Shared));
        assert_eq!(shown(&snapshot), already_used);
        std::fs::write(&file, "[integrations.mise]\nenabled = false\n").unwrap();
        snapshot.reload(&paths);
        let turned_off = (json!(false), restart(true), Some(Sharing::Shared));
        assert_eq!(shown(&snapshot), turned_off);

        // Off in the file when the daemon started, then reset: whether it's installed is known after a restart.
        let mut snapshot = Snapshot::new(&paths, &with_mise(IntegrationState::Off(OffReason::Disabled)));
        std::fs::remove_file(&file).unwrap();
        snapshot.reload(&paths);
        assert_eq!(shown(&snapshot), (Value::Null, restart(true), None));

        let missing = with_mise(IntegrationState::Off(OffReason::NotInstalled));
        let snapshot = Snapshot::new(&paths, &missing);
        assert_eq!(shown(&snapshot), (json!(false), restart(false), None));
    }

    /// The catalog is listed as Settings shows it: sections in order, and each section's subsections together, so a
    /// subsection never comes back after another one started. Every title is set, and keys are unique.
    #[test]
    fn the_catalog_is_in_settings_order() {
        let mut seen: Vec<(Section, &str)> = Vec::new();
        for entry in CATALOG {
            assert!(!entry.title.is_empty(), "{} has no title", entry.key);
            let place = (entry.place.section, entry.place.subsection);
            match seen.last() {
                Some(last) if *last == place => {}
                Some(last) => {
                    assert!(
                        last.0 <= place.0,
                        "{} is in {:?} after {:?}",
                        entry.key,
                        place.0,
                        last.0
                    );
                    assert!(
                        !seen.contains(&place),
                        "{}: {:?} comes back after {:?}",
                        entry.key,
                        place,
                        last
                    );
                    seen.push(place);
                }
                None => seen.push(place),
            }
        }
        let mut keys: Vec<_> = CATALOG.iter().map(|entry| (entry.scope, entry.key)).collect();
        keys.sort();
        let count = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), count, "a key is listed twice");
        let listed: Vec<_> = sections(crate::config::Device::Mac)
            .iter()
            .map(|info| info.section)
            .collect();
        assert_eq!(listed, Section::ALL);
        // The iPhone lists every section but Keyboard; the iPad all of them.
        let iphone: Vec<_> = sections(crate::config::Device::Iphone)
            .iter()
            .map(|info| info.section)
            .collect();
        assert_eq!(
            iphone,
            Section::ALL
                .iter()
                .copied()
                .filter(|&section| section != Section::Keyboard)
                .collect::<Vec<_>>()
        );
        assert_eq!(sections(crate::config::Device::Ipad).len(), Section::ALL.len());
    }

    /// Each list's merge rule is how the files combine it: with a different item in each file of the pair, a whole
    /// list shows only the local one, a per-entry list both. (Maps and presets are per entry by type.)
    #[test]
    fn list_merge_rules_match_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        for entry in CATALOG {
            let ValueType::TextList { merge } = entry.value_type else {
                continue;
            };
            let pair = paths.global_files(entry.scope);
            let local = pair.local.clone().unwrap();
            let item = |name: &str| match entry.key {
                "workers.clone.skipped_paths" | "sessions.flag_order" => name.to_string(),
                _ => format!("~/{name}"),
            };
            // `a.b.c = ["x"]` as a dotted key at the top of the file.
            let line = |name: &str| format!("{} = [\"{}\"]\n", catalog_key(entry.key), item(name));
            std::fs::write(&pair.shared, line("shared")).unwrap();
            std::fs::write(&local, line("local")).unwrap();
            let shown = info(
                &Snapshot::new(&paths, &no_tools()).info(Device::Mac),
                entry.scope,
                entry.key,
            )
            .value
            .clone();
            let expected = match merge {
                Merge::Whole | Merge::Ordered => json!([item("local")]),
                Merge::PerEntry => json!([item("shared"), item("local")]),
            };
            assert_eq!(shown, expected, "{}", entry.key);
            let _ = std::fs::remove_file(&pair.shared);
            let _ = std::fs::remove_file(&local);
        }
    }

    #[test]
    fn every_catalog_key_is_a_key_of_its_file() {
        // Writing each key to an empty file of its scope must parse: the catalog can't name a key the schema lacks.
        // And the list shows what the file sets: every file it reads reaches the apps.
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let defaults = DaemonConfig::defaults(paths.clone());
        for entry in CATALOG {
            // Not the default, so reading it back proves the file's value reached the list.
            let default = (entry.default)(&defaults);
            let sample = match entry.value_type {
                ValueType::ChoiceList { choices } => json!([choices[0].choice.name]),
                ValueType::TextPairs { placeholders } => json!([placeholders]),
                ValueType::SessionWidgets { widgets } => {
                    json!([{ "name": widgets[0].choice.name, "extended": true }, widgets[1].choice.name])
                }
                ValueType::Token { .. } => panic!("{}: a customization isn't a catalog entry", entry.key),
                // The apps' form, read back as it was sent.
                ValueType::Models => {
                    json!({ "kind": "own", "choice": { "model": "p/a", "thinking": "high", "reviewers": [{ "kind": "follow" }] } })
                }
                ValueType::ModelProfiles => {
                    json!({ "work": { "model": "p/a", "reviewers": [{ "kind": "fixed", "model": "p/b", "thinking": "low" }] } })
                }
                ValueType::Flags { colors, .. } => json!({ "on_hold": { "name": "On Hold", "color": colors[0].name } }),
                // The opposite of what no file shows (an unset sandbox switch shows the profile's value).
                Bool => {
                    let _ = std::fs::remove_file(&paths.global_files(entry.scope).shared);
                    let unset = info(
                        &Snapshot::new(&paths, &no_tools()).info(Device::Mac),
                        entry.scope,
                        entry.key,
                    )
                    .value
                    .clone();
                    json!(unset != json!(true))
                }
                // An address, as its file checks.
                Text if entry.key == PUSH_RELAY => json!("https://relay.example.com"),
                Text => json!("/x"),
                ValueType::CommandLine => json!("/x --name 'two words'"),
                // `workers.clone.skipped_paths` takes relative paths.
                ValueType::TextList { .. }
                    if matches!(entry.key, "workers.clone.skipped_paths" | "sessions.flag_order") =>
                {
                    json!(["x"])
                }
                ValueType::TextList { .. } => json!(["~/x"]),
                // Keys by table: a host, a Mach service, or a path.
                ValueType::Map { values, .. } if entry.key == "sandbox.network.connections" => {
                    json!({ "github.com:22": values[0].name })
                }
                ValueType::Map { values, .. } if entry.key == "sandbox.macos.services" => {
                    json!({ "com.example.agent": values[0].name })
                }
                ValueType::Map { values, .. } => json!({ "~/x": values[0].name }),
                // In its range: the file's check refuses the others.
                // In its range, not the default: one past the default (a zone's danger stays above its warning), or
                // the range's start when there's no default.
                ValueType::Integer { min, max, .. } => json!(default.as_i64().map_or(min, |d| (d + 1).min(max))),
                // Its word is the default: a number.
                ValueType::IntegerOrWord { start, .. } => json!(start),
                // Not the default of any duration key.
                ValueType::Duration { .. } => json!("42s"),
                ValueType::Choice { options } => {
                    json!(
                        options
                            .iter()
                            .map(|option| option.name)
                            .find(|name| json!(name) != default)
                            .unwrap_or(options[0].name)
                    )
                }
            };
            let _ = std::fs::remove_file(&paths.global_files(entry.scope).shared);
            // A per-entry value is written one entry at a time.
            if let Some(shape) = entry.value_type.shape() {
                let items: Vec<(String, Value)> = match shape {
                    crate::config::EntryShape::Map => sample
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                    crate::config::EntryShape::List => sample
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| (v.as_str().unwrap().to_string(), v.clone()))
                        .collect(),
                };
                for (name, value) in items {
                    let edit = validate_entry(EntryRequest {
                        scope: entry.scope,
                        key: entry.key.into(),
                        entry: name,
                        file: Sharing::Shared,
                        change: entries::EntryChangeRequest::Set { value },
                    })
                    .unwrap_or_else(|e| panic!("{}: {e}", entry.key));
                    write_entry(&paths, &edit).unwrap_or_else(|e| panic!("{}: {e}", entry.key));
                }
                let snapshot = Snapshot::new(&paths, &no_tools());
                assert_eq!(snapshot.error, None, "{}", entry.key);
                assert_eq!(
                    info(&snapshot.info(Device::Mac), entry.scope, entry.key).value,
                    sample,
                    "{}",
                    entry.key
                );
                continue;
            }
            let written = check_type(entry, &sample).unwrap_or_else(|e| panic!("{}: {e}", entry.key));
            let target = match entry.scope {
                Scope::Host | Scope::Project => Target::File(Placement::Current),
                Scope::Client => Target::Section {
                    section: DeviceSection::Default,
                    device: Device::Mac,
                },
            };
            let change = Change {
                scope: entry.scope,
                key: entry.key.into(),
                value: Some(written),
                target,
            };
            write(&paths, &change).unwrap_or_else(|e| panic!("{}: {e}", entry.key));
            let snapshot = Snapshot::new(&paths, &no_tools());
            assert_eq!(snapshot.error, None, "{}", entry.key);
            assert_eq!(
                info(&snapshot.info(Device::Mac), entry.scope, entry.key).value,
                sample,
                "{}",
                entry.key
            );
        }
    }

    /// An unset `[chats]` key shows what a chat runs with.
    #[test]
    fn unset_chat_settings_show_what_a_chat_runs_with() {
        use crate::{chat, config::tables::chats::ChatsTable};
        let dir = tempfile::tempdir().unwrap();
        let list = Snapshot::new(&paths(dir.path()), &no_tools()).info(Device::Mac);
        let value = |key: &str| info(&list, Scope::Project, key).value.clone();
        let table = ChatsTable::default();
        let project = chat::tests::project(1, "/p/app");
        for (subject, name) in [
            (chat::ChatSubject::App, "assistant"),
            (chat::ChatSubject::Project { project }, "project"),
        ] {
            let chat::Settings::Rotating(runs) = subject.settings(&table) else {
                panic!("{name} rotates")
            };
            let value = |key: &str| value(&format!("chats.{name}.{key}"));
            assert_eq!(
                value("idle_gap"),
                json!(crate::config::ConfigDuration::from_millis(
                    runs.idle_gap.as_millis().try_into().unwrap()
                ))
            );
            assert_eq!(runs.context_budget, chat::Budget::Window);
            assert_eq!(value("context_budget"), json!("window"));
            assert_eq!(value("carry_over.exchanges"), json!(runs.carry_over.exchanges));
            assert_eq!(
                value("carry_over.message_length"),
                json!(runs.carry_over.message_length)
            );
            assert_eq!(value("timestamps"), json!(runs.timestamps));
            let chat::HistorySearch::On { results, result_length } = runs.history_search else {
                panic!("{name} searches")
            };
            assert_eq!(value("history_search.enabled"), json!(true));
            assert_eq!(value("history_search.results"), json!(results));
            assert_eq!(value("history_search.result_length"), json!(result_length));
            assert_eq!(value("memory.budget"), json!(runs.memory.budget));
            assert_eq!(value("memory.write_mode"), json!(runs.memory.write_mode));
        }
        // Every kind of chat has the same memory defaults.
        let thread = chat::ChatSubject::thread_settings(&table);
        let parent = thread.memory();
        assert_eq!(value("chats.workstream.timestamps"), json!(true));
        assert_eq!(value("chats.workstream.memory.budget"), json!(parent.budget));
        assert_eq!(value("chats.workstream.memory.write_mode"), json!(parent.write_mode));
    }

    /// The context budget takes its word or a number in its range, and nothing else.
    #[test]
    fn the_context_budget_is_a_number_or_window() {
        let set = |value: Value| validate(Scope::Project, "chats.assistant.context_budget", &value, file(None));
        for value in [json!("window"), json!(10_000), json!(1_000_000)] {
            assert_eq!(set(value.clone()).unwrap().value, Some(value));
        }
        for value in [json!("huge"), json!(0), json!(9_999), json!(1_000_001), json!(true)] {
            assert!(matches!(set(value.clone()), Err(SetError::WrongType { .. })), "{value}");
        }
    }

    /// Every write mode the file takes is a choice, by the name the file writes.
    #[test]
    fn write_modes_are_choices() {
        use crate::config::tables::chats::WriteMode;
        let modes = [
            WriteMode::Autonomous,
            WriteMode::SaveExplicit,
            WriteMode::AlwaysAsk,
            WriteMode::Manual,
        ];
        let names: Vec<_> = WriteMode::CHOICES.iter().map(|choice| json!(choice.name)).collect();
        assert_eq!(names, modes.map(|mode| json!(mode)));
    }

    /// A map's entries are listed per file, local before shared for the same key, which is overridden. Each change
    /// writes one entry of one file; a whole value is refused, a value outside the list or a key the file refuses is
    /// refused leaving the files as they were, and `null` clears both files.
    #[test]
    fn map_entries_keep_their_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let shared = paths.global.join("config.toml");
        let local = paths.global.join("config.local.toml");
        std::fs::write(
            &shared,
            "[sandbox.filesystem]\n\"~/a\" = \"read\"\n\"~/b\" = \"write\"\n",
        )
        .unwrap();
        std::fs::write(&local, "[sandbox.filesystem]\n\"~/a\" = \"write\"\n").unwrap();
        let listed = || {
            let setting = info(
                &Snapshot::new(&paths, &no_tools()).info(Device::Mac),
                Scope::Project,
                "sandbox.filesystem",
            )
            .clone();
            match setting.location {
                Location::Entries { entries } => (setting.value, entries),
                Location::File { .. } | Location::Devices { .. } => panic!("a map is per entry"),
            }
        };
        let (value, entries) = listed();
        assert_eq!(value, json!({ "~/a": "write", "~/b": "write" }));
        let rows: Vec<_> = entries
            .iter()
            .map(|e| (e.entry.as_str(), e.value.clone(), e.placement, e.overridden.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                ("~/a", json!("write"), Sharing::Local, Overridden::No),
                ("~/a", json!("read"), Sharing::Shared, Overridden::Whole),
                ("~/b", json!("write"), Sharing::Shared, Overridden::No),
            ]
        );

        let change = |entry: &str, file, change| -> Result<(), SetError> {
            let edit = validate_entry(EntryRequest {
                scope: Scope::Project,
                key: "sandbox.filesystem".into(),
                entry: entry.into(),
                file,
                change,
            })?;
            write_entry(&paths, &edit)
        };
        let shared_before = std::fs::read_to_string(&shared).unwrap();
        change("~/a", Sharing::Local, entries::EntryChangeRequest::Remove).unwrap();
        assert_eq!(
            std::fs::read_to_string(&shared).unwrap(),
            shared_before,
            "the shared file is left alone"
        );
        assert_eq!(
            listed().0,
            json!({ "~/a": "read", "~/b": "write" }),
            "the shared entry is back in effect"
        );

        change("~/b", Sharing::Shared, entries::EntryChangeRequest::Move).unwrap();
        assert!(!std::fs::read_to_string(&shared).unwrap().contains("~/b"));
        assert!(std::fs::read_to_string(&local).unwrap().contains("\"~/b\" = \"write\""));

        assert!(matches!(
            change(
                "~/x",
                Sharing::Shared,
                entries::EntryChangeRequest::Set { value: json!("allow") }
            ),
            Err(SetError::WrongType { .. })
        ));
        let before = listed();
        assert!(
            change(
                "relative",
                Sharing::Shared,
                entries::EntryChangeRequest::Set { value: json!("write") }
            )
            .is_err(),
            "the file's own check"
        );
        assert_eq!(listed(), before, "left as it was");

        assert!(matches!(
            validate(
                Scope::Project,
                "sandbox.filesystem",
                &json!({ "~/x": "read" }),
                file(None)
            ),
            Err(SetError::PerEntry { .. })
        ));
        let clear = validate(Scope::Project, "sandbox.filesystem", &Value::Null, file(None)).unwrap();
        write(&paths, &clear).unwrap();
        let (value, entries) = listed();
        assert_eq!(value, json!({}));
        assert!(entries.is_empty(), "both files cleared");
    }

    #[test]
    fn changes_are_typed_and_reported_with_their_placement() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        std::fs::write(
            paths.global.join("config.host.toml"),
            "[projects]\nfolders = [\"~/a\"]\n",
        )
        .unwrap();
        let mut snapshot = Snapshot::new(&paths, &no_tools());

        assert!(matches!(
            validate(Scope::Host, "nope", &json!(1), file(None)),
            Err(SetError::Unknown { .. })
        ));
        assert!(matches!(
            validate(Scope::Client, "projects.folders", &json!([]), file(None)),
            Err(SetError::Unknown { .. })
        ));
        assert!(matches!(
            validate(Scope::Host, "development.socket", &json!("/s"), file(None)),
            Err(SetError::Unknown { .. })
        ));
        assert!(matches!(
            validate(Scope::Host, "projects.folders", &json!("~/a"), file(None)),
            Err(SetError::WrongType { .. })
        ));
        assert!(matches!(
            validate(Scope::Host, "logging.default_level", &json!("loud"), file(None)),
            Err(SetError::WrongType { .. })
        ));
        // Durations are text in their grammar; only the question's timeout may be `never`.
        for (key, value) in [
            ("pi.stop.kill_after", json!(10000)),
            ("pi.stop.kill_after", json!("10")),
            ("pi.stop.kill_after", json!("never")),
            ("pi.stop.kill_after", json!("0s")),
            ("approvals.timeout", json!("1m30s")),
        ] {
            assert!(
                matches!(
                    validate(Scope::Host, key, &value, file(None)),
                    Err(SetError::WrongType { .. })
                ),
                "{key} = {value}"
            );
        }
        assert!(validate(Scope::Host, "approvals.timeout", &json!("never"), file(None)).is_ok());
        // A client setting is set per device section: no Local, and a section is required; only it takes one.
        let font = "appearance.theme";
        assert!(matches!(
            validate(Scope::Client, font, &json!("Inter"), file(Some(true))),
            Err(SetError::NoLocal { .. })
        ));
        assert!(matches!(
            validate(Scope::Client, font, &json!("Inter"), file(None)),
            Err(SetError::NoSection { .. })
        ));
        assert!(matches!(
            validate(
                Scope::Host,
                "projects.folders",
                &json!([]),
                section(DeviceSection::Mac, Device::Mac)
            ),
            Err(SetError::NotPerDevice { .. })
        ));

        write(
            &paths,
            &validate(Scope::Host, "projects.folders", &json!(["~/b"]), file(Some(true))).unwrap(),
        )
        .unwrap();
        write(
            &paths,
            &validate(Scope::Host, "integrations.tailscale.port", &json!(9000), file(None)).unwrap(),
        )
        .unwrap();
        write(
            &paths,
            &validate(Scope::Host, "daemon.keep_awake", &json!(false), file(None)).unwrap(),
        )
        .unwrap();
        write(
            &paths,
            &validate(Scope::Host, "approvals.timeout", &json!("10m"), file(None)).unwrap(),
        )
        .unwrap();
        snapshot.reload(&paths);
        assert_eq!(snapshot.error, None);

        let list = snapshot.info(Device::Mac);
        let roots = info(&list, Scope::Host, "projects.folders");
        assert_eq!(roots.value, json!(["~/b"]));
        assert_eq!(placement(roots), Some(Sharing::Local));
        assert_eq!(
            info(&list, Scope::Client, font).location,
            Location::Devices {
                sections: BTreeMap::new(),
                section: None
            }
        );
        assert_eq!(
            info(&list, Scope::Host, "integrations.tailscale.port").applies,
            AppliesInfo::Restart { pending: true }
        );
        assert_eq!(
            info(&list, Scope::Host, "integrations.tailscale.retry").applies,
            AppliesInfo::Restart { pending: false }
        );
        assert_eq!(info(&list, Scope::Host, "daemon.keep_awake").value, json!(false));
        assert_eq!(
            info(&list, Scope::Host, "integrations.tailscale.enabled").value,
            json!(null)
        );
        assert_eq!(info(&list, Scope::Host, "approvals.timeout").value, json!("10m"));
        assert_eq!(info(&list, Scope::Host, "pi.stop.kill_after").value, json!("3s"));

        // A value the schema refuses never reaches the file.
        let before = std::fs::read_to_string(paths.global.join("config.host.toml")).unwrap();
        assert!(
            before.contains("port = 9000")
                && before.contains("keep_awake = false")
                && before.contains("timeout = \"10m\""),
            "{before}"
        );
        // A port outside its range is refused before the file is touched.
        assert!(matches!(
            validate(Scope::Host, "integrations.tailscale.port", &json!(70000), file(None)),
            Err(SetError::WrongType { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(paths.global.join("config.host.toml")).unwrap(),
            before
        );

        // A broken hand edit keeps that file's last good values and says why; the other files still update.
        std::fs::write(paths.global.join("config.host.local.toml"), "[projects]\nfolders = [\n").unwrap();
        std::fs::write(
            paths.global.join("config.client.toml"),
            "[appearance]\ntheme = \"neon\"\n",
        )
        .unwrap();
        snapshot.reload(&paths);
        assert!(snapshot.error.is_some());
        let list = snapshot.info(Device::Mac);
        assert_eq!(info(&list, Scope::Host, "projects.folders").value, json!(["~/b"]));
        assert_eq!(info(&list, Scope::Client, font).value, json!("neon"));
    }

    /// One client file, seen from each device: the value in effect, every section, and the one that applies. A section
    /// set from a device is in effect there: the narrower sections that would hide it go, other devices' stay. Written
    /// inline, on the setting's line.
    #[test]
    fn client_settings_are_per_device() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let path = paths.global.join("config.client.toml");
        std::fs::write(
            &path,
            "# look\n[appearance]\nmode = \"dark\" # always\ntheme = { default = \"D\", mobile = \"M\", ipad = \"P\" }\n",
        )
        .unwrap();
        let key = "appearance.theme";
        let seen = |device| {
            let snapshot = Snapshot::new(&paths, &no_tools());
            assert_eq!(snapshot.error, None);
            let setting = info(&snapshot.info(device), Scope::Client, key).clone();
            match setting.location {
                Location::Devices { sections, section } => (setting.value, sections, section),
                Location::File { .. } | Location::Entries { .. } => panic!("a client setting"),
            }
        };
        let (value, sections, in_effect) = seen(Device::Mac);
        assert_eq!((value, in_effect), (json!("D"), Some(DeviceSection::Default)));
        assert_eq!(
            sections,
            BTreeMap::from([
                (DeviceSection::Default, json!("D")),
                (DeviceSection::Mobile, json!("M")),
                (DeviceSection::Ipad, json!("P")),
            ])
        );
        assert_eq!(seen(Device::Iphone).2, Some(DeviceSection::Mobile));
        assert_eq!(
            (seen(Device::Ipad).0, seen(Device::Ipad).2),
            (json!("P"), Some(DeviceSection::Ipad))
        );

        let set = |value: Value, to: DeviceSection, device| {
            write(
                &paths,
                &validate(Scope::Client, key, &value, section(to, device)).unwrap(),
            )
            .unwrap();
        };
        // From the iPad, every device: `ipad` and `mobile` go, so the iPad sees `default`.
        set(json!("E"), DeviceSection::Default, Device::Ipad);
        assert_eq!(
            (seen(Device::Ipad).0, seen(Device::Ipad).2),
            (json!("E"), Some(DeviceSection::Default))
        );
        // From the Mac, every Mac: the others keep `default`.
        set(json!("C"), DeviceSection::Mac, Device::Mac);
        assert_eq!(seen(Device::Mac).0, json!("C"));
        assert_eq!(seen(Device::Iphone).0, json!("E"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "# look\n[appearance]\nmode = \"dark\" # always\ntheme = { default = \"E\", mac = \"C\" }\n"
        );
        // Removing `mac` leaves only `default`: a plain value again. Removing that, nothing.
        set(Value::Null, DeviceSection::Mac, Device::Mac);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("theme = \"E\"\n"), "{text}");
        set(Value::Null, DeviceSection::Default, Device::Mac);
        assert_eq!(seen(Device::Mac), (Value::Null, BTreeMap::new(), None));
        // A section set from scratch is a table on the setting's line, not a `[table]`.
        set(json!("I"), DeviceSection::Iphone, Device::Iphone);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("theme = { iphone = \"I\" }\n"), "{text}");
        assert_eq!(seen(Device::Mac).0, Value::Null, "no section applies to the Mac");
    }

    /// The fonts are overrides of the font tokens for every theme: their keys are quoted, and setting one per device
    /// writes it under `[appearance.tokens]`. The theme the device draws with follows the file.
    #[test]
    fn fonts_are_token_overrides_and_the_theme_follows() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        write(
            &paths,
            &validate(
                Scope::Client,
                CODE_FONT,
                &json!("Berkeley Mono"),
                section(DeviceSection::Ipad, Device::Ipad),
            )
            .unwrap(),
        )
        .unwrap();
        let text = std::fs::read_to_string(paths.global.join("config.client.toml")).unwrap();
        assert!(
            text.contains("\"font.mono.family\" = { ipad = \"Berkeley Mono\" }"),
            "{text}"
        );
        let snapshot = Snapshot::new(&paths, &no_tools());
        assert_eq!(snapshot.error, None);
        assert_eq!(
            info(&snapshot.info(Device::Ipad), Scope::Client, CODE_FONT).value,
            json!("Berkeley Mono")
        );
        let family = |device| match snapshot.theme(device).resolved.unwrap().tokens["font.mono.family"].clone() {
            crate::config::theme_value::ValueWire::Families(families) => families,
            other @ (crate::config::theme_value::ValueWire::Number(_)
            | crate::config::theme_value::ValueWire::Weight(_)
            | crate::config::theme_value::ValueWire::Keyword(_)) => panic!("{other:?}"),
        };
        assert_eq!(family(Device::Ipad), ["Berkeley Mono"]);
        assert_eq!(family(Device::Mac), ["system-mono"]);

        // A theme file, chosen with its palette; one that doesn't exist reports why and lists the themes.
        std::fs::create_dir_all(crate::config::themes_dir(&paths)).unwrap();
        std::fs::write(
            crate::config::themes_dir(&paths).join("neon.toml"),
            "name = \"Neon\"\n[palettes.night]\nname = \"Night\"\nappearance = \"dark\"\ntokens = { \"color.accent.fg\" = \"#FF2BD6\" }\n",
        )
        .unwrap();
        for (key, value) in [("appearance.theme", json!("neon")), ("appearance.mode", json!("dark"))] {
            write(
                &paths,
                &validate(Scope::Client, key, &value, section(DeviceSection::Default, Device::Mac)).unwrap(),
            )
            .unwrap();
        }
        let snapshot = Snapshot::new(&paths, &no_tools());
        let theme = snapshot.theme(Device::Mac);
        let resolved = theme.resolved.unwrap();
        assert_eq!((resolved.theme.as_str(), resolved.dark.id.as_str()), ("neon", "night"));
        assert_eq!(resolved.dark.colors["color.accent.fg"], "#FF2BD6");
        assert_eq!(theme.themes.len(), 2);
        write(
            &paths,
            &validate(
                Scope::Client,
                "appearance.theme",
                &json!("gone"),
                section(DeviceSection::Default, Device::Mac),
            )
            .unwrap(),
        )
        .unwrap();
        let theme = Snapshot::new(&paths, &no_tools()).theme(Device::Mac);
        assert!(theme.resolved.unwrap_err().contains("gone"));
    }

    /// The corner style and each style's sizes are written under `[appearance.tokens]` and change the theme the device
    /// draws with: a style's size applies while corners are in that style. A style the token doesn't take, and the sizes
    /// that follow the style, are refused before anything is written.
    #[test]
    fn the_corner_style_is_set_from_the_apps() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let every = section(DeviceSection::Default, Device::Mac);
        write(
            &paths,
            &validate(Scope::Client, CORNER_STYLE, &json!("round"), every).unwrap(),
        )
        .unwrap();
        write(
            &paths,
            &validate(Scope::Client, CORNER_CHAMFER_L, &json!(12), every).unwrap(),
        )
        .unwrap();
        let text = std::fs::read_to_string(paths.global.join("config.client.toml")).unwrap();
        assert!(text.contains("\"shape.corner\" = \"round\""), "{text}");
        let number = |n: f64| crate::config::theme_value::ValueWire::Number(n);
        let theme = Snapshot::new(&paths, &no_tools()).theme(Device::Mac).resolved.unwrap();
        assert_eq!(
            theme.tokens["shape.corner"],
            crate::config::theme_value::ValueWire::Keyword("round")
        );
        assert_eq!(theme.tokens["corner.chamfer.l"], number(12.0));
        assert_eq!(theme.tokens["corner.l"], number(5.0), "round: the chamfer's size waits");
        write(
            &paths,
            &validate(Scope::Client, CORNER_STYLE, &json!("chamfer"), every).unwrap(),
        )
        .unwrap();
        let theme = Snapshot::new(&paths, &no_tools()).theme(Device::Mac).resolved.unwrap();
        assert_eq!(theme.tokens["corner.l"], number(12.0));
        // A size that follows the style can't be set: it's a token, so the refusal says why.
        let refused = validate(Scope::Client, "appearance.tokens.\"corner.l\"", &json!(3), every).unwrap_err();
        assert!(refused.to_string().contains("follows shape.corner"), "{refused}");
        assert!(matches!(
            validate(Scope::Client, CORNER_STYLE, &json!("rund"), every),
            Err(SetError::WrongType { .. })
        ));
    }

    /// A preset in both files is one preset, its options from the nearer file that sets each: the local entry's Token
    /// overrides the shared Keychain, and a plain local name leaves the shared option in effect. Presets with options
    /// stay editable.
    #[test]
    fn preset_options_merge_option_by_option() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        std::fs::write(
            paths.global.join("config.toml"),
            "[sandbox]\npresets = [\"rust\", { name = \"pi-claude-code\", login = \"keychain\" }]\n",
        )
        .unwrap();
        let set_local = |value: Value| {
            let edit = validate_entry(EntryRequest {
                scope: Scope::Project,
                key: "sandbox.presets".into(),
                entry: "pi-claude-code".into(),
                file: Sharing::Local,
                change: entries::EntryChangeRequest::Set { value },
            })
            .unwrap();
            write_entry(&paths, &edit).unwrap();
            let shown = info(
                &Snapshot::new(&paths, &no_tools()).info(Device::Mac),
                Scope::Project,
                "sandbox.presets",
            )
            .clone();
            match shown.location {
                Location::Entries { entries } => entries,
                Location::File { .. } | Location::Devices { .. } => panic!("presets are per entry"),
            }
        };
        let login = |e: &EntryInfo| (e.options[0].value.clone(), e.options[0].source);

        // A plain name in the local file: the shared Keychain stays in effect, nothing is overridden.
        let entries = set_local(json!("pi-claude-code"));
        let claude: Vec<_> = entries.iter().filter(|e| e.entry == "pi-claude-code").collect();
        assert_eq!(claude.len(), 2);
        assert_eq!(claude[0].placement, Sharing::Local);
        assert_eq!(login(claude[0]), ("keychain".into(), OptionSource::Shared));
        assert_eq!(claude[0].options[0].set, None);
        assert_eq!(claude[1].overridden, Overridden::No);

        // An explicit Token overrides it, and the shared entry's option says so.
        let entries = set_local(json!({ "name": "pi-claude-code", "login": "token" }));
        let claude: Vec<_> = entries.iter().filter(|e| e.entry == "pi-claude-code").collect();
        assert_eq!(login(claude[0]), ("token".into(), OptionSource::Local));
        assert_eq!(
            claude[1].overridden,
            Overridden::Options {
                keys: vec!["login".into()]
            }
        );
        let shown = info(
            &Snapshot::new(&paths, &no_tools()).info(Device::Mac),
            Scope::Project,
            "sandbox.presets",
        )
        .clone();
        assert_eq!(
            shown.value,
            json!(["rust", { "name": "pi-claude-code", "login": "token" }])
        );

        // An option outside its values, an unknown option, or another preset's name is refused.
        for value in [
            json!({ "name": "pi-claude-code", "login": "password" }),
            json!({ "name": "pi-claude-code", "shell": "zsh" }),
            json!("rust"),
        ] {
            let refused = validate_entry(EntryRequest {
                scope: Scope::Project,
                key: "sandbox.presets".into(),
                entry: "pi-claude-code".into(),
                file: Sharing::Local,
                change: entries::EntryChangeRequest::Set { value: value.clone() },
            });
            assert!(matches!(refused, Err(SetError::WrongType { .. })), "{value}");
        }
    }

    /// A flag is added by its name, under a key neither file has; renaming it keeps the key, which sessions and shortcuts
    /// name it by.
    #[test]
    fn a_flag_is_added_by_its_name_and_keeps_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let change = |entry: &str, file, change| {
            validate_entry(EntryRequest {
                scope: Scope::Host,
                key: flags::FLAGS.into(),
                entry: entry.into(),
                file,
                change,
            })
            .and_then(|edit| write_entry(&paths, &edit))
        };
        let flag = |name: &str, color: &str| json!({ "name": name, "color": color });
        let add = |name: &str, file| {
            let value = flag(name, "yellow");
            change(name, file, entries::EntryChangeRequest::Add { value })
        };
        add("Later", Sharing::Local).unwrap();
        // The other file has the key: a second one doesn't override it.
        add("later", Sharing::Shared).unwrap();
        // Neither does one named as a default is.
        add("On Hold", Sharing::Shared).unwrap();
        let value = json!({ "name": "Paused", "short": "Pause", "color": "blue", "priority": "low" });
        let set = |entry: &str, value| change(entry, Sharing::Local, entries::EntryChangeRequest::Set { value });
        set("later", value.clone()).unwrap();
        set("monitoring", json!(false)).unwrap();
        let shown = info(
            &Snapshot::new(&paths, &no_tools()).info(Device::Mac),
            Scope::Host,
            flags::FLAGS,
        )
        .clone();
        assert_eq!(
            shown.value,
            json!({
                "later_2": flag("later", "yellow"),
                "on_hold_2": flag("On Hold", "yellow"),
                "later": value,
                "monitoring": false
            })
        );
        for refused in [
            add("", Sharing::Shared),
            add(&"x".repeat(41), Sharing::Shared),
            change(
                "later",
                Sharing::Local,
                entries::EntryChangeRequest::Set {
                    value: flag("A", "pink"),
                },
            ),
            change(
                "off",
                Sharing::Local,
                entries::EntryChangeRequest::Add { value: json!(false) },
            ),
            change(
                "later",
                Sharing::Local,
                entries::EntryChangeRequest::Rename { to: "paused".into() },
            ),
        ] {
            assert!(matches!(refused, Err(SetError::WrongType { .. })), "{refused:?}");
        }
    }

    /// An unset switch shows what sessions get: the profile's value, or on when a preset opens it.
    #[test]
    fn unset_switches_show_the_profile_and_presets() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let config = paths.global.join("config.toml");
        let shown = |key: &str| {
            let list = Snapshot::new(&paths, &no_tools()).info(Device::Mac);
            let setting = info(&list, Scope::Project, key).clone();
            let placed = placement(&setting);
            (setting.value, placed)
        };
        assert_eq!(
            shown("sandbox.allow_tcp_listening"),
            (json!(true), None),
            "standard listens"
        );
        assert_eq!(shown("sandbox.allow_launching_apps"), (json!(false), None));
        std::fs::write(&config, "[sandbox]\nprofile = \"strict\"\n").unwrap();
        assert_eq!(shown("sandbox.allow_tcp_listening"), (json!(false), None));
        std::fs::write(
            &config,
            "[sandbox]\nprofile = \"strict\"\npresets = [\"pi-claude-code\"]\n",
        )
        .unwrap();
        assert_eq!(
            shown("sandbox.allow_tcp_listening"),
            (json!(true), None),
            "the preset opens it"
        );
        std::fs::write(&config, "[sandbox]\nprofile = \"yolo\"\nallow_launching_apps = false\n").unwrap();
        assert_eq!(shown("sandbox.allow_git_control_files"), (json!(true), None));
        assert_eq!(
            shown("sandbox.allow_launching_apps"),
            (json!(false), Some(Sharing::Shared))
        );
    }

    /// Advanced hides several rows, never one: opening it for a single row costs more than showing the row.
    #[test]
    fn advanced_never_hides_a_single_setting() {
        for entry in CATALOG.iter().filter(|entry| entry.place.advanced) {
            let hidden = CATALOG.iter().filter(|other| other.place == entry.place).count();
            assert!(hidden > 1, "{} is alone under Advanced", entry.key);
        }
    }

    /// A widget's own settings name one the apps offer, each in a subsection with no other's: a phone moves it whole.
    #[test]
    fn a_widgets_settings_name_a_widget() {
        for entry in CATALOG {
            let Some(widget) = entry.place.widget else { continue };
            assert!(
                crate::config::SessionWidget::CHOICES
                    .iter()
                    .any(|offered| offered.choice.name == widget),
                "{}: {widget}",
                entry.key
            );
            assert!(
                CATALOG
                    .iter()
                    .filter(|other| {
                        (other.place.section, other.place.subsection) == (entry.place.section, entry.place.subsection)
                    })
                    .all(|other| other.place.widget == Some(widget)),
                "{}",
                entry.key
            );
        }
    }

    /// A command is one line for the apps and a list of arguments in the file, both ways.
    #[test]
    fn a_command_is_shown_and_written_as_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let host = paths.global.join("config.host.toml");
        std::fs::write(&host, "[pi]\ncommand = [\"/opt/my pi\", \"--fast\"]\n").unwrap();
        let shown = |key: &str| {
            info(&Snapshot::new(&paths, &no_tools()).info(Device::Mac), Scope::Host, key)
                .value
                .clone()
        };
        assert_eq!(shown("pi.command"), json!("'/opt/my pi' --fast"));
        assert_eq!(shown("pi.args"), json!(""), "no arguments");
        assert_eq!(shown("integrations.mise.command"), json!("mise"), "the default");
        let change = validate(Scope::Host, "pi.command", &json!("mise x -- pi"), file(None)).unwrap();
        assert_eq!(change.value, Some(json!(["mise", "x", "--", "pi"])));
        let refused = validate(Scope::Host, "pi.command", &json!("pi 'x"), file(None)).unwrap_err();
        assert!(refused.to_string().contains("every quote closed"), "{refused}");
    }

    /// Folders are shown by name, whatever the file's order, which the value keeps; any other setting says nothing about
    /// order.
    #[test]
    fn folder_lists_are_shown_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        std::fs::write(
            paths.global.join("config.host.toml"),
            "[projects]\nfavorites = [\"~/b/web\", \"~/Zoo\", \"/a/web\", \"~/z/api\"]\n[pi]\nargs = [\"-z\", \"-a\"]\n",
        )
        .unwrap();
        let list = Snapshot::new(&paths, &no_tools()).info(Device::Mac);
        let favorites = info(&list, Scope::Host, "projects.favorites");
        assert_eq!(favorites.value, json!(["~/b/web", "~/Zoo", "/a/web", "~/z/api"]));
        let mut webs = [(dir.path().join("b/web"), 0), ("/a/web".into(), 2)];
        webs.sort();
        assert_eq!(favorites.sorted, Some(vec![3, webs[0].1, webs[1].1, 1]));
        assert_eq!(info(&list, Scope::Host, "projects.folders").sorted, Some(vec![]));
        assert_eq!(info(&list, Scope::Host, "pi.args").sorted, None);
        assert_eq!(info(&list, Scope::Project, "workers.clone.skipped_paths").sorted, None);
    }

    /// The defaults' models are a profile by its name, with the choice the nearest file gives it, or models of their own;
    /// what's shown can be sent back to move it to the other file.
    #[test]
    fn default_models_are_a_profile_or_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let shared = paths.global.join("config.toml");
        let local = paths.global.join("config.local.toml");
        let shown = || {
            let snapshot = Snapshot::new(&paths, &no_tools());
            assert_eq!(snapshot.error, None);
            info(&snapshot.info(Device::Mac), Scope::Project, models::MODELS).clone()
        };
        let set = |value: Value, to: Option<bool>| {
            let change = validate(Scope::Project, models::MODELS, &value, file(to)).map_err(|e| e.to_string())?;
            write(&paths, &change).map_err(|e| e.to_string())
        };
        assert_eq!((shown().value, placement(&shown())), (Value::Null, None));

        std::fs::write(&shared, "[models.profiles.work]\nmain = \"p/a\"\ntitles = \"p/t\"\n").unwrap();
        std::fs::write(&local, "[models.profiles.work]\nmain = \"p/b:high\"\n").unwrap();
        set(json!({ "kind": "profile", "name": "work" }), None).unwrap();
        assert!(
            std::fs::read_to_string(&shared)
                .unwrap()
                .contains("[sessions.defaults]\nmodels = \"work\"\n")
        );
        let named = shown();
        assert_eq!(placement(&named), Some(Sharing::Shared));
        assert_eq!(
            named.value,
            json!({ "kind": "profile", "name": "work", "choice": {
                "model": "p/b", "thinking": "high", "reviewers": [{ "kind": "follow" }]
            } })
        );
        set(named.value.clone(), Some(true)).unwrap();
        assert_eq!(shown().value, named.value);
        assert_eq!(placement(&shown()), Some(Sharing::Local));
        assert!(!std::fs::read_to_string(&shared).unwrap().contains("sessions"));

        let before = std::fs::read_to_string(&local).unwrap();
        assert!(
            set(json!({ "kind": "profile", "name": "other" }), None)
                .unwrap_err()
                .contains("other")
        );
        assert!(set(json!("work"), None).is_err());
        assert!(set(json!({ "kind": "own", "choice": { "thinking": "high" } }), None).is_err());
        // More reviewers than a review runs: the reason is said, for the defaults and for a profile.
        let several = json!({ "reviewers": [{ "kind": "follow" }, { "kind": "follow" }] });
        let why = crate::pi::models::ReviewersError::Several { count: 2 }.to_string();
        let refused = set(json!({ "kind": "own", "choice": several }), None).unwrap_err();
        assert!(refused.contains(&why), "{refused}");
        let refused = validate_entry(EntryRequest {
            scope: Scope::Project,
            key: models::PROFILES.into(),
            entry: "work".into(),
            file: Sharing::Local,
            change: entries::EntryChangeRequest::Set { value: several },
        })
        .unwrap_err()
        .to_string();
        assert!(refused.contains(&why), "{refused}");
        assert_eq!(std::fs::read_to_string(&local).unwrap(), before);

        // A picked model is an exact reference, shown by its name once saved.
        let own =
            json!({ "kind": "own", "choice": { "model": { "provider": "p", "id": "team/c" }, "titles": "haiku" } });
        set(own, None).unwrap();
        assert_eq!(
            shown().value,
            json!({ "kind": "own", "choice": {
                "model": "p/team/c", "reviewers": [{ "kind": "follow" }], "titles": "haiku"
            } })
        );
        set(Value::Null, None).unwrap();
        assert_eq!(shown().value, Value::Null);
    }

    /// A profile the defaults name keeps its last definition: renaming or removing it would stop every new session.
    #[test]
    fn a_profile_in_use_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let shared = paths.global.join("config.toml");
        let local = paths.global.join("config.local.toml");
        let work = "[models.profiles.work]\nmain = \"p/a\"\n";
        let used = format!("[sessions.defaults]\nmodels = \"work\"\n\n{work}");
        let own = "[sessions.defaults.models]\nmain = \"p/z\"\n";
        use entries::EntryChangeRequest::{Move, Remove, Rename};
        let change = |sharing, change| {
            let edit = validate_entry(EntryRequest {
                scope: Scope::Project,
                key: models::PROFILES.into(),
                entry: "work".into(),
                file: sharing,
                change,
            })
            .unwrap();
            write_entry(&paths, &edit)
        };
        let files = |one: &str, other: &str| {
            std::fs::write(&shared, one).unwrap();
            std::fs::write(&local, other).unwrap();
        };
        // The defaults' own file, the other one, or one the local file overrides here.
        for (one, other) in [
            (used.as_str(), ""),
            (work, "[sessions.defaults]\nmodels = \"work\"\n"),
            (&used, own),
        ] {
            for refused in [Remove, Rename { to: "job".into() }] {
                files(one, other);
                assert!(matches!(
                    change(Sharing::Shared, refused),
                    Err(SetError::ProfileInUse { .. })
                ));
                assert_eq!(std::fs::read_to_string(&shared).unwrap(), one);
            }
        }
        // Still defined in the other file, only moved, or not named: allowed.
        files(&used, work);
        change(Sharing::Shared, Remove).unwrap();
        files(&used, "");
        change(Sharing::Shared, Move).unwrap();
        files(&format!("{own}\n{work}"), "");
        change(Sharing::Shared, Rename { to: "job".into() }).unwrap();
        assert_eq!(Snapshot::new(&paths, &no_tools()).error, None);
    }

    /// The column width is set per device under `[workspace.conversation]`; a width outside its range never reaches the file.
    #[test]
    fn the_column_width_is_a_checked_client_setting() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let set = |value: Value| {
            let change = validate(
                Scope::Client,
                COLUMN_MAX_WIDTH,
                &value,
                section(DeviceSection::Mac, Device::Mac),
            )
            .map_err(|e| e.to_string())?;
            write(&paths, &change).map_err(|e| e.to_string())
        };
        set(json!(960)).unwrap();
        let text = std::fs::read_to_string(paths.global.join("config.client.toml")).unwrap();
        assert!(
            text.contains("[workspace.conversation]\nmax_width = { mac = 960 }"),
            "{text}"
        );
        let snapshot = Snapshot::new(&paths, &no_tools());
        assert_eq!(snapshot.error, None);
        let width = |device| {
            info(&snapshot.info(device), Scope::Client, COLUMN_MAX_WIDTH)
                .value
                .clone()
        };
        assert_eq!(width(Device::Mac), json!(960));
        assert_eq!(width(Device::Iphone), json!(860), "the default");
        assert!(set(json!(100)).is_err());
        assert_eq!(
            std::fs::read_to_string(paths.global.join("config.client.toml")).unwrap(),
            text,
            "left as it was"
        );
    }

    /// A client setting no file sets has its default and no section: nothing to move or reset. One set for other
    /// devices only is unset here too.
    #[test]
    fn an_unset_client_setting_has_its_default_and_no_section() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let seen = |key: &str| {
            let snapshot = Snapshot::new(&paths, &no_tools());
            assert_eq!(snapshot.error, None);
            let setting = info(&snapshot.info(Device::Mac), Scope::Client, key).clone();
            match setting.location {
                Location::Devices { sections, section } => (setting.value, sections.len(), section),
                Location::File { .. } | Location::Entries { .. } => panic!("a client setting"),
            }
        };
        assert_eq!(seen("appearance.mode"), (json!("system"), 0, None));
        assert_eq!(seen(SESSION_CARDS), (json!("normal"), 0, None));
        assert_eq!(seen(COLUMN_MAX_WIDTH), (json!(860), 0, None));
        assert_eq!(seen(DIFF_LAYOUT), (json!("auto"), 0, None));
        assert_eq!(
            seen(SESSION_WIDGETS),
            (Value::Null, 0, None),
            "every widget, the apps' own list"
        );
        std::fs::write(
            paths.global.join("config.client.toml"),
            "[workspace.session_list]\ncards = { iphone = \"compact\" }\n",
        )
        .unwrap();
        assert_eq!(seen(SESSION_CARDS), (json!("normal"), 1, None));
    }

    /// The verb pairs are one list, written whole in one file of the pair; a blank or lone verb never reaches it.
    #[test]
    fn verb_pairs_are_set_whole() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let set = |value: Value, local: Option<bool>| {
            write(
                &paths,
                &validate(Scope::Host, "workspace.runs.verbs.custom", &value, file(local))?,
            )
        };
        let seen = || {
            let snapshot = Snapshot::new(&paths, &no_tools());
            assert_eq!(snapshot.error, None);
            let list = snapshot.info(Device::Mac);
            let pairs = info(&list, Scope::Host, "workspace.runs.verbs.custom");
            (pairs.value.clone(), placement(pairs))
        };
        assert_eq!(seen(), (json!([]), None));
        // The same pair twice is fine: it's picked more often.
        let pairs = json!([
            ["Brewing", "Brewed"],
            ["Brewing", "Brewed"],
            ["rm -rf'ing /", "rm -rf'd /"]
        ]);
        set(pairs.clone(), None).unwrap();
        assert_eq!(seen(), (pairs.clone(), Some(Sharing::Shared)));
        set(pairs.clone(), Some(true)).unwrap();
        assert_eq!(seen(), (pairs.clone(), Some(Sharing::Local)));
        for bad in [
            json!([["Brewing"]]),
            json!([["Brewing", " "]]),
            json!([["a", "b", "c"]]),
            json!(["Brewing"]),
            json!({"Brewing": "Brewed"}),
        ] {
            assert!(
                matches!(set(bad.clone(), None), Err(SetError::WrongType { .. })),
                "{bad}"
            );
        }
        assert_eq!(seen(), (pairs, Some(Sharing::Local)));
    }

    /// The card density is a client setting per device; unset is its default, and only its options are taken.
    #[test]
    fn session_cards_are_a_choice_per_device() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let set = |value: Value| {
            write(
                &paths,
                &validate(
                    Scope::Client,
                    SESSION_CARDS,
                    &value,
                    section(DeviceSection::Iphone, Device::Iphone),
                )
                .unwrap(),
            )
        };
        assert!(
            validate(
                Scope::Client,
                SESSION_CARDS,
                &json!("tiny"),
                section(DeviceSection::Iphone, Device::Iphone)
            )
            .is_err()
        );
        set(json!("compact")).unwrap();
        let snapshot = Snapshot::new(&paths, &no_tools());
        assert_eq!(snapshot.error, None);
        let cards = |device| info(&snapshot.info(device), Scope::Client, SESSION_CARDS).value.clone();
        assert_eq!(cards(Device::Iphone), json!("compact"));
        assert_eq!(cards(Device::Mac), json!("normal"), "the default");
    }

    /// Settings writes the whole list of the section in effect. Extending a widget writes its table, an inline array
    /// even when every entry is a table; switching it back writes its name, so the file is as it was. The list stays
    /// editable with tables in it, and a list the file refuses never reaches it.
    #[test]
    fn widgets_round_trip_through_settings() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        std::fs::create_dir_all(&paths.global).unwrap();
        let path = paths.global.join("config.client.toml");
        // As Piton lays out a list it writes: one entry per line.
        let original = "# mine\n[workspace.widgets]\nshown = [\n    \"work\",\n    \"diff\",\n]\n";
        std::fs::write(&path, original).unwrap();
        let set = |value: Value, to: DeviceSection, device| {
            write(
                &paths,
                &validate(Scope::Client, SESSION_WIDGETS, &value, section(to, device))?,
            )
        };
        let every = DeviceSection::Default;
        set(json!([{"name": "work", "extended": true}, "diff"]), every, Device::Mac).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("shown = [\n    { name = \"work\", extended = true },\n    \"diff\",\n]"),
            "{text}"
        );
        // Every entry a table: still the setting's array, not `[[workspace.widgets.shown]]` blocks.
        set(
            json!([{"name": "work", "extended": true}, {"name": "diff", "extended": true}]),
            every,
            Device::Mac,
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(
                "shown = [\n    { name = \"work\", extended = true },\n    { name = \"diff\", extended = true },\n]"
            ),
            "{text}"
        );
        assert!(!text.contains("[["), "{text}");
        let snapshot = Snapshot::new(&paths, &no_tools());
        assert_eq!(snapshot.error, None);
        // Back, sent as tables with the option off: the names again.
        set(
            json!([{"name": "work", "extended": false}, {"name": "diff"}]),
            every,
            Device::Mac,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        // Per device: each section keeps its own list, written in the file's form.
        set(json!(["work", "limits"]), DeviceSection::Iphone, Device::Iphone).unwrap();
        set(
            json!([{"name": "diff", "extended": true}]),
            DeviceSection::Mac,
            Device::Mac,
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(
                "shown = { default = [\"work\", \"diff\"], iphone = [\"work\", \"limits\"], mac = [{ name = \"diff\", extended = true }] }"
            ),
            "{text}"
        );
        let snapshot = Snapshot::new(&paths, &no_tools());
        let seen = |device| {
            info(&snapshot.info(device), Scope::Client, SESSION_WIDGETS)
                .value
                .clone()
        };
        assert_eq!(seen(Device::Mac), json!([{"name": "diff", "extended": true}]));
        assert_eq!(seen(Device::Iphone), json!(["work", "limits"]));
        assert_eq!(seen(Device::Ipad), json!(["work", "diff"]));

        // Refused before anything is written: a repeat, an unknown name, an option a widget doesn't take.
        let before = std::fs::read_to_string(&path).unwrap();
        for bad in [
            json!(["work", "work"]),
            json!(["wrok"]),
            json!([{"name": "limits", "extended": true}]),
        ] {
            assert!(
                matches!(set(bad.clone(), every, Device::Mac), Err(SetError::WrongType { .. })),
                "{bad}"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
}
