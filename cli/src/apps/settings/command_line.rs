//! A command (`pi.command`, `pi.args`, an integration's `command`) as the apps show and change it: one line, as typed in
//! a terminal, never the file's list of arguments. This is where the two forms meet.
//!
//! Words are split at spaces; quotes and backslashes keep a space or a quote in one, as a shell reads them. Nothing else
//! of a shell's applies (no variables, no pipes, no comments): the program is started directly.

use serde_json::{Value, json};

use super::SetError;

/// The file's arguments as one line; a value that isn't a list of text is left as it is.
pub(super) fn shown(arguments: &Value) -> Value {
    let words: Option<Vec<String>> = arguments
        .as_array()
        .and_then(|items| items.iter().map(|item| item.as_str().map(word)).collect());
    match words {
        Some(words) => json!(words.join(" ")),
        None => arguments.clone(),
    }
}

/// The apps' line in the file's form.
pub(super) fn written(key: &str, line: &Value) -> Result<Value, SetError> {
    let line = line.as_str().ok_or_else(|| SetError::WrongType {
        key: key.into(),
        expected: "a command line",
    })?;
    match split(line) {
        Some(words) => Ok(json!(words)),
        None => Err(SetError::WrongType {
            key: key.into(),
            expected: "a command line with every quote closed",
        }),
    }
}

/// `argument` as [`split`] reads it back: as it is, or quoted when it's empty or has a space, a quote, or a backslash.
fn word(argument: &str) -> String {
    let special = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '\\');
    if !argument.is_empty() && !argument.contains(special) {
        return argument.to_string();
    }
    match argument.contains('\'') {
        false => format!("'{argument}'"),
        true => format!("\"{}\"", argument.replace('\\', "\\\\").replace('"', "\\\"")),
    }
}

/// The words of `line`; `None` when a quote isn't closed or nothing follows a backslash.
fn split(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    // The word being read; `Some("")` once a quote opened, so `''` is an empty one.
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_splits_as_a_shell_reads_it() {
        for (line, words) in [
            ("pi", vec!["pi"]),
            ("  mise   x -- pi ", vec!["mise", "x", "--", "pi"]),
            (
                r#"~/bin/pi --name "two words""#,
                vec!["~/bin/pi", "--name", "two words"],
            ),
            (r"a\ b 'it is' --x='1 2'", vec!["a b", "it is", "--x=1 2"]),
            (r#""say \"hi\" \n" '\'"#, vec![r#"say "hi" \n"#, r"\"]),
            ("pi '' #not-a-comment $HOME", vec!["pi", "", "#not-a-comment", "$HOME"]),
            ("", vec![]),
        ] {
            assert_eq!(split(line).unwrap(), words, "{line}");
        }
        for open in ["pi 'x", "pi \"x", "pi x\\"] {
            assert_eq!(split(open), None, "{open}");
            assert!(written("pi.command", &json!(open)).is_err());
        }
    }

    /// What's shown can be sent back, whatever the arguments hold.
    #[test]
    fn a_shown_line_is_written_as_it_was() {
        let arguments = json!([
            "~/bin/pi",
            "",
            "two words",
            "it's",
            r#"a "b" 'c' \d"#,
            r"C:\x",
            "tab\there",
            "--a=b"
        ]);
        let line = shown(&arguments);
        assert_eq!(written("pi.args", &line).unwrap(), arguments, "{line}");
        assert_eq!(shown(&json!(["mise", "x", "--", "~/pi"])), json!("mise x -- ~/pi"));
        assert_eq!(shown(&json!([])), json!(""));
    }
}
