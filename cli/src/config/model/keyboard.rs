//! `[keyboard]` in `config.client.toml`: the apps' keymap. `[[keyboard.shortcuts]]` is a list of blocks, each saying
//! where its bindings apply (a context path, a device) and binding key sequences to app actions:
//!
//! ```toml
//! [[keyboard.shortcuts]]
//! context = ["session_list"]     # absent: anywhere in the window
//! device = "ipad"                # absent: every device
//! bindings = {
//!     j = "app.select_next_session",
//!     "command+j u" = "app.stop_session",
//!     "command+p" = false,
//! }
//! ```
//!
//! The keys a file gives an action are its whole list where they apply: they replace the action's defaults in that
//! context, for the block's devices, and a narrower device's list replaces a broader one's. `false` makes a key do
//! nothing.
//!
//! A sequence is chords separated by spaces; a chord is modifiers and one key joined by `+` (modifiers in any order,
//! written control, option, shift, command), the key named by its position on a US layout. A binding is an action's
//! name or `false` (the key does nothing). One action names a flag of the user's by its key after a dot
//! (`app.flag_session_as.on_hold`): the flags are in the host file, so one that isn't there is no error here. In a picker
//! context whose rows come in kinds (`ROW_KINDS`), it may instead be a table from
//! kind to a name or `false`, so one key runs each kind's own action:
//!
//! ```toml
//! [[keyboard.shortcuts]]
//! context = ["picker", "project_picker"]
//! bindings = { return = { project = "project_picker.choose_project", folder = "project_picker.toggle_folder" } }
//! ```
//!
//! The apps own the defaults, precedence, and every rule that needs them (an action outside its context or kind,
//! conflicts, shadowing, reserved keys); this module checks the grammar and the names. PitonKit mirrors it
//! (`Keyboard/`), and the `fixtures` test writes the names below for PitonKit to check against its own.

use std::{fmt, str::FromStr};

use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::session::flag::FlagKey;

/// The devices a block applies to, when it names them: a device section other than `default`, which is a block
/// without `device`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockDevice {
    Mac,
    /// iPhone and iPad.
    Mobile,
    Iphone,
    Ipad,
}

/// A modifier key, in the canonical order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Modifier {
    Control,
    Option,
    Shift,
    Command,
}

impl Modifier {
    pub const ALL: [Modifier; 4] = [Modifier::Control, Modifier::Option, Modifier::Shift, Modifier::Command];

    pub fn name(self) -> &'static str {
        match self {
            Modifier::Control => "control",
            Modifier::Option => "option",
            Modifier::Shift => "shift",
            Modifier::Command => "command",
        }
    }
}

/// Every key name: positions on a US layout.
pub const KEYS: &[&str] = &[
    "a",
    "b",
    "c",
    "d",
    "e",
    "f",
    "g",
    "h",
    "i",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "t",
    "u",
    "v",
    "w",
    "x",
    "y",
    "z",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "f13",
    "f14",
    "f15",
    "f16",
    "f17",
    "f18",
    "f19",
    "f20",
    "minus",
    "equal",
    "left_bracket",
    "right_bracket",
    "backslash",
    "semicolon",
    "quote",
    "comma",
    "period",
    "slash",
    "grave",
    "return",
    "tab",
    "space",
    "delete",
    "forward_delete",
    "escape",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "page_up",
    "page_down",
];

/// The contexts a block may name: every one below the window (the window itself is a block without `context`), each
/// with the context it's inside (none: the window). A block's path names each from the outside in.
pub const CONTEXT_TREE: &[(&str, Option<&str>)] = &[
    ("session_list", None),
    ("conversation", None),
    ("picker", None),
    ("prompt", Some("conversation")),
    ("new_session_prompt", Some("prompt")),
    ("find", Some("conversation")),
    ("find_bar", Some("find")),
    ("question", Some("conversation")),
    ("question_rows", Some("question")),
    ("diagram", None),
    ("explorer", None),
    ("changes", None),
    ("review_panel", None),
    ("focused_review_panel", Some("review_panel")),
    ("search", None),
    ("session_picker", Some("picker")),
    ("project_picker", Some("picker")),
    ("tracker_picker", Some("picker")),
    ("worker_picker", Some("picker")),
    ("command_palette", Some("picker")),
    ("session_action_picker", Some("picker")),
    ("floating_panel", None),
];

/// The contexts' names, in order.
pub const CONTEXTS: &[&str] = &[
    "session_list",
    "conversation",
    "picker",
    "prompt",
    "new_session_prompt",
    "find",
    "find_bar",
    "question",
    "question_rows",
    "diagram",
    "explorer",
    "changes",
    "review_panel",
    "focused_review_panel",
    "search",
    "session_picker",
    "project_picker",
    "tracker_picker",
    "worker_picker",
    "command_palette",
    "session_action_picker",
    "floating_panel",
];

/// The window: what an action's context is when it runs anywhere, and an action's name prefix.
pub const WINDOW: &str = "app";

/// The picker contexts whose rows come in kinds, with their kinds: a block whose innermost context is one of these
/// may bind a key per kind.
pub const ROW_KINDS: &[(&str, &[&str])] = &[
    ("project_picker", &["project", "folder"]),
    ("tracker_picker", &["new", "started"]),
];

/// Every row kind's name, of any context.
const ROW_KIND_NAMES: &[&str] = &["project", "folder", "new", "started"];

/// The app actions a binding may run, each named `<context>.<verb>_<object>` (the context it runs in, `app` for the
/// window), with what it does. A binding may name an action only in a block whose path reaches its context: the
/// context itself, or one inside it.
pub const ACTION_TABLE: &[(&str, &str)] = &[
    (
        "app.start_session",
        "Picks a project, then opens an empty prompt in its default checkout.",
    ),
    (
        "app.start_session_from_tracker",
        "Picks a project, then lists its tracker issues.",
    ),
    (
        "app.start_session_in_current_project",
        "Opens an empty prompt for the project on screen.",
    ),
    (
        "app.start_session_from_tracker_in_current_project",
        "Lists the tracker issues of the project on screen.",
    ),
    (
        "app.rename_session",
        "Renames the session in front (in the floating panel, else the selected one).",
    ),
    (
        "app.mark_session_unread",
        "Marks the session or chat in front unread (in the floating panel, else the selected one), to keep it for later, and closes it.",
    ),
    (
        "app.flag_session",
        "Flags the session or chat in front (in the floating panel, else the selected one) to come back to, with a note, or edits its flag.",
    ),
    (
        "app.clear_session_flag",
        "Clears the flag of the session or chat in front (in the floating panel, else the selected one).",
    ),
    (
        "app.stop_session",
        "Stops the session or chat in front (in the floating panel, else the selected one), after asking.",
    ),
    (
        "app.restart_session",
        "Restarts the live session or chat in front (in the floating panel, else the selected one) on its conversation, so it reads its extensions, settings, and environment again. Asks first when that would lose something.",
    ),
    (
        "app.compact_context",
        "Has the live session or chat in front (in the floating panel, else the selected one) summarize its conversation now, to free its context. Only between runs.",
    ),
    (
        "app.clear_context",
        "Starts the chat in front (the Assistant's or a project's) on a new session, the last exchanges carried over.",
    ),
    ("app.edit_chat_memory", "Opens the memory editor of the chat in front."),
    (
        "app.open_floating_chat",
        "Opens the chat nearest to what's in the window in the floating panel, without leaving what's open.",
    ),
    (
        "app.open_assistant",
        "Opens the Assistant (help with Piton itself) over the window, from anywhere.",
    ),
    (
        "app.open_project_chat",
        "Opens the chat of the project on screen over the window, from anywhere in it.",
    ),
    (
        "app.open_workstream_chat",
        "Opens the chat of the Epic or parent Task holding what's on screen over the window. No default key.",
    ),
    (
        "app.refresh_credentials",
        "Clears rotated secrets from the credential proxy and restarts the sessions that use them.",
    ),
    (
        "app.open_files",
        "Opens the explorer on the files of the shown session's checkout.",
    ),
    (
        "app.open_changes",
        "Opens the explorer on the unstaged and staged changes in the shown session's checkout.",
    ),
    (
        "app.toggle_review_panel",
        "Opens the Review Panel on the newest mockup the shown session's agent made, or closes it.",
    ),
    ("app.open_command_palette", "Opens the command palette."),
    (
        "app.switch_session",
        "Opens the session picker: chats, sessions, and drafts. With the floating panel open, it switches what the panel shows.",
    ),
    (
        "app.search_sessions",
        "Searches the messages of every session and chat, running or not, in every project.",
    ),
    (
        "app.filter_sidebar",
        "Puts the caret in the field over the session list, which narrows it by text, project, agent, stage, flag, and more. Shows the sidebar first when it's hidden.",
    ),
    (
        "app.clear_sidebar_filter",
        "Shows every session in the sidebar again. No default key.",
    ),
    (
        "app.find_in_session",
        "Finds text in the conversation in front (the floating panel's, else the selected one's), all of it.",
    ),
    ("app.find_next", "Goes to the match after the current one."),
    ("app.find_previous", "Goes to the match before the current one."),
    (
        "find.close",
        "Closes the find bar, or clears the marks of a search's result.",
    ),
    (
        "app.show_session_actions",
        "Lists what can be done to the session or chat in front (in the floating panel, else the selected one): the same actions as its menu.",
    ),
    ("app.select_next_session", "Selects the next row in the sidebar."),
    (
        "app.select_previous_session",
        "Selects the previous row in the sidebar.",
    ),
    (
        "app.scroll_sidebar_up",
        "Scrolls the sidebar up 15 lines: the session list, or the results in the search of every session.",
    ),
    (
        "app.scroll_sidebar_down",
        "Scrolls the sidebar down 15 lines: the session list, or the results in the search of every session.",
    ),
    (
        "app.focus_left",
        "Moves the keyboard focus to the nearest area on the left: the sidebar, the prompt box, the widgets, or the Review Panel's mockup or comments (Mac and iPad).",
    ),
    (
        "app.focus_right",
        "Moves the keyboard focus to the nearest area on the right (Mac and iPad).",
    ),
    (
        "app.focus_up",
        "Moves the keyboard focus to the nearest area above (Mac and iPad).",
    ),
    (
        "app.focus_down",
        "Moves the keyboard focus to the nearest area below (Mac and iPad).",
    ),
    ("picker.show_actions", "Lists the selected row's actions."),
    ("picker.show_menu", "Opens the picker's own menu."),
    (
        "picker.change_project",
        "In the new-session flow: shows the projects over the current step.",
    ),
    (
        "session_picker.show_session",
        "Shows the selected chat or session, or opens the selected draft: in the window, or in the floating panel while it's open.",
    ),
    (
        "session_picker.open_floating",
        "Shows the selected chat, session, or draft in the floating panel, over what's in the window.",
    ),
    (
        "project_picker.choose_project",
        "Goes on with the selected project, where the flow's trigger asked.",
    ),
    (
        "project_picker.open_prompt_in_new_worker",
        "Opens an empty prompt for the project in a new worker.",
    ),
    (
        "project_picker.open_prompt_in_source",
        "Opens an empty prompt for the project in its source checkout.",
    ),
    (
        "project_picker.pick_tracker_issue",
        "Lists the project's tracker issues.",
    ),
    (
        "project_picker.open_prompt_in_existing_worker",
        "Lists the project's workers, to open a prompt in one.",
    ),
    (
        "project_picker.toggle_favorite",
        "Adds the project to the favorites, or removes it.",
    ),
    (
        "project_picker.select_parent_folder",
        "Selects the folder the project is in.",
    ),
    ("project_picker.toggle_folder", "Opens or closes the selected folder."),
    ("project_picker.open_folder", "Opens the selected folder."),
    ("project_picker.close_folder", "Closes the selected folder."),
    (
        "project_picker.copy_absolute_path",
        "Copies the project's or folder's path.",
    ),
    (
        "project_picker.copy_home_relative_path",
        "Copies the path from the home folder (`~/…`).",
    ),
    (
        "project_picker.copy_folder_name",
        "Copies the project's or folder's name.",
    ),
    (
        "tracker_picker.start_item_session",
        "Starts a session for the new item from its prompt.",
    ),
    (
        "tracker_picker.edit_item_prompt",
        "Opens the new item's prompt to edit before sending.",
    ),
    (
        "tracker_picker.switch_to_item_session",
        "Shows the latest session of the started item's worker.",
    ),
    (
        "tracker_picker.open_prompt_in_item_worker",
        "Opens an empty prompt in the started item's worker.",
    ),
    ("tracker_picker.open_item_page", "Opens the item's page in the browser."),
    ("tracker_picker.copy_item_link", "Copies the item's link."),
    (
        "tracker_picker.open_item_board_page",
        "Opens the item's GitHub Project board pane in the browser.",
    ),
    (
        "tracker_picker.copy_item_board_link",
        "Copies the item's board pane link.",
    ),
    (
        "tracker_picker.open_prompt_in_new_worker",
        "Opens an empty prompt for the project in a new worker, without an item.",
    ),
    (
        "tracker_picker.select_next_tab",
        "Selects the next tab (Priority, Recent).",
    ),
    ("tracker_picker.select_previous_tab", "Selects the previous tab."),
    (
        "worker_picker.open_prompt",
        "Opens an empty prompt in the selected worker.",
    ),
    ("command_palette.run_command", "Runs the selected command."),
    (
        "session_action_picker.run_action",
        "Runs the selected action on the session or chat.",
    ),
    (
        "search.open_result",
        "Shows the selected result in its session, in the window; a stopped session's agent doesn't start.",
    ),
    (
        "prompt.open_models",
        "Opens the prompt box's model control: each agent's model and thinking level, and the profiles.",
    ),
    (
        "prompt.open_gates",
        "Opens the prompt box's gates control: whether the agent asks you before the plan, submitting, and shipping.",
    ),
    (
        "prompt.change_model",
        "Opens the prompt box's model control straight in Main's model list.",
    ),
    (
        "prompt.change_thinking",
        "Opens the prompt box's model control straight in Main's thinking list.",
    ),
    (
        "new_session_prompt.change_checkout",
        "Opens the new session's checkout menu.",
    ),
    (
        "new_session_prompt.change_runtime",
        "Opens the new session's sandbox-or-host menu.",
    ),
    ("prompt.attach_images", "Opens the file picker for images."),
    (
        "prompt.select_images",
        "Selects the prompt box's images, to move over and delete.",
    ),
    (
        "prompt.open_paste",
        "Shows the long pasted text closest to the prompt box's caret, to read it or put it in the box as text.",
    ),
    (
        "prompt.send_or_steer",
        "Sends the prompt box: a steer while the agent works.",
    ),
    (
        "prompt.send_or_follow_up",
        "Sends the prompt box: a follow-up while the agent works.",
    ),
    (
        "prompt.insert_newline",
        "Breaks the line in the prompt box, and in a question's text.",
    ),
    (
        "prompt.toggle_full_window",
        "Opens the prompt box over the whole window, for a long draft, or puts it back.",
    ),
    (
        "prompt.edit_last_queued",
        "In an empty box: opens the queued message closest to it for editing.",
    ),
    (
        "prompt.cancel_edit",
        "Leaves the queued message open in the box as it was.",
    ),
    ("conversation.scroll_line_up", "Scrolls the conversation up one line."),
    (
        "conversation.scroll_line_down",
        "Scrolls the conversation down one line.",
    ),
    ("conversation.scroll_lines_up", "Scrolls the conversation up 15 lines."),
    (
        "conversation.scroll_lines_down",
        "Scrolls the conversation down 15 lines.",
    ),
    (
        "conversation.scroll_to_bottom",
        "Scrolls to the conversation's end and follows it again.",
    ),
    (
        "conversation.scroll_to_first_response",
        "Scrolls the latest turn's first response to the top.",
    ),
    (
        "conversation.scroll_to_last_response",
        "Scrolls the latest turn's last response to the top.",
    ),
    (
        "conversation.toggle_message",
        "Opens the lowest long message of yours on screen and its code, or folds them.",
    ),
    (
        "conversation.quote_selection",
        "Quotes the text selected in the conversation in the prompt box.",
    ),
    (
        "conversation.stop_agent",
        "Stops the agent while it works; the session and what's in the prompt box stay.",
    ),
    (
        "conversation.answer_question",
        "Moves the keys from the prompt box to the question the session asks.",
    ),
    (
        "question.select_next_row",
        "Selects the question's next field or answer.",
    ),
    (
        "question.select_previous_row",
        "Selects the question's previous field or answer.",
    ),
    (
        "question.select_next_field",
        "Selects the question's next field or answer, out of a text of several lines too.",
    ),
    (
        "question.select_previous_field",
        "Selects the question's previous field or answer, out of a text of several lines too.",
    ),
    ("question.send", "Sends the question's form from any of its fields."),
    (
        "question.refuse",
        "Gives the question's answer that says no: Deny, Skip, or Dismiss.",
    ),
    ("question.go_back", "Goes back a step in the question."),
    (
        "question.flip_switch",
        "Flips the question's switch (Sandbox or Host) from any row.",
    ),
    (
        "question.toggle_details",
        "Unfolds the question's lists, or folds them all.",
    ),
    ("question.scroll_up", "Scrolls what the question is about up."),
    ("question.scroll_down", "Scrolls what the question is about down."),
    (
        "question_rows.choose",
        "Sends the question's form, or chooses the selected answer. In a form with a field that opens a list, chooses the selected field.",
    ),
    (
        "question_rows.toggle",
        "Ticks the selected box, flips the selected switch, or opens the selected row's list.",
    ),
    (
        "question_rows.step_in",
        "Opens the selected row's list, or moves the selected switch right.",
    ),
    (
        "question_rows.step_out",
        "Leaves the open list, or moves the selected switch left.",
    ),
    ("question_rows.choose_1", "Chooses the question's 1st answer."),
    ("question_rows.choose_2", "Chooses the question's 2nd answer."),
    ("question_rows.choose_3", "Chooses the question's 3rd answer."),
    ("question_rows.choose_4", "Chooses the question's 4th answer."),
    ("question_rows.choose_5", "Chooses the question's 5th answer."),
    ("question_rows.choose_6", "Chooses the question's 6th answer."),
    ("question_rows.choose_7", "Chooses the question's 7th answer."),
    ("question_rows.choose_8", "Chooses the question's 8th answer."),
    ("question_rows.choose_9", "Chooses the question's 9th answer."),
    ("diagram.close", "Closes the open diagram."),
    (
        "diagram.toggle_view",
        "Switches the open diagram between its drawing and its source.",
    ),
    ("diagram.copy", "Copies the open diagram's source."),
    ("explorer.close", "Closes the open file."),
    (
        "explorer.toggle_view",
        "Switches the open file between its text and its diff.",
    ),
    (
        "explorer.toggle_diff_layout",
        "Switches the open diff between inline and side by side (Mac and iPad).",
    ),
    (
        "explorer.show_more_context",
        "Shows 5 more unchanged lines on each side of the open diff's changes.",
    ),
    (
        "explorer.show_less_context",
        "Shows 5 fewer unchanged lines on each side of the open diff's changes, down to the 3 it opens with.",
    ),
    ("explorer.scroll_lines_up", "Scrolls the open file up 15 lines."),
    ("explorer.scroll_lines_down", "Scrolls the open file down 15 lines."),
    ("explorer.copy", "Copies the open file's text."),
    ("changes.close", "Closes the open changes of a question."),
    ("changes.scroll_lines_up", "Scrolls the open changes up 15 lines."),
    ("changes.scroll_lines_down", "Scrolls the open changes down 15 lines."),
    ("changes.copy", "Copies the open changes."),
    (
        "review_panel.close",
        "While the Review Panel covers the window: puts it back beside the conversation where it fits, else closes it.",
    ),
    (
        "review_panel.toggle_full_window",
        "Gives the Review Panel the whole window, or puts it back beside the conversation.",
    ),
    (
        "review_panel.toggle_focus",
        "Moves the keyboard focus into the open mockup, or back out of it.",
    ),
    (
        "review_panel.select_next_variant",
        "Shows the open mockup's next variant.",
    ),
    (
        "review_panel.select_previous_variant",
        "Shows the open mockup's previous variant.",
    ),
    (
        "review_panel.select_newer_revision",
        "Shows the open mockup's next newer revision.",
    ),
    (
        "review_panel.select_older_revision",
        "Shows the open mockup's next older revision.",
    ),
    ("review_panel.select_next_mockup", "Shows the session's next mockup."),
    (
        "review_panel.select_previous_mockup",
        "Shows the session's previous mockup.",
    ),
    (
        "review_panel.show_panel_size",
        "Shows the mockup at the Review Panel's own size.",
    ),
    (
        "review_panel.show_wide_size",
        "Shows the mockup at a wide screen's size (1440 by 900).",
    ),
    (
        "review_panel.show_tablet_size",
        "Shows the mockup at a tablet's size (820 by 1180).",
    ),
    (
        "review_panel.show_mobile_size",
        "Shows the mockup at a phone's size (390 by 844).",
    ),
    (
        "review_panel.comment",
        "Turns comment mode on or off: a click, or the arrows and Return, chooses a part of the open mockup to write about.",
    ),
    (
        "review_panel.send_comments",
        "Sends every unsent comment on the open mockup to the agent.",
    ),
    (
        "review_panel.select_next_comment",
        "Goes to the open mockup's next comment, and opens it when it isn't sent.",
    ),
    (
        "review_panel.select_previous_comment",
        "Goes to the open mockup's previous comment, and opens it when it isn't sent.",
    ),
    (
        "review_panel.toggle_comments",
        "Folds the list of the open mockup's comments, or unfolds it.",
    ),
    (
        "review_panel.pick_variant",
        "Picks the shown variant, when the agent asked for one to be picked. Unsent comments go with it.",
    ),
    (
        "review_panel.skip_pick",
        "Answers the agent's request to pick a variant without picking one.",
    ),
    (
        "review_panel.widen",
        "Makes the Review Panel wider beside the conversation.",
    ),
    (
        "review_panel.narrow",
        "Makes the Review Panel narrower beside the conversation.",
    ),
    (
        "floating_panel.open_in_window",
        "In the floating panel: shows what it has in the window instead.",
    ),
];

/// What the action that flags with one kind of flag starts with; the kind's key follows
/// (`app.flag_session_as.on_hold`).
pub const FLAG_SESSION_AS: &str = "app.flag_session_as.";

const FLAG_SESSION_AS_DESCRIPTION: &str = "Flags the session or chat in front with the flag of this key: a default one (`needs_decision`, `needs_review`, `monitoring`, `on_hold`), or one of `[sessions.flags]` in the host file. You type its note.";

/// The names in [`ACTION_TABLE`], in order.
pub const ACTIONS: &[&str] = &{
    let mut names = [""; ACTION_TABLE.len()];
    let mut i = 0;
    while i < ACTION_TABLE.len() {
        names[i] = ACTION_TABLE[i].0;
        i += 1;
    }
    names
};

/// One chord: a set of modifiers and one key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// Sorted, distinct.
    modifiers: Vec<Modifier>,
    key: &'static str,
}

/// Why a chord's or a sequence's text isn't one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    #[error("an empty chord")]
    Empty,
    #[error("{0:?} isn't a modifier or key name")]
    UnknownName(String),
    #[error("{} is repeated", .0.name())]
    RepeatedModifier(Modifier),
    #[error("no key after the modifiers")]
    MissingKey,
    #[error("{0:?} must be the last part, after the modifiers")]
    KeyNotLast(String),
    #[error("an empty key sequence")]
    EmptySequence,
}

impl FromStr for KeyChord {
    type Err = ChordError;

    fn from_str(text: &str) -> Result<Self, ChordError> {
        if text.is_empty() {
            return Err(ChordError::Empty);
        }
        let lowered = text.to_lowercase();
        let mut modifiers: Vec<Modifier> = Vec::new();
        let mut key: Option<&'static str> = None;
        for part in lowered.split('+') {
            if let Some(found) = key {
                return Err(ChordError::KeyNotLast(found.to_string()));
            }
            match Modifier::ALL.iter().find(|m| m.name() == part) {
                Some(&modifier) => {
                    if modifiers.contains(&modifier) {
                        return Err(ChordError::RepeatedModifier(modifier));
                    }
                    modifiers.push(modifier);
                }
                None => match KEYS.iter().find(|k| **k == part) {
                    Some(name) => key = Some(name),
                    None => return Err(ChordError::UnknownName(part.to_string())),
                },
            }
        }
        let key = key.ok_or(ChordError::MissingKey)?;
        modifiers.sort_unstable();
        Ok(KeyChord { modifiers, key })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for modifier in &self.modifiers {
            write!(f, "{}+", modifier.name())?;
        }
        f.write_str(self.key)
    }
}

/// Chords pressed one after another: `command+j u`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeySequence(Vec<KeyChord>);

impl FromStr for KeySequence {
    type Err = ChordError;

    fn from_str(text: &str) -> Result<Self, ChordError> {
        let chords = text
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<KeyChord>, _>>()?;
        match chords.is_empty() {
            true => Err(ChordError::EmptySequence),
            false => Ok(KeySequence(chords)),
        }
    }
}

impl fmt::Display for KeySequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for chord in &self.0 {
            if !first {
                f.write_str(" ")?;
            }
            first = false;
            chord.fmt(f)?;
        }
        Ok(())
    }
}

impl Serialize for KeySequence {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for KeySequence {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse()
            .map_err(|e: ChordError| serde::de::Error::custom(format!("{text:?}: {e}")))
    }
}

/// A name from one of the fixed lists above, checked when read.
macro_rules! named {
    ($name:ident, $list:expr, $what:literal) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name(&'static str);

        impl $name {
            pub fn parse(text: &str) -> Result<Self, String> {
                $list
                    .iter()
                    .find(|name| **name == text)
                    .map(|name| $name(name))
                    .ok_or_else(|| {
                        format!(
                            concat!("unknown ", $what, " {:?}; one of {}"),
                            text,
                            $list.join(", ")
                        )
                    })
            }

            pub fn as_str(self) -> &'static str {
                self.0
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                $name::parse(&text).map_err(serde::de::Error::custom)
            }
        }
    };
}

named!(ContextName, CONTEXTS, "context");
named!(TableAction, ACTIONS, "action");
named!(RowKind, ROW_KIND_NAMES, "row kind");

/// An action's name: one of [`ACTION_TABLE`]'s, or [`FLAG_SESSION_AS`] with a flag's key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ActionName {
    Table(TableAction),
    FlagSessionAs(FlagKey),
}

impl ActionName {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.strip_prefix(FLAG_SESSION_AS) {
            Some(key) => FlagKey::try_from(key.to_string()).map(ActionName::FlagSessionAs),
            None => TableAction::parse(text).map(ActionName::Table),
        }
    }
}

impl fmt::Display for ActionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActionName::Table(name) => f.write_str(name.as_str()),
            ActionName::FlagSessionAs(key) => write!(f, "{FLAG_SESSION_AS}{key}"),
        }
    }
}

impl Serialize for ActionName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// A name from a fixed list: its schema lists them.
macro_rules! named_schema {
    ($name:ident, $list:expr, $description:literal) => {
        impl schemars::JsonSchema for $name {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($name).into()
            }
            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!({ "type": "string", "enum": $list, "description": $description })
            }
        }
    };
}

named_schema!(
    ContextName,
    CONTEXTS,
    "Where in the apps a block's bindings apply; a list is a path, innermost last."
);
/// Each action as its own schema entry, with what it does: `<context>.<verb>_<object>`.
fn action_schemas() -> Vec<serde_json::Value> {
    let flag = serde_json::json!({
        "type": "string",
        "pattern": format!("^{}{}$", FLAG_SESSION_AS.replace('.', "\\."), FlagKey::PATTERN),
        "description": FLAG_SESSION_AS_DESCRIPTION
    });
    ACTION_TABLE
        .iter()
        .map(|(name, description)| serde_json::json!({ "const": name, "description": description }))
        .chain([flag])
        .collect()
}

impl schemars::JsonSchema for ActionName {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ActionName".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "An action of the apps, named `<context>.<verb>_<object>`: it runs in that context (`app`: anywhere in the window) and may be bound only in a block that applies there.",
            "oneOf": action_schemas()
        })
    }
}

impl schemars::JsonSchema for Binding {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Binding".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut choices = action_schemas();
        choices.push(serde_json::json!({ "const": false, "description": "The key does nothing here." }));
        let action = schemars::json_schema!({ "oneOf": choices });
        schemars::json_schema!({
            "description": "An action's name (`<context>.<verb>_<object>`, run only in that context or one inside it), `false` so the key does nothing, or, in a context whose rows come in kinds (project_picker: project, folder; tracker_picker: new, started), a table from kind to an action or `false`.",
            "oneOf": [
                action,
                {
                    "type": "object",
                    "minProperties": 1,
                    "propertyNames": { "enum": ROW_KIND_NAMES },
                    "additionalProperties": action
                }
            ]
        })
    }
}

impl ActionName {
    /// The context it runs in: its name's prefix (`app`, the window, or a context).
    pub fn context(&self) -> &'static str {
        match self {
            ActionName::Table(name) => name.as_str().split_once('.').map_or(WINDOW, |(context, _)| context),
            ActionName::FlagSessionAs(_) => WINDOW,
        }
    }

    /// What it does, in a line.
    #[cfg(test)]
    pub fn description(&self) -> &'static str {
        match self {
            ActionName::Table(name) => ACTION_TABLE
                .iter()
                .find(|(listed, _)| *listed == name.as_str())
                .map_or("", |(_, description)| description),
            ActionName::FlagSessionAs(_) => FLAG_SESSION_AS_DESCRIPTION,
        }
    }

    /// Whether a block whose innermost context is `innermost` (none: the window) may bind it: the block's context is
    /// the action's or inside it. A binding outside its action's context would never run.
    pub fn runs_in(&self, innermost: Option<&str>) -> bool {
        let target = self.context();
        if target == WINDOW {
            return true;
        }
        let mut at = innermost;
        while let Some(context) = at {
            if context == target {
                return true;
            }
            at = CONTEXT_TREE
                .iter()
                .find(|(name, _)| *name == context)
                .and_then(|(_, parent)| *parent);
        }
        false
    }
}

impl ContextName {
    /// The kinds its rows come in; empty for a context without kinds.
    pub fn row_kinds(self) -> &'static [&'static str] {
        ROW_KINDS
            .iter()
            .find(|(context, _)| *context == self.0)
            .map_or(&[], |(_, kinds)| kinds)
    }
}

/// What a key does for the rows it applies to: run an action, or nothing (`false`: the key goes nowhere else either).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    Action(ActionName),
    Off,
}

impl Serialize for KeyAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            KeyAction::Action(action) => action.serialize(serializer),
            KeyAction::Off => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for KeyAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Name(String),
            Flag(bool),
        }
        match Raw::deserialize(deserializer).map_err(|_| D::Error::custom("expected an action's name or false"))? {
            Raw::Name(name) => ActionName::parse(&name)
                .map(KeyAction::Action)
                .map_err(D::Error::custom),
            Raw::Flag(false) => Ok(KeyAction::Off),
            Raw::Flag(true) => Err(D::Error::custom(
                "true isn't a binding: name an action, or false to turn it off",
            )),
        }
    }
}

/// What a sequence does in a block: one action (or `false`) for every row, or, in a context whose rows come in kinds,
/// one per kind (a kind left out keeps what other layers give it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Every(KeyAction),
    PerKind(IndexMap<RowKind, KeyAction>),
}

impl Serialize for Binding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            Binding::Every(action) => action.serialize(serializer),
            Binding::PerKind(kinds) => {
                let mut map = serializer.serialize_map(Some(kinds.len()))?;
                for (kind, action) in kinds {
                    map.serialize_entry(kind.as_str(), action)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Binding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Kinds(IndexMap<String, toml::Value>),
            Every(toml::Value),
        }
        let action = |value: toml::Value| -> Result<KeyAction, D::Error> {
            match value {
                toml::Value::String(name) => ActionName::parse(&name)
                    .map(KeyAction::Action)
                    .map_err(D::Error::custom),
                toml::Value::Boolean(false) => Ok(KeyAction::Off),
                toml::Value::Boolean(true) => Err(D::Error::custom(
                    "true isn't a binding: name an action, or false to turn it off",
                )),
                toml::Value::Integer(_)
                | toml::Value::Float(_)
                | toml::Value::Datetime(_)
                | toml::Value::Array(_)
                | toml::Value::Table(_) => Err(D::Error::custom("expected an action's name or false")),
            }
        };
        match Raw::deserialize(deserializer)
            .map_err(|_| D::Error::custom("expected an action's name, false, or a table of row kinds"))?
        {
            Raw::Every(value) => action(value).map(Binding::Every),
            Raw::Kinds(raw) => {
                if raw.is_empty() {
                    return Err(D::Error::custom("an empty table of row kinds binds nothing"));
                }
                let mut kinds = IndexMap::new();
                for (kind, value) in raw {
                    kinds.insert(RowKind::parse(&kind).map_err(D::Error::custom)?, action(value)?);
                }
                Ok(Binding::PerKind(kinds))
            }
        }
    }
}

/// One `[[keyboard.shortcuts]]` block.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(try_from = "RawBlock")]
pub struct KeymapBlock {
    /// The context path its bindings apply in; empty: the window.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<ContextName>,
    /// The devices it applies to; `None`: every device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<BlockDevice>,
    /// In file order, keys canonical.
    pub bindings: IndexMap<String, Binding>,
}

/// A block as written, before its bindings are checked against its context.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RawBlock {
    /// Where the bindings apply, as a path of contexts from the outside in (`["picker", "project_picker"]`), or the
    /// innermost alone (`["project_picker"]`). Absent: anywhere in the window. The deepest context wins.
    #[serde(default)]
    context: Vec<ContextName>,
    /// The devices the block applies to: `mac`, `mobile`, `iphone`, or `ipad`. Absent: every device.
    #[serde(default)]
    device: Option<BlockDevice>,
    /// Key sequences to actions. A chord is modifiers (`control`, `option`, `shift`, `command`) and one key named by
    /// its US-layout position, joined by `+` (`command+k`, `shift+command+left_bracket`); a sequence is chords
    /// separated by spaces (`command+j n`).
    #[serde(default)]
    bindings: IndexMap<String, Binding>,
}

impl TryFrom<RawBlock> for KeymapBlock {
    type Error = String;

    /// Each key parsed and written back canonically (a key written twice in two forms is refused), and a table of row
    /// kinds only where the block's innermost context has those kinds.
    fn try_from(raw: RawBlock) -> Result<Self, String> {
        let kinds = raw.context.last().map_or(&[][..], |context| context.row_kinds());
        let innermost = raw.context.last().map(|context| context.as_str());
        check_path(&raw.context)?;
        let mut bindings = IndexMap::new();
        for (key, binding) in raw.bindings {
            let sequence: KeySequence = key.parse().map_err(|e: ChordError| format!("{key:?}: {e}"))?;
            let canonical = sequence.to_string();
            // Every action it names must run where the block applies.
            let actions: Vec<&ActionName> = match &binding {
                Binding::Every(KeyAction::Action(action)) => vec![action],
                Binding::Every(KeyAction::Off) => Vec::new(),
                Binding::PerKind(per_kind) => per_kind
                    .values()
                    .filter_map(|action| match action {
                        KeyAction::Action(action) => Some(action),
                        KeyAction::Off => None,
                    })
                    .collect(),
            };
            if let Some(outside) = actions.iter().find(|action| !action.runs_in(innermost)) {
                return Err(format!(
                    "{canonical:?}: {outside} runs only in {}, and this block applies in {}",
                    outside.context(),
                    innermost.unwrap_or("the whole window (no context)")
                ));
            }
            match &binding {
                Binding::Every(_) => {}
                Binding::PerKind(per_kind) => {
                    if kinds.is_empty() {
                        return Err(format!(
                            "{canonical:?}: a table of row kinds needs a context whose rows come in kinds ({})",
                            ROW_KINDS
                                .iter()
                                .map(|(context, _)| *context)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    if let Some(kind) = per_kind.keys().find(|kind| !kinds.contains(&kind.as_str())) {
                        return Err(format!(
                            "{canonical:?}: {:?} isn't a row kind here; one of {}",
                            kind.as_str(),
                            kinds.join(", ")
                        ));
                    }
                }
            }
            if bindings.insert(canonical.clone(), binding).is_some() {
                return Err(format!("{canonical:?} is bound twice in one block"));
            }
        }
        Ok(KeymapBlock {
            context: raw.context,
            device: raw.device,
            bindings,
        })
    }
}

/// A block's context path must name each context from the outside in: every one inside the one before it.
fn check_path(path: &[ContextName]) -> Result<(), String> {
    let mut outer: Option<&str> = None;
    for context in path {
        let parent = CONTEXT_TREE
            .iter()
            .find(|(name, _)| *name == context.as_str())
            .and_then(|(_, parent)| *parent);
        // A context directly in the window may start a path; one deeper may also be named alone.
        let fits = match outer {
            None => true,
            Some(outer) => parent == Some(outer),
        };
        if !fits {
            return Err(format!(
                "context {:?}: {} isn't inside {}",
                path.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                context.as_str(),
                outer.unwrap_or(WINDOW)
            ));
        }
        outer = Some(context.as_str());
    }
    Ok(())
}

/// `[keyboard]`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyboardGroup {
    /// Blocks of key bindings. The keys you give an action are all it has in that context: they replace its defaults, so
    /// list a default to keep it, and a block for a narrower device replaces a broader one's keys for it. On one key, the
    /// later block wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shortcuts: Vec<KeymapBlock>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::client::ClientFile;

    fn chord(text: &str) -> Result<KeyChord, ChordError> {
        text.parse()
    }

    fn sequence(text: &str) -> Result<String, ChordError> {
        text.parse::<KeySequence>().map(|s| s.to_string())
    }

    #[test]
    fn chords_read_any_order_and_write_one() {
        for text in [
            "shift+command+k",
            "control+option+shift+command+page_down",
            "down",
            "f12",
            "command+left_bracket",
        ] {
            assert_eq!(chord(text).unwrap().to_string(), text);
        }
        assert_eq!(chord("command+shift+k").unwrap().to_string(), "shift+command+k");
        assert_eq!(chord("Command+Shift+K").unwrap().to_string(), "shift+command+k");
        assert_eq!(sequence("command+j   u").unwrap(), "command+j u");
    }

    #[test]
    fn bad_chords_and_sequences_say_why() {
        assert_eq!(chord(""), Err(ChordError::Empty));
        assert_eq!(chord("command+kk"), Err(ChordError::UnknownName("kk".into())));
        assert_eq!(chord("cmd+k"), Err(ChordError::UnknownName("cmd".into())));
        assert_eq!(chord("f21"), Err(ChordError::UnknownName("f21".into())));
        assert_eq!(
            chord("command+command+k"),
            Err(ChordError::RepeatedModifier(Modifier::Command))
        );
        assert_eq!(chord("shift+command"), Err(ChordError::MissingKey));
        assert_eq!(chord("k+command"), Err(ChordError::KeyNotLast("k".into())));
        assert_eq!(chord("command+a+b"), Err(ChordError::KeyNotLast("a".into())));
        assert_eq!(sequence("   "), Err(ChordError::EmptySequence));
        assert_eq!(sequence("command+j uu"), Err(ChordError::UnknownName("uu".into())));
    }

    fn parse(text: &str) -> Result<ClientFile, toml::de::Error> {
        toml::from_str(text)
    }

    #[test]
    fn blocks_parse_with_every_field() {
        let file = parse(
            "[[keyboard.shortcuts]]\nbindings = { \"command+k\" = \"app.open_command_palette\", \"command+p\" = false }\n\n\
             [[keyboard.shortcuts]]\ncontext = [\"conversation\"]\ndevice = \"ipad\"\n\
             bindings = { \"Command+J u\" = \"app.stop_session\" }\n",
        )
        .unwrap();
        let blocks = file.keyboard.shortcuts;
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].context.is_empty() && blocks[0].device.is_none());
        assert_eq!(
            blocks[0].bindings.get("command+p"),
            Some(&Binding::Every(KeyAction::Off))
        );
        assert_eq!(blocks[1].context[0].as_str(), "conversation");
        assert_eq!(blocks[1].device, Some(BlockDevice::Ipad));
        // The key reads back canonically.
        assert!(matches!(
            blocks[1].bindings.get("command+j u"),
            Some(Binding::Every(KeyAction::Action(_)))
        ));
        // Multi-line inline tables (TOML 1.1).
        let multiline = parse(
            "[[keyboard.shortcuts]]\nbindings = {\n  j = \"app.select_next_session\",\n  k = \"app.select_previous_session\",\n}\n",
        );
        assert!(multiline.is_ok(), "{multiline:?}");
    }

    #[test]
    fn a_picker_with_row_kinds_binds_a_key_per_kind() {
        let file = parse(
            "[[keyboard.shortcuts]]\ncontext = [\"picker\", \"project_picker\"]\n\
             bindings = { return = { project = \"project_picker.choose_project\", folder = false }, \"command+c\" = \"project_picker.copy_absolute_path\" }\n",
        )
        .unwrap();
        let block = &file.keyboard.shortcuts[0];
        let Some(Binding::PerKind(kinds)) = block.bindings.get("return") else {
            panic!("{block:?}");
        };
        let names: Vec<(&str, KeyAction)> = kinds.iter().map(|(k, a)| (k.as_str(), a.clone())).collect();
        assert_eq!(
            names,
            [
                (
                    "project",
                    KeyAction::Action(ActionName::parse("project_picker.choose_project").unwrap())
                ),
                ("folder", KeyAction::Off)
            ]
        );
        assert!(matches!(block.bindings.get("command+c"), Some(Binding::Every(_))));
        // It's written back as a table.
        let json = serde_json::to_value(block).unwrap();
        assert_eq!(
            json["bindings"]["return"],
            serde_json::json!({"project": "project_picker.choose_project", "folder": false})
        );
    }

    /// A key flags with one of the user's kinds, whichever the host file has; the name comes back as written.
    #[test]
    fn a_key_names_a_flag_by_its_key() {
        let bind = |action: &str| {
            parse(&format!(
                "[[keyboard.shortcuts]]\nbindings = {{ \"command+1\" = \"{action}\" }}\n"
            ))
        };
        let file = bind("app.flag_session_as.on_hold").unwrap();
        assert_eq!(
            serde_json::to_value(&file.keyboard.shortcuts[0]).unwrap()["bindings"]["command+1"],
            "app.flag_session_as.on_hold"
        );
        for bad in [
            "app.flag_session_as.",
            "app.flag_session_as",
            "app.flag_session_as.On Hold",
        ] {
            assert!(bind(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_table_of_kinds_needs_a_context_with_those_kinds() {
        for (text, says) in [
            (
                "[[keyboard.shortcuts]]\ncontext = [\"picker\", \"worker_picker\"]\nbindings = { return = { project = \"worker_picker.open_prompt\" } }\n",
                "needs a context whose rows come in kinds",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"picker\"]\nbindings = { return = { project = \"picker.show_actions\" } }\n",
                "needs a context whose rows come in kinds",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"project_picker\"]\nbindings = { return = { new = \"project_picker.choose_project\" } }\n",
                "\"new\" isn't a row kind here",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"tracker_picker\"]\nbindings = { return = { done = \"tracker_picker.start_item_session\" } }\n",
                "done",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"tracker_picker\"]\nbindings = { return = { new = \"fly\" } }\n",
                "fly",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"tracker_picker\"]\nbindings = { return = {} }\n",
                "empty",
            ),
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains(says), "{text}: {error}");
        }
    }

    #[test]
    fn bad_blocks_say_why() {
        for (text, says) in [
            ("[[keyboard.shortcuts]]\ncontext = [\"chat\"]\n", "chat"),
            ("[[keyboard.shortcuts]]\ncontext = [\"app\"]\n", "app"),
            ("[[keyboard.shortcuts]]\ndevice = \"tv\"\n", "tv"),
            ("[[keyboard.shortcuts]]\ndevice = \"default\"\n", "default"),
            (
                "[[keyboard.shortcuts]]\nbindings = { \"cmd+k\" = \"app.start_session\" }\n",
                "cmd",
            ),
            (
                "[[keyboard.shortcuts]]\nbindings = { \"command+k\" = \"fly\" }\n",
                "fly",
            ),
            ("[[keyboard.shortcuts]]\nbindings = { \"command+k\" = true }\n", "true"),
            ("[[keyboard.shortcuts]]\nwhen = \"x\"\n", "when"),
            // `override` is gone: a leftover is an unknown key like any other.
            ("[[keyboard.shortcuts]]\noverride = true\n", "override"),
            (
                "[[keyboard.shortcuts]]\nbindings = { \"command+shift+k\" = \"app.start_session\", \"shift+command+k\" = false }\n",
                "twice",
            ),
            ("[keyboard]\nnew_session = \"command+n\"\n", "new_session"),
            // An old name isn't one any more.
            (
                "[[keyboard.shortcuts]]\nbindings = { \"command+k\" = \"new_session\" }\n",
                "new_session",
            ),
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains(says), "{text}: {error}");
        }
    }

    /// An action runs in its context or any inside it: a block elsewhere can't bind it, and says where it runs.
    #[test]
    fn an_action_is_bound_only_where_it_runs() {
        for text in [
            "[[keyboard.shortcuts]]\nbindings = { j = \"app.select_next_session\" }\n",
            "[[keyboard.shortcuts]]\ncontext = [\"session_list\"]\nbindings = { j = \"app.select_next_session\" }\n",
            "[[keyboard.shortcuts]]\ncontext = [\"picker\", \"project_picker\"]\nbindings = { \"command+k\" = \"picker.show_actions\" }\n",
            "[[keyboard.shortcuts]]\ncontext = [\"project_picker\"]\nbindings = { return = \"project_picker.toggle_folder\" }\n",
            "[[keyboard.shortcuts]]\ncontext = [\"new_session_prompt\"]\nbindings = { \"command+b\" = \"conversation.scroll_to_bottom\" }\n",
        ] {
            assert!(parse(text).is_ok(), "{text}: {:?}", parse(text));
        }
        for (text, says) in [
            (
                "[[keyboard.shortcuts]]\nbindings = { return = \"project_picker.toggle_folder\" }\n",
                "project_picker.toggle_folder runs only in project_picker, and this block applies in the whole window",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"tracker_picker\"]\nbindings = { return = \"project_picker.toggle_folder\" }\n",
                "runs only in project_picker, and this block applies in tracker_picker",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"conversation\"]\nbindings = { \"command+m\" = \"prompt.change_model\" }\n",
                "runs only in prompt",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"project_picker\"]\nbindings = { return = { project = \"tracker_picker.start_item_session\" } }\n",
                "runs only in tracker_picker",
            ),
            (
                "[[keyboard.shortcuts]]\ncontext = [\"conversation\", \"project_picker\"]\n",
                "project_picker isn't inside conversation",
            ),
        ] {
            let error = parse(text).unwrap_err().to_string();
            assert!(error.contains(says), "{text}: {error}");
        }
        // Every action says what it does, and its prefix is a context or the window.
        for name in ACTIONS {
            let action = ActionName::parse(name).unwrap();
            assert!(!action.description().is_empty(), "{name}");
            assert!(
                action.context() == WINDOW || CONTEXTS.contains(&action.context()),
                "{name}: {}",
                action.context()
            );
        }
    }
}
