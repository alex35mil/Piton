//! The words a session shows for its status ([`StatusLabels`]), which the user may change in the host file
//! ([`StatusLabelsTable`], `[sessions.status_labels]`). Only what the apps show: agents, workflow tools, and logs keep
//! Piton's names. A session's status is where its work stands when that shows (`relations::ShownStage`), else what its
//! agent is doing.

use serde::{Deserialize, Serialize};

/// `[sessions.status_labels]`: the words to show in place of Piton's. A key left out keeps Piton's word.
///
/// ```toml
/// [sessions.status_labels]
/// working = "Busy"
/// ready = "Your turn"
/// ```
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct StatusLabelsTable {
    /// A new session for a tracker item, until its workflow starts: `Starting`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting: Option<String>,
    /// The work is being planned: `Planning`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planning: Option<String>,
    /// The work is being done, reviewed, or fixed: `Implementing`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementing: Option<String>,
    /// The agent stopped, and other work has to finish first: `Blocked`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// The result is reviewed and reported: `Ready`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready: Option<String>,
    /// The work is merged or completed: `Shipped`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipped: Option<String>,
    /// The work was given up: `Canceled`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canceled: Option<String>,
    /// The agent runs, on no workflow or on finished work: `Working`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working: Option<String>,
    /// The agent waits for your next message: `Idle`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<String>,
    /// The agent asks you something: `Needs input`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_input: Option<String>,
    /// The session is being stopped: `Stopping`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopping: Option<String>,
    /// No agent runs: `Stopped`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
}

/// The longest label: it shares a card's line with where the session runs.
const MAX: usize = 20;

impl StatusLabelsTable {
    fn entries(&self) -> [(&'static str, &Option<String>); 12] {
        [
            ("starting", &self.starting),
            ("planning", &self.planning),
            ("implementing", &self.implementing),
            ("blocked", &self.blocked),
            ("ready", &self.ready),
            ("shipped", &self.shipped),
            ("canceled", &self.canceled),
            ("working", &self.working),
            ("idle", &self.idle),
            ("needs_input", &self.needs_input),
            ("stopping", &self.stopping),
            ("stopped", &self.stopped),
        ]
    }

    /// Why a label can't be used, if one can't.
    pub fn check(&self) -> Result<(), String> {
        let shown = |text: &str| {
            text.trim() == text && !text.is_empty() && text.chars().count() <= MAX && !text.contains(char::is_control)
        };
        match self
            .entries()
            .into_iter()
            .find(|(_, label)| label.as_deref().is_some_and(|label| !shown(label)))
        {
            Some((key, _)) => Err(format!(
                "sessions.status_labels.{key}: a label is 1 to {MAX} characters on one line"
            )),
            None => Ok(()),
        }
    }

    /// `nearer`'s labels over these.
    pub fn merge(&mut self, nearer: Self) {
        let over = |label: &mut Option<String>, nearer: Option<String>| {
            if nearer.is_some() {
                *label = nearer;
            }
        };
        over(&mut self.starting, nearer.starting);
        over(&mut self.planning, nearer.planning);
        over(&mut self.implementing, nearer.implementing);
        over(&mut self.blocked, nearer.blocked);
        over(&mut self.ready, nearer.ready);
        over(&mut self.shipped, nearer.shipped);
        over(&mut self.canceled, nearer.canceled);
        over(&mut self.working, nearer.working);
        over(&mut self.idle, nearer.idle);
        over(&mut self.needs_input, nearer.needs_input);
        over(&mut self.stopping, nearer.stopping);
        over(&mut self.stopped, nearer.stopped);
    }
}

/// Every status's word, as the apps show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusLabels {
    pub starting: String,
    pub planning: String,
    pub implementing: String,
    pub blocked: String,
    pub ready: String,
    pub shipped: String,
    pub canceled: String,
    pub working: String,
    pub idle: String,
    pub needs_input: String,
    pub stopping: String,
    pub stopped: String,
}

impl StatusLabels {
    pub fn new(table: StatusLabelsTable) -> Self {
        let word = |label: Option<String>, own: &str| label.unwrap_or_else(|| own.to_string());
        StatusLabels {
            starting: word(table.starting, "Starting"),
            planning: word(table.planning, "Planning"),
            implementing: word(table.implementing, "Implementing"),
            blocked: word(table.blocked, "Blocked"),
            ready: word(table.ready, "Ready"),
            shipped: word(table.shipped, "Shipped"),
            canceled: word(table.canceled, "Canceled"),
            working: word(table.working, "Working"),
            idle: word(table.idle, "Idle"),
            needs_input: word(table.needs_input, "Needs input"),
            stopping: word(table.stopping, "Stopping"),
            stopped: word(table.stopped, "Stopped"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_replaces_piton_s_word_and_the_rest_stay() {
        let table: StatusLabelsTable = toml::from_str("working = \"Busy\"\nready = \"Your turn\"").unwrap();
        table.check().unwrap();
        let mut merged = table.clone();
        merged.merge(toml::from_str("ready = \"Yours\"").unwrap());
        let labels = StatusLabels::new(merged);
        assert_eq!(
            (labels.working.as_str(), labels.ready.as_str(), labels.idle.as_str()),
            ("Busy", "Yours", "Idle")
        );
    }

    #[test]
    fn a_label_is_one_short_line() {
        let check = |label: &str| {
            StatusLabelsTable {
                needs_input: Some(label.into()),
                ..StatusLabelsTable::default()
            }
            .check()
        };
        check(&"é".repeat(MAX)).unwrap();
        for wrong in ["", " ", "Asks ", "two\nlines", &"x".repeat(MAX + 1)] {
            let error = check(wrong).unwrap_err();
            assert!(
                error.contains("sessions.status_labels.needs_input"),
                "{wrong:?}: {error}"
            );
        }
        assert!(toml::from_str::<StatusLabelsTable>("phase = \"x\"").is_err());
    }
}
