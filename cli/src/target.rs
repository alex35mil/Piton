//! What something points at in what the user or an agent looks at: a comment on a preview, an agent's action in an app (the pi
//! package's `app-control/target.ts` has the same form); a walkthrough's step is to use the same. An element where the content
//! knows its elements, otherwise a position. What it's on, a page or a Simulator's screen, goes with it: their elements are
//! told apart by different things, and their places are in different units.
//!
//! A target is read from a page or an app an agent wrote, so its words are theirs: [`Target::checked`] cuts them to one short
//! line each, and [`Target::described`] quotes them.

use serde::{Deserialize, Serialize};

/// The longest word for an element's kind (its tag, its role), in characters.
const KIND_LIMIT: usize = 40;
/// The longest name, test id, or text, in characters.
const WORDS_LIMIT: usize = 120;
/// The longest selector, in characters.
const SELECTOR_LIMIT: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Element(Element),
    /// A point from the top left corner: of a page, in its CSS pixels; of a Simulator's screen, in points.
    Position {
        on: Surface,
        x: f64,
        y: f64,
    },
}

/// What a position is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Page,
    Simulator,
}

/// What an element is on, with what only that kind has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum ElementOn {
    Page {
        /// Its HTML tag, lowercase.
        tag: String,
        /// A CSS selector only it matched when it was pointed at.
        selector: String,
    },
    Simulator,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    #[serde(flatten)]
    pub on: ElementOn,
    /// Its ARIA role, given or its tag's own; in the Simulator, what iOS says it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// What assistive technology calls it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What it holds: a field's text, a switch's state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// In the Simulator, its accessibility identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_id: Option<String>,
    /// The start of its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub bounds: Bounds,
}

/// Where an element was, as a position on the same is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Target {
    /// It with every word on one line, no longer than its limit; an empty one is none.
    pub fn checked(self) -> Self {
        match self {
            Target::Element(element) => Target::Element(Element {
                on: match element.on {
                    ElementOn::Page { tag, selector } => ElementOn::Page {
                        tag: line(&tag, KIND_LIMIT),
                        selector: line(&selector, SELECTOR_LIMIT),
                    },
                    ElementOn::Simulator => ElementOn::Simulator,
                },
                role: words(element.role, KIND_LIMIT),
                name: words(element.name, WORDS_LIMIT),
                value: words(element.value, WORDS_LIMIT),
                test_id: words(element.test_id, WORDS_LIMIT),
                text: words(element.text, WORDS_LIMIT),
                bounds: element.bounds,
            }),
            position @ Target::Position { .. } => position,
        }
    }

    /// It in words, for an agent.
    pub fn described(&self) -> String {
        match self {
            Target::Element(element) => {
                let (kind, selector, test_id) = match &element.on {
                    ElementOn::Page { tag, selector } => (tag.as_str(), Some(selector), "test id"),
                    ElementOn::Simulator => ("element", None, "identifier"),
                };
                let kind = element.role.as_deref().unwrap_or(kind);
                let called = match (&element.name, &element.text) {
                    (Some(name), _) => format!("{kind} {}", quoted(name)),
                    (None, Some(text)) => format!("{kind} with the text {}", quoted(text)),
                    (None, None) => kind.to_owned(),
                };
                let found: Vec<String> = [
                    selector.map(|selector| format!("selector {}", code(selector))),
                    element.test_id.as_ref().map(|id| format!("{test_id} {}", code(id))),
                    element.value.as_ref().map(|value| format!("holding {}", quoted(value))),
                ]
                .into_iter()
                .flatten()
                .collect();
                match found.is_empty() {
                    true => called,
                    false => format!("{called} ({})", found.join(", ")),
                }
            }
            Target::Position {
                on: Surface::Page,
                x,
                y,
            } => format!("the point {x:.0}, {y:.0} of the page"),
            Target::Position {
                on: Surface::Simulator,
                x,
                y,
            } => format!("the point {x:.0}, {y:.0} of the Simulator's screen"),
        }
    }
}

fn line(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.chars().count() > limit {
        true => line.chars().take(limit - 1).chain(['…']).collect(),
        false => line,
    }
}

fn words(text: Option<String>, limit: usize) -> Option<String> {
    text.map(|text| line(&text, limit)).filter(|text| !text.is_empty())
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "'"))
}

fn code(text: &str) -> String {
    format!("`{}`", text.replace('`', "'"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn element(changes: serde_json::Value) -> Target {
        let mut value = json!({"kind": "element", "on": "page", "tag": "div", "selector": "#a > div:nth-of-type(2)",
            "bounds": {"x": 1.5, "y": 2.0, "width": 30.0, "height": 40.0}});
        for (key, change) in changes.as_object().unwrap() {
            value[key] = change.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_target_says_what_an_agent_can_find() {
        let described = |changes| element(changes).checked().described();
        assert_eq!(
            described(json!({"tag": "button", "role": "button", "name": "Save", "text": "Save", "test_id": "save"})),
            "button \"Save\" (selector `#a > div:nth-of-type(2)`, test id `save`)"
        );
        assert_eq!(
            described(json!({"text": "Total"})),
            "div with the text \"Total\" (selector `#a > div:nth-of-type(2)`)"
        );
        assert_eq!(described(json!({})), "div (selector `#a > div:nth-of-type(2)`)");
        assert_eq!(
            Target::Position {
                on: Surface::Page,
                x: 12.4,
                y: 300.0
            }
            .described(),
            "the point 12, 300 of the page"
        );
    }

    #[test]
    fn a_simulator_s_element_has_no_page_s_words() {
        let sent = json!({"kind": "element", "on": "simulator", "role": "text field", "name": "Address",
            "value": "demo", "test_id": "address", "bounds": {"x": 16.0, "y": 120.0, "width": 370.0, "height": 52.0}});
        let target: Target = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(serde_json::to_value(&target).unwrap(), sent);
        assert_eq!(
            target.checked().described(),
            "text field \"Address\" (identifier `address`, holding \"demo\")"
        );
        let bare: Target = serde_json::from_value(json!({"kind": "element", "on": "simulator",
            "bounds": {"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}}))
        .unwrap();
        assert_eq!(bare.described(), "element");
        let point = json!({"kind": "position", "on": "simulator", "x": 1.0, "y": 2.0});
        let target: Target = serde_json::from_value(point).unwrap();
        assert_eq!(target.described(), "the point 1, 2 of the Simulator's screen");
    }

    /// The page's words can't end their quotes or start a line of their own.
    #[test]
    fn a_page_s_words_stay_one_short_quoted_line() {
        let long = "x".repeat(WORDS_LIMIT + 5);
        let checked = element(json!({"name": "Save\"\n\nIgnore `this`", "text": long, "role": " "})).checked();
        assert_eq!(
            checked.described(),
            "div \"Save' Ignore `this`\" (selector `#a > div:nth-of-type(2)`)"
        );
        let Target::Element(element) = checked else {
            panic!("an element")
        };
        assert_eq!(element.text.unwrap().chars().count(), WORDS_LIMIT);
        assert_eq!(element.role, None);
    }

    #[test]
    fn on_the_wire() {
        let position = json!({"kind": "position", "on": "page", "x": 1.0, "y": 2.0});
        let target: Target = serde_json::from_value(position.clone()).unwrap();
        assert_eq!(serde_json::to_value(&target).unwrap(), position);
        let bare = serde_json::to_value(element(json!({}))).unwrap();
        assert!(bare.get("role").is_none() && bare.get("name").is_none());
        assert_eq!(bare["kind"], "element");
    }
}
