//! The stamp the chat extension puts on a chat's user message (`pi/extensions/chat/stamp.ts`): `[date time offset, gap
//! since the last message]`, as the message's first line, or its last line on a slash command (pi expands the command
//! after the stamp, so the stamp ends the command's arguments, before any image hints pi appends after a blank line).
//! The stamp is for the agent: pi keeps it in the message, and the daemon takes it out wherever it shows or matches what
//! the user typed. This module is the daemon's only reader of its format; `pi/tests/fixtures/chat-stamps.json` holds
//! the cases both sides check.

use std::sync::LazyLock;

use regex_lite::Regex;

/// The stamp's line, as `stamp.ts` writes it.
const STAMP: &str = r"\[\d{4}-\d{2}-\d{2} \d{2}:\d{2} [+-]\d{2}:\d{2}, [^\]\n]*\]";

static LEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"\A{STAMP}\n")).expect("the stamp's pattern"));
/// A trailing stamp: the message's end, or the line before pi's image hints (after a blank line).
static TRAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\n{STAMP}(\z|\n\n)")).expect("the stamp's pattern"));

/// `text` without its stamp: what the user typed (a slash command as pi expanded it). Text with no stamp is returned
/// as it is.
pub fn unstamped(text: &str) -> String {
    if let Some(found) = LEADING.find(text) {
        return text[found.end()..].to_string();
    }
    // The last one: an earlier match would be inside what was typed or expanded.
    match TRAILING.find_iter(text).last() {
        Some(found) => {
            let rest = &text[found.end()..];
            match rest.is_empty() {
                true => text[..found.start()].to_string(),
                false => format!("{}\n\n{rest}", &text[..found.start()]),
            }
        }
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases both sides check: `pi/tests/chat.test.ts` stamps each `typed` text into `stamped` (those `by` the
    /// extension) and matches its stamp with the same pattern; here each `stamped` reads back as `typed`.
    #[derive(serde::Deserialize)]
    struct Fixture {
        pattern: String,
        cases: Vec<Case>,
    }

    #[derive(serde::Deserialize)]
    struct Case {
        stamped: String,
        typed: String,
    }

    fn fixture() -> Fixture {
        serde_json::from_str(include_str!("../../../pi/tests/fixtures/chat-stamps.json")).unwrap()
    }

    #[test]
    fn reads_the_extension_s_pattern() {
        assert_eq!(fixture().pattern, STAMP);
    }

    #[test]
    fn takes_out_the_stamps_the_extension_writes() {
        let cases = fixture().cases;
        assert!(!cases.is_empty());
        for case in cases {
            assert_eq!(unstamped(&case.stamped), case.typed, "{:?}", case.stamped);
        }
    }

    #[test]
    fn leaves_text_without_a_stamp_alone() {
        for text in [
            "hello",
            "[not a stamp]\nhi",
            "",
            "a\n[2026-12-14 15:20 +03:00, 2 h since the last message] b",
        ] {
            assert_eq!(unstamped(text), text);
        }
    }
}
