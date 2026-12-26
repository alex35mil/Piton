//! How code travels to the apps: its text as one string, and what its runs are as packed bytes beside it. A run as a JSON
//! object of its own took many times its text's room, and most of the time a large file took to open.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Serialize, Serializer, ser::SerializeStruct};

use super::{Highlighted, Mark, Meaning};

/// `{text, runs?}`. `text` has every line, each ended by `\n`. `runs` is base64 of three bytes a run, in the text's
/// order: its length in UTF-16 units (two bytes, little-endian), then its meaning ([`code`]). A line's runs cover it
/// without its `\n`; an empty line has none. Left out when no run has a meaning.
impl Serialize for Highlighted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let runs = || self.lines.iter().flatten();
        let mut text = String::with_capacity(runs().map(|run| run.text.len()).sum::<usize>() + self.lines.len());
        for line in &self.lines {
            text.extend(line.iter().map(|run| run.text.as_str()));
            text.push('\n');
        }
        let packed = runs().any(|run| run.meaning.is_some()).then(|| {
            let mut bytes = Vec::new();
            for run in runs() {
                for length in lengths(&run.text) {
                    bytes.extend(length.to_le_bytes());
                    bytes.push(code(run.meaning));
                }
            }
            STANDARD.encode(bytes)
        });
        let mut fields = serializer.serialize_struct("Highlighted", 1 + usize::from(packed.is_some()))?;
        fields.serialize_field("text", &text)?;
        match &packed {
            Some(runs) => fields.serialize_field("runs", runs)?,
            None => fields.skip_field("runs")?,
        }
        fields.end()
    }
}

/// A run's meaning as a byte: 0 is plain, then the meanings from 1 in [`Meaning`]'s order, which is the apps'
/// `CodeMeaning`'s too (the `code.json` fixture has them all).
fn code(meaning: Option<Meaning>) -> u8 {
    meaning.map_or(0, |meaning| meaning as u8 + 1)
}

/// `text`'s length in UTF-16 units, in parts that each fit two bytes and never split a character.
fn lengths(text: &str) -> Vec<u16> {
    let mut lengths = Vec::with_capacity(1);
    let mut length = 0u16;
    for c in text.chars() {
        let units = c.len_utf16() as u16;
        length = length.checked_add(units).unwrap_or_else(|| {
            lengths.push(length);
            units
        });
    }
    if length > 0 {
        lengths.push(length);
    }
    lengths
}

/// Marks as base64 of three little-endian 32-bit numbers each: the line, and the part's start and end.
pub(super) fn marks<S: Serializer>(marks: &[Mark], serializer: S) -> Result<S::Ok, S::Error> {
    let bytes: Vec<u8> = marks
        .iter()
        .flat_map(|mark| [mark.line, mark.start, mark.end])
        .flat_map(|number| (number as u32).to_le_bytes())
        .collect();
    serializer.serialize_str(&STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::code::Run;

    fn bytes(value: &Value) -> Vec<u8> {
        STANDARD.decode(value.as_str().unwrap()).unwrap()
    }

    #[test]
    fn text_is_one_string_with_its_runs_beside_it() {
        let run = |text: &str, meaning| Run {
            text: text.into(),
            meaning,
        };
        let code = Highlighted {
            lines: vec![
                vec![run("fn", Some(Meaning::Keyword)), run(" é👋", None)],
                vec![],
                vec![run("// x", Some(Meaning::Comment))],
            ],
        };
        let value = serde_json::to_value(&code).unwrap();
        assert_eq!(value["text"], "fn é👋\n\n// x\n");
        // The emoji is two UTF-16 units.
        assert_eq!(bytes(&value["runs"]), [2, 0, 1, 4, 0, 0, 4, 0, 11]);
    }

    #[test]
    fn plain_code_is_only_its_text() {
        let plain = |code: &str| serde_json::to_value(Highlighted::plain(code)).unwrap();
        assert_eq!(plain("a\n\nb"), json!({"text": "a\n\nb\n"}));
        assert_eq!(plain(""), json!({"text": ""}), "no lines");
        assert_eq!(plain("\n"), json!({"text": "\n"}), "one empty line");
    }

    #[test]
    fn a_long_run_is_split_between_characters() {
        assert_eq!(lengths(&"a".repeat(65_536)), [65_535, 1]);
        assert_eq!(lengths(&format!("a{}", "👋".repeat(32_768))), [65_535, 2]);
        assert_eq!(lengths(""), [0u16; 0]);
    }
}
