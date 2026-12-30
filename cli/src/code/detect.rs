//! Telling code from other text, and which language it is, when nothing says so: a text the user pasted. A guess, for how the
//! text is shown; it never changes it.
//!
//! The grammars do most of it ([`Parsed`]): code in a language parses with little in errors, and makes that language's
//! declarations, calls, and blocks, which words and punctuation don't. Shell and YAML read nearly any prose, so they need more
//! signs of their own; Markdown reads all of it and is never named. A text is judged once ([`JUDGED`]): a draft with a paste is
//! saved again with every pause in typing.

use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    ops::ControlFlow,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;
use tree_sitter::{Node, ParseOptions, ParseState, Parser};

use super::{Language, highlight::grammar};

/// What a text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Detected {
    Text,
    /// Code, in `language` when it's one the core has a grammar for.
    Code {
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<Language>,
    },
}

/// How much of a text is judged, whole lines: enough to tell, and quick to parse with every grammar.
const SAMPLE: usize = 8 * 1024;

/// The last texts judged, by their length and hash, and what they are.
static JUDGED: Mutex<VecDeque<((usize, u64), Detected)>> = Mutex::new(VecDeque::new());
const JUDGED_MOST: usize = 256;

pub fn detect(text: &str) -> Detected {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    let key = (text.len(), hasher.finish());
    let judged = || JUDGED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, found)) = judged().iter().find(|(judged, _)| *judged == key) {
        return *found;
    }
    let found = judge(text);
    let mut judged = judged();
    judged.push_back((key, found));
    if judged.len() > JUDGED_MOST {
        judged.pop_front();
    }
    found
}

fn judge(text: &str) -> Detected {
    let sample = sample(text);
    if let Some(language) = json(text).or_else(|| shebang(sample)).or_else(|| yaml(sample)) {
        return Detected::Code {
            language: Some(language),
        };
    }
    if diff(sample) {
        return Detected::Code { language: None };
    }
    // `Owner: Ada` all the way down reads as Python's annotations.
    if prose(sample) || mostly(sample, 0.8, is_key) {
        return Detected::Text;
    }
    match parsed(sample) {
        Some(language) => Detected::Code {
            language: Some(language),
        },
        None if shaped(sample) => Detected::Code { language: None },
        None => Detected::Text,
    }
}

/// Whether many of its lines have words in a row, as sentences do. Code has them in comments, which don't count, and in few
/// other places. Prose about code can read as code to a grammar.
fn prose(text: &str) -> bool {
    const COMMENTS: [&str; 7] = ["//", "/*", "*", "#", "--", "<!--", "\"\"\""];
    let is_word = |word: &str| {
        let word = word.trim_matches(|c: char| ",.:?!'’\"“”".contains(c));
        !word.is_empty() && word.chars().all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '-'))
    };
    mostly(text, 0.3, |line| {
        let line = line.trim_start();
        if COMMENTS.iter().any(|mark| line.starts_with(mark)) {
            return false;
        }
        let mut row = 0;
        line.split_whitespace().any(|word| {
            row = if is_word(word) { row + 1 } else { 0 };
            row >= 5
        })
    })
}

/// The first lines of `text`, up to [`SAMPLE`].
fn sample(text: &str) -> &str {
    if text.len() <= SAMPLE {
        return text;
    }
    let cut = &text[..text.floor_char_boundary(SAMPLE)];
    cut.rfind('\n').map_or(cut, |end| &cut[..end])
}

/// Its lines with something in them.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim_end).filter(|line| !line.is_empty())
}

/// Whether `share` of `text`'s lines or more are as `is` says.
fn mostly(text: &str, share: f64, is: impl Fn(&str) -> bool) -> bool {
    let (mut all, mut found) = (0, 0);
    for line in lines(text) {
        all += 1;
        found += usize::from(is(line));
    }
    all > 0 && f64::from(found as u32) >= share * f64::from(all as u32)
}

/// All of it, read whole; or a piece, by its lines.
fn json(text: &str) -> Option<Language> {
    let trimmed = text.trim();
    let whole = trimmed.starts_with(['{', '[']) && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok();
    let part = |line: &str| {
        let line = line.trim_start();
        let value = line.strip_suffix(',').unwrap_or(line);
        matches!(value, "{" | "}" | "[" | "]" | "{}" | "[]" | "},{")
            || line
                .strip_prefix('"')
                .is_some_and(|rest| rest.contains("\":") || value.ends_with('"'))
    };
    let keys = |line: &str| line.trim_start().starts_with('"') && line.contains("\":");
    let sample = sample(text);
    (whole || (mostly(sample, 0.95, part) && mostly(sample, 0.3, keys))).then_some(Language::Json)
}

/// The language a script's first line names.
fn shebang(text: &str) -> Option<Language> {
    let line = text.lines().next()?.strip_prefix("#!")?;
    let command = line
        .split_whitespace()
        .filter(|word| !word.starts_with('-'))
        .filter_map(|word| word.rsplit('/').next())
        .find(|name| *name != "env")?;
    Language::from_name(command.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'))
}

/// A patch: no grammar, but not prose either.
fn diff(text: &str) -> bool {
    text.starts_with("diff --git ") || lines(text).any(|line| line.starts_with("@@ -") && line[4..].contains(" @@"))
}

/// Whether `line` is a key with or without its value, as YAML has them.
fn is_key(line: &str) -> bool {
    let line = line.trim_start();
    let line = line.strip_prefix("- ").unwrap_or(line);
    line.split_once(':').is_some_and(|(key, value)| {
        !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '"' | '\'' | '$'))
            && (value.is_empty() || value.starts_with(' '))
    })
}

/// Lines that are keys, with at least one value under another key: `Note: …` alone is prose.
fn yaml(text: &str) -> Option<Language> {
    let part = |line: &str| is_key(line) || line.trim_start().starts_with(['#', '-']);
    let nested = lines(text)
        .zip(lines(text).skip(1))
        .any(|(line, next)| is_key(line) && line.ends_with(':') && (next.starts_with(' ') || next.starts_with("- ")));
    // Code has keys too (`case 1:`, an object's), but it ends lines as YAML doesn't.
    let code = lines(text).any(|line| line.ends_with(['{', ';', ',']));
    (nested && !code && mostly(text, 0.5, is_key) && mostly(text, 0.8, part)).then_some(Language::Yaml)
}

/// The languages told by how a text parses. Where two read it equally well the earlier wins: JavaScript is TypeScript too.
const PARSED: [Language; 13] = [
    Language::Rust,
    Language::Swift,
    Language::Go,
    Language::Python,
    Language::Javascript,
    Language::Typescript,
    Language::Tsx,
    Language::Lua,
    Language::C,
    Language::Css,
    Language::Toml,
    Language::Html,
    Language::Bash,
];

/// How long parsing one text may take: what no grammar can read is slow to give up on. Past it, the rest say nothing.
const DEADLINE: Duration = Duration::from_millis(200);

fn parsed(text: &str) -> Option<Language> {
    let deadline = Instant::now() + DEADLINE;
    PARSED
        .into_iter()
        .filter_map(|language| Some((language, Parsed::new(language, text, deadline)?)))
        .filter(|(_, parsed)| parsed.is_code())
        // The first of equals.
        .reduce(|best, next| match next.1.score() > best.1.score() {
            true => next,
            false => best,
        })
        .map(|(language, _)| language)
}

/// How a text reads in one language.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Parsed {
    /// The share of its characters the grammar couldn't place.
    errors: f64,
    /// Its declarations, calls, and blocks for each line that isn't a comment.
    structure: f64,
}

impl Parsed {
    /// `None` past the `deadline`.
    fn new(language: Language, text: &str, deadline: Instant) -> Option<Parsed> {
        let mut parser = Parser::new();
        parser.set_language(&grammar(language)).ok()?;
        let mut late = |_: &ParseState| match Instant::now() > deadline {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(()),
        };
        let tree = parser.parse_with_options(
            &mut |at, _| text.as_bytes().get(at..).unwrap_or_default(),
            None,
            Some(ParseOptions::new().progress_callback(&mut late)),
        )?;
        let kinds = structures(language);
        let (mut errors, mut found, mut comments) = (0, 0, 0);
        walk(tree.root_node(), &mut |node| {
            // What it could read inside a torn piece still counts for it: only the words between are errors.
            let lost = node.child_count() == 0 && node.parent().is_none_or(|parent| parent.is_error());
            if lost {
                errors += solid(&text[node.byte_range()]);
            }
            // It only reads with something that isn't there: two words are a declaration in C, but for the semicolon.
            if node.is_missing() {
                errors += 5;
            }
            found += usize::from(kinds.contains(&node.kind()));
            if node.kind().contains("comment") && node.parent().is_none_or(|parent| !parent.kind().contains("comment"))
            {
                comments += lines(&text[node.byte_range()]).count();
            }
        });
        let share = |part: usize, whole: usize| f64::from(part as u32) / f64::from(whole.max(1) as u32);
        Some(Parsed {
            errors: share(errors, solid(text)),
            structure: share(found, lines(text).count().saturating_sub(comments)),
        })
    }

    /// Whether it reads as code. A paste often starts or ends inside something, and a grammar can lack what's new in its
    /// language, so more may be in errors where there's much structure.
    fn is_code(self) -> bool {
        (self.errors <= 0.1 && self.structure >= 0.15) || (self.errors <= 0.25 && self.structure >= 0.5)
    }

    /// Fewer errors first, then more structure.
    fn score(self) -> f64 {
        self.structure.min(1.0) - self.errors * 20.0
    }
}

/// How many of its bytes aren't space.
fn solid(text: &str) -> usize {
    text.bytes().filter(|byte| !byte.is_ascii_whitespace()).count()
}

/// Every node from `node` down.
fn walk(node: Node, visit: &mut impl FnMut(Node)) {
    let mut cursor = node.walk();
    loop {
        visit(cursor.node());
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// The nodes of `language`'s grammar that words and punctuation don't make.
fn structures(language: Language) -> &'static [&'static str] {
    const SCRIPT: &[&str] = &[
        "lexical_declaration",
        "variable_declaration",
        "function_declaration",
        "arrow_function",
        "class_declaration",
        "method_definition",
        "import_statement",
        "export_statement",
        "call_expression",
        "return_statement",
        "if_statement",
        "pair",
        "assignment_expression",
        "interface_declaration",
        "type_alias_declaration",
        "enum_declaration",
        "property_signature",
        "public_field_definition",
        "jsx_element",
        "jsx_self_closing_element",
    ];
    match language {
        Language::Rust => &[
            "function_item",
            "struct_item",
            "enum_item",
            "enum_variant",
            "impl_item",
            "trait_item",
            "mod_item",
            "const_item",
            "use_declaration",
            "let_declaration",
            "field_declaration",
            "match_arm",
            "call_expression",
            "macro_invocation",
            "attribute_item",
            "field_initializer",
        ],
        Language::Swift => &[
            "function_declaration",
            "class_declaration",
            "protocol_declaration",
            "property_declaration",
            "init_declaration",
            "import_declaration",
            "enum_entry",
            "switch_entry",
            "call_expression",
            "guard_statement",
            "if_statement",
            "attribute",
        ],
        Language::Go => &[
            "function_declaration",
            "method_declaration",
            "type_declaration",
            "import_declaration",
            "package_clause",
            "short_var_declaration",
            "var_declaration",
            "const_declaration",
            "field_declaration",
            "call_expression",
            "return_statement",
            "if_statement",
            "keyed_element",
        ],
        Language::Python => &[
            "function_definition",
            "class_definition",
            "import_statement",
            "import_from_statement",
            "assignment",
            "call",
            "return_statement",
            "if_statement",
            "for_statement",
            "with_statement",
            "decorator",
            "raise_statement",
        ],
        Language::Javascript | Language::Typescript | Language::Tsx => SCRIPT,
        Language::Lua => &[
            "function_declaration",
            "function_definition",
            "variable_declaration",
            "assignment_statement",
            "function_call",
            "return_statement",
            "if_statement",
            "field",
        ],
        Language::C => &[
            "function_definition",
            "declaration",
            "struct_specifier",
            "field_declaration",
            "preproc_include",
            "preproc_def",
            "call_expression",
            "return_statement",
            "if_statement",
            "assignment_expression",
        ],
        Language::Css => &["rule_set", "declaration", "media_statement", "import_statement"],
        Language::Toml => &["pair", "table", "table_array_element"],
        Language::Html => &["element", "script_element", "style_element", "doctype"],
        // Not its commands: any words are one. Nor its redirects: quoted lines start with one (`> yes`).
        Language::Bash => &[
            "variable_assignment",
            "function_definition",
            "if_statement",
            "for_statement",
            "while_statement",
            "case_statement",
            "simple_expansion",
            "expansion",
            "test_command",
        ],
        // Told by other signs (`json`, `yaml`), or never.
        Language::Json | Language::Yaml | Language::Markdown => &[],
    }
}

/// Whether its lines end as code's do, in a language with no grammar here, or in a piece too torn for one.
fn shaped(text: &str) -> bool {
    mostly(text, 0.5, |line| {
        let indented = line.starts_with([' ', '\t']);
        line.ends_with(['{', '}', ';'])
            || line.ends_with("({")
            || line.trim_start().starts_with("//")
            || matches!(line.trim(), "end" | ")" | "]" | "),")
            || (indented && line.ends_with([',', '(', ')', '[', ']']))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(language: Language) -> Detected {
        Detected::Code {
            language: Some(language),
        }
    }

    #[test]
    fn code_is_told_with_its_language() {
        for (language, text) in [
            (
                Language::Rust,
                "    let mut found = Vec::new();\n    for line in text.lines() {\n        found.push(line.trim());\n    }\n    found\n}\n\n\
                 pub struct Paste {\n    text: String,\n}\n\nimpl Paste {\n    fn new(text: &str) -> Self {",
            ),
            (
                Language::Swift,
                "@MainActor\nfinal class Box: NSView {\n    private var text = \"\"\n\n    override func layout() {\n        super.layout()\n\
                 \n        guard let window else { return }\n        window.title = text\n    }\n}",
            ),
            (
                Language::Typescript,
                "export interface Channel {\n    kind: string\n}\n\nexport async function open(path: string): Promise<Channel> {\n    \
                 const found = await read(path)\n    return { kind: found.kind }\n}",
            ),
            (
                Language::Javascript,
                "const fs = require(\"fs\");\n\nfunction read(path) {\n  const text = fs.readFileSync(path, \"utf8\");\n  return \
                 text.split(\"\\n\").map((line) => line.trim());\n}\n\nmodule.exports = { read };",
            ),
            (
                Language::Python,
                "import os\n\ndef names(folder):\n    \"\"\"The names of the files in the folder, in order.\"\"\"\n    found = []\n    for \
                 name in os.listdir(folder):\n        if not name.startswith('.'):\n            found.append(name)\n    return sorted(found)",
            ),
            (
                Language::Go,
                "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tnames := []string{\"a\", \"b\"}\n\tfor _, name := range names \
                 {\n\t\tfmt.Println(name)\n\t}\n}",
            ),
            (
                Language::Bash,
                "set -eu\nlogs=$(mktemp -d)\ntrap 'rm -rf \"$logs\"' EXIT\nfor suite in a b c; do\n  node \"$suite.mjs\" > \
                 \"$logs/$suite\"\ndone",
            ),
            (Language::Python, "#!/usr/bin/env python3\nprint('hi')"),
            (
                Language::Toml,
                "[package]\nname = \"piton\"\nversion = \"0.1.0\"\n\n[dependencies]\nregex = \"1\"",
            ),
            (
                Language::Yaml,
                "on:\n  push:\n    branches: [main]\njobs:\n  test:\n    runs-on: macos-15\n    steps:\n      - uses: actions/checkout",
            ),
            (
                Language::Json,
                "  \"name\": \"piton\",\n  \"private\": true,\n  \"scripts\": {\n    \"fmt\": \"oxfmt\"\n  },",
            ),
        ] {
            assert_eq!(detect(text), code(language), "{text}");
        }
    }

    #[test]
    fn code_in_no_known_language_is_still_code() {
        let kotlin = "override fun onCreate(state: Bundle?) {\n    super.onCreate(state)\n    val names = \
                      listOf(\"a\", \"b\")\n    names.forEach { name ->\n        println(name)\n    }\n}";
        let patch = "--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three";
        for text in [kotlin, patch] {
            assert!(matches!(detect(text), Detected::Code { .. }), "{text}");
        }
        assert_eq!(detect(patch), Detected::Code { language: None });
    }

    #[test]
    fn prose_logs_and_lists_are_text() {
        for text in [
            "The daemon owns the sessions, so they outlive the apps.\nIt starts pi, and stops it when nobody needs it.\n\nNote: \
             this isn't final.",
            "# Notes\n\n- Run `cargo test` before the PR opens\n- The `Paste` type has the text it was made with\n\n```rust\nlet a = \
             1;\n```\n\nThen ask for a review of the whole branch.",
            "2026-12-29T12:00:01Z INFO session started key=22\n2026-12-29T12:00:02Z WARN pi took 3.2s to answer\n\
             2026-12-29T12:00:09Z INFO session ended key=22",
            "milk\neggs\nbread\napples\nrice\ntea\ncoffee\nsalt\nbeans\noats\nhoney",
            "John Smith\nJane Doe\nAda Lovelace\nAlan Turing\nGrace Hopper\nKurt Goedel",
            "> yes\n> not yet\n> after lunch\n\nok\n\n> and then?",
            "Total: 12\nOpen: 3\nClosed: 9\nOwner: Ada",
            "Name\tAge\nAda\t36\nAlan\t41\nGrace\t85",
            "Dear all,\nplease read this,\nthen sign it,\nand send it back;\nthanks",
            "",
        ] {
            assert_eq!(detect(text), Detected::Text, "{text}");
        }
    }

    #[test]
    fn what_no_grammar_reads_is_given_up_on() {
        let started = Instant::now();
        detect(&"( [ { < ".repeat(30_000));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn json_is_read_whole() {
        let entries: Vec<String> = (0..2_000).map(|n| format!("  {{\"id\": {n}}}")).collect();
        let long = format!("[\n{}\n]\n", entries.join(",\n"));
        assert!(long.len() > SAMPLE);
        assert_eq!(detect(&long), code(Language::Json));
    }
}
