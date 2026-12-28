//! What something points at in what the user or an agent looks at: a comment on a preview today; an agent's action and a
//! walkthrough's step are to use the same. An element where the content knows its elements, otherwise a position.
//!
//! A target is read from a page an agent wrote, so its words are the page's: [`Target::checked`] cuts them to one short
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
    /// A point of the page, in its CSS pixels from its top left corner.
    Position {
        x: f64,
        y: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    /// Its HTML tag, lowercase.
    pub tag: String,
    /// Its ARIA role, given or its tag's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// What assistive technology calls it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_id: Option<String>,
    /// The start of its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A CSS selector only it matched when it was pointed at.
    pub selector: String,
    pub bounds: Bounds,
}

/// Where an element was in the page, in its CSS pixels.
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
                tag: line(&element.tag, KIND_LIMIT),
                role: words(element.role, KIND_LIMIT),
                name: words(element.name, WORDS_LIMIT),
                test_id: words(element.test_id, WORDS_LIMIT),
                text: words(element.text, WORDS_LIMIT),
                selector: line(&element.selector, SELECTOR_LIMIT),
                bounds: element.bounds,
            }),
            position @ Target::Position { .. } => position,
        }
    }

    /// It in words, for an agent.
    pub fn described(&self) -> String {
        match self {
            Target::Element(element) => {
                let kind = element.role.as_ref().unwrap_or(&element.tag);
                let called = match (&element.name, &element.text) {
                    (Some(name), _) => format!("{kind} {}", quoted(name)),
                    (None, Some(text)) => format!("{kind} with the text {}", quoted(text)),
                    (None, None) => kind.clone(),
                };
                let test_id = element.test_id.as_ref().map(|id| format!("test id {}", code(id)));
                let found: Vec<String> = [Some(format!("selector {}", code(&element.selector))), test_id]
                    .into_iter()
                    .flatten()
                    .collect();
                format!("{called} ({})", found.join(", "))
            }
            Target::Position { x, y } => format!("the point {x:.0}, {y:.0} of the page"),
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
        let mut value = json!({"kind": "element", "tag": "div", "selector": "#a > div:nth-of-type(2)",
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
            Target::Position { x: 12.4, y: 300.0 }.described(),
            "the point 12, 300 of the page"
        );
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
        let position = json!({"kind": "position", "x": 1.0, "y": 2.0});
        let target: Target = serde_json::from_value(position.clone()).unwrap();
        assert_eq!(serde_json::to_value(&target).unwrap(), position);
        let bare = serde_json::to_value(element(json!({}))).unwrap();
        assert!(bare.get("role").is_none() && bare.get("name").is_none());
        assert_eq!(bare["kind"], "element");
    }
}
