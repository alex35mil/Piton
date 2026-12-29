//! A skill the user sent as a command, read back from the message the agent got: what the user typed. Two things put a
//! skill in a message. The `skill-commands` extension (`pi/extensions/__lib/skill-commands.ts`) sends the user's text with a
//! line naming the skill; `pi/tests/fixtures/skill-requests.json` holds the cases both sides check. pi's own expansion of
//! `/skill:<name>`, in conversations from before that extension and from pi run without it, puts the skill's whole text there.
//!
//! The session view, the search index, and what agents read of a conversation all use [`typed`].

use std::{borrow::Cow, sync::LazyLock};

use regex_lite::Regex;

/// The extension's line: the skill, its command when another command has its short name, and its file when the model isn't
/// told about it.
const LINE: &str = r"Use the (?<name>\S+) skill(?<full> \(/skill:\S+\))?(?:: read [^\n]+)?\.";

/// The line alone, or before a request that starts like a command.
static LEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\A{LINE}(?:\z|\n\n(?<text>/(?s:.*))|(?<hints>\n\n\[Image (?s:.*)))\z"
    ))
    .expect("the request's pattern")
});
/// The line after the request: the message's last, or before the image hints pi appends.
static TRAILING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\A(?<text>(?s:.+?))\n\n{LINE}(?<hints>\n\n\[Image (?s:.*))?\z"
    ))
    .expect("the request's pattern")
});

/// What pi itself puts in place of `/skill:<name> <text>`: the skill's whole text, then the user's.
static EXPANDED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\A<skill name="(?<name>[^"]+)" location="[^"]+">\n(?s:.*?)\n</skill>(?:\n\n(?<text>(?s:.+)))?\z"#)
        .expect("the skill block's pattern")
});

/// `text`, a user message without its chat's stamp, as the user typed it: a skill by its command.
pub fn typed(text: &str) -> Cow<'_, str> {
    if let Some(found) = LEADING.captures(text).or_else(|| TRAILING.captures(text)) {
        let prefix = match found.name("full") {
            Some(_) => "/skill:",
            None => "/",
        };
        return Cow::Owned(command(prefix, &found));
    }
    match EXPANDED.captures(text) {
        Some(found) => Cow::Owned(command("/skill:", &found)),
        None => Cow::Borrowed(text),
    }
}

fn command(prefix: &str, found: &regex_lite::Captures) -> String {
    let part = |name| found.name(name).map_or("", |m| m.as_str());
    let space = match part("text") {
        "" => "",
        _ => " ",
    };
    format!("{prefix}{}{space}{}{}", part("name"), part("text"), part("hints"))
}

/// The cases the extension's tests check too: what's typed, and what the agent gets for it.
#[cfg(test)]
pub fn cases() -> Vec<(String, String)> {
    #[derive(serde::Deserialize)]
    struct Case {
        typed: String,
        sent: String,
    }
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../../pi/tests/fixtures/skill-requests.json")).unwrap();
    assert!(!cases.is_empty());
    cases.into_iter().map(|case| (case.typed, case.sent)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_the_extension_writes() {
        for (command, sent) in cases() {
            assert_eq!(typed(&sent), command);
            let hints = "\n\n[Image 1: resized to 800x600]";
            assert_eq!(typed(&format!("{sent}{hints}")), format!("{command}{hints}"));
        }
    }

    #[test]
    fn reads_back_pi_s_own_expansion() {
        let block =
            "<skill name=\"task\" location=\"/s/SKILL.md\">\nReferences are relative to /s.\n\n# Task\n</skill>";
        assert_eq!(typed(block), "/skill:task");
        assert_eq!(
            typed(&format!("{block}\n\n#12 Fix\nlogin")),
            "/skill:task #12 Fix\nlogin"
        );
    }

    #[test]
    fn leaves_other_text_alone() {
        for text in [
            "",
            "/task go",
            "about <skill name",
            "Use the task skill. Then stop.",
            "Use the task skill.\n\nand more",
            "a\nUse the task skill.",
        ] {
            assert_eq!(typed(text), text);
        }
    }
}
