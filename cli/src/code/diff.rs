//! The line diff of two highlighted versions of a file: which lines changed ([`Block`]s, in order), beside the lines it
//! shows of each version. Each line keeps the runs it has in its own whole version, so a hunk that starts inside a
//! comment or string is drawn as one. Unchanged lines far from a change are left out. A removed line and the added one in
//! its place say which of their parts differ ([`changed`]).

use std::time::{Duration, Instant};

use serde::Serialize;
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

use super::{Highlighted, packed};

/// Unchanged lines kept on each side of a change.
pub const CONTEXT_LINES: usize = 3;

/// A diff past this gives up refining and returns a coarser diff, still correct: lines it couldn't match show as
/// removed and added.
const DEADLINE: Duration = Duration::from_secs(2);

/// A line longer than this (minified code) isn't compared part by part.
const MAX_COMPARED: usize = 2_000;

/// A part of a line that differs from the line it's compared with: its start and end, in UTF-16 units (the apps' text
/// views count in them).
type Part = [usize; 2];

/// Two versions of a file, compared. The versions have only the lines the blocks show, in their order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diff {
    pub blocks: Vec<Block>,
    /// The removed lines. An unchanged one is only in `new`: its text is the same.
    pub old: Side,
    /// The unchanged and the added lines.
    pub new: Side,
}

/// A stretch of a diff's lines. `old` and `new` are its first line's number in each version, from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    Same {
        old: usize,
        new: usize,
        lines: usize,
    },
    /// `removed` lines, with `added` ones in their place; either can be 0.
    Changed {
        old: usize,
        removed: usize,
        new: usize,
        added: usize,
    },
    /// Unchanged lines left out, more than `context` lines from any change.
    Gap {
        lines: usize,
    },
}

/// One version's shown lines, and the parts of them the other version doesn't have. A changed line without marks has no
/// line in its place, or little of it stayed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Side {
    pub code: Highlighted,
    #[serde(skip_serializing_if = "Vec::is_empty", serialize_with = "packed::marks")]
    pub marks: Vec<Mark>,
}

/// A marked part of a line: the line, counted from 0 in its side's code, and the part's start and end in UTF-16 units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

impl Side {
    /// Adds a line of `code`, with its marked parts.
    fn push(&mut self, code: &Highlighted, line: usize, parts: Vec<Part>) {
        let at = self.code.lines.len();
        self.marks
            .extend(parts.into_iter().map(|[start, end]| Mark { line: at, start, end }));
        self.code.lines.push(code.lines[line].clone());
    }

    /// Keeps the first `lines` lines.
    fn truncate(&mut self, lines: usize) {
        self.code.lines.truncate(lines);
        self.marks.retain(|mark| mark.line < lines);
    }
}

impl Diff {
    /// Adds `lines` unchanged lines of `code`, the new version, from these places in each.
    fn push_same(&mut self, code: &Highlighted, old: usize, new: usize, lines: usize) {
        if lines == 0 {
            return;
        }
        self.blocks.push(Block::Same {
            old: old + 1,
            new: new + 1,
            lines,
        });
        for line in new..new + lines {
            self.new.push(code, line, Vec::new());
        }
    }

    /// Each row's text size in bytes, as an inline diff shows them: a change's removed lines, then its added ones; a gap
    /// is one row without text.
    pub fn row_sizes(&self) -> Vec<usize> {
        let size = |line: &Vec<super::Run>| line.iter().map(|run| run.text.len()).sum::<usize>();
        let mut old = self.old.code.lines.iter().map(size);
        let mut new = self.new.code.lines.iter().map(size);
        let mut sizes = Vec::new();
        for block in &self.blocks {
            match *block {
                Block::Same { lines, .. } => sizes.extend(new.by_ref().take(lines)),
                Block::Changed { removed, added, .. } => {
                    sizes.extend(old.by_ref().take(removed));
                    sizes.extend(new.by_ref().take(added));
                }
                Block::Gap { .. } => sizes.push(0),
            }
        }
        sizes
    }

    /// Keeps the first `rows` rows, as [`Diff::row_sizes`] counts them.
    pub fn truncate(&mut self, rows: usize) {
        let mut left = rows;
        let mut take = |lines: usize| {
            let taken = lines.min(left);
            left -= taken;
            taken
        };
        let (mut old_lines, mut new_lines) = (0, 0);
        self.blocks = std::mem::take(&mut self.blocks)
            .into_iter()
            .map_while(|block| match block {
                Block::Same { old, new, lines } => {
                    let lines = take(lines);
                    new_lines += lines;
                    (lines > 0).then_some(Block::Same { old, new, lines })
                }
                Block::Changed {
                    old,
                    removed,
                    new,
                    added,
                } => {
                    let (removed, added) = (take(removed), take(added));
                    old_lines += removed;
                    new_lines += added;
                    (removed + added > 0).then_some(Block::Changed {
                        old,
                        removed,
                        new,
                        added,
                    })
                }
                Block::Gap { lines } => (take(1) > 0).then_some(Block::Gap { lines }),
            })
            .collect();
        self.old.truncate(old_lines);
        self.new.truncate(new_lines);
    }

    /// Its rows as a patch writes them: ` same`, `-removed`, `+added`, and `~n` for a gap.
    #[cfg(test)]
    pub fn patch(&self) -> Vec<String> {
        let mut old = (0..self.old.code.lines.len()).map(|i| format!("-{}", self.old.code.line_text(i)));
        let mut new = (0..self.new.code.lines.len()).map(|i| self.new.code.line_text(i));
        let mut rows = Vec::new();
        for block in &self.blocks {
            match *block {
                Block::Same { lines, .. } => rows.extend(new.by_ref().take(lines).map(|line| format!(" {line}"))),
                Block::Changed { removed, added, .. } => {
                    rows.extend(old.by_ref().take(removed));
                    rows.extend(new.by_ref().take(added).map(|line| format!("+{line}")));
                }
                Block::Gap { lines } => rows.push(format!("~{lines}")),
            }
        }
        assert_eq!((old.next(), new.next()), (None, None), "no line outside the blocks");
        rows
    }
}

/// `old` against `new`, keeping `context` unchanged lines around each change.
pub fn diff(old: &Highlighted, new: &Highlighted, context: usize) -> Diff {
    let old_text: Vec<String> = (0..old.lines.len()).map(|i| old.line_text(i)).collect();
    let new_text: Vec<String> = (0..new.lines.len()).map(|i| new.line_text(i)).collect();
    let deadline = Instant::now() + DEADLINE;
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old_text, &new_text, Some(deadline));
    let mut diff = Diff {
        blocks: Vec::new(),
        old: Side::default(),
        new: Side::default(),
    };
    let last = ops.len().saturating_sub(1);
    for (i, op) in ops.into_iter().enumerate() {
        let (old_range, new_range) = (op.old_range(), op.new_range());
        match op {
            DiffOp::Equal { len, .. } => {
                // The lines next to a change stay, on the side it's on.
                let head = if i > 0 { context.min(len) } else { 0 };
                let tail = if i < last { context.min(len - head) } else { 0 };
                let (old_at, new_at) = (old_range.start, new_range.start);
                if head + tail == len {
                    diff.push_same(new, old_at, new_at, len);
                } else {
                    diff.push_same(new, old_at, new_at, head);
                    diff.blocks.push(Block::Gap {
                        lines: len - head - tail,
                    });
                    diff.push_same(new, old_range.end - tail, new_range.end - tail, tail);
                }
            }
            DiffOp::Delete { .. } | DiffOp::Insert { .. } | DiffOp::Replace { .. } => {
                diff.blocks.push(Block::Changed {
                    old: old_range.start + 1,
                    removed: old_range.len(),
                    new: new_range.start + 1,
                    added: new_range.len(),
                });
                // Line by line from the top, as a side-by-side diff sets them beside each other.
                let (mut was, mut is): (Vec<_>, Vec<_>) = old_range
                    .clone()
                    .zip(new_range.clone())
                    .map(|(a, b)| changed(&old_text[a], &new_text[b], deadline))
                    .unzip();
                was.resize(old_range.len(), Vec::new());
                is.resize(new_range.len(), Vec::new());
                for (line, parts) in old_range.zip(was) {
                    diff.old.push(old, line, parts);
                }
                for (line, parts) in new_range.zip(is) {
                    diff.new.push(new, line, parts);
                }
            }
        }
    }
    diff
}

/// The parts of `old` and of `new` the other doesn't have, by whole words. None when less than a third of the longer
/// line stayed: marking nearly all of two unrelated lines says nothing.
fn changed(old: &str, new: &str, deadline: Instant) -> (Vec<Part>, Vec<Part>) {
    let none = (Vec::new(), Vec::new());
    if old.len().max(new.len()) > MAX_COMPARED {
        return none;
    }
    let (old, new) = (tokens(old), tokens(new));
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(deadline));
    if Instant::now() > deadline {
        return none;
    }
    let (mut old_same, mut new_same) = (vec![false; old.len()], vec![false; new.len()]);
    for op in ops {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            old_same[old_index..old_index + len].fill(true);
            new_same[new_index..new_index + len].fill(true);
        }
    }
    let size = |token: &&str| token.trim().len();
    let total = |tokens: &[&str]| tokens.iter().map(size).sum::<usize>();
    let stayed: usize = old
        .iter()
        .zip(&old_same)
        .filter(|(_, same)| **same)
        .map(|(t, _)| size(t))
        .sum();
    if stayed * 3 < total(&old).max(total(&new)) {
        return none;
    }
    (parts(&old, &old_same), parts(&new, &new_same))
}

/// A line as words, stretches of whitespace, and single other characters.
fn tokens(line: &str) -> Vec<&str> {
    #[derive(PartialEq)]
    enum Kind {
        Word,
        Space,
        Other,
    }
    let kind = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => Kind::Word,
        c if c.is_whitespace() => Kind::Space,
        _ => Kind::Other,
    };
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (at, c) in line.char_indices() {
        let this = kind(c);
        if last.as_ref().is_some_and(|last| *last != this || this == Kind::Other) {
            tokens.push(&line[start..at]);
            start = at;
        }
        last = Some(this);
    }
    if start < line.len() {
        tokens.push(&line[start..]);
    }
    tokens
}

/// The stretches of tokens that didn't stay. Two with only punctuation between them (`theme.danger`), or one space, are
/// one: a changed expression or phrase reads whole.
fn parts(tokens: &[&str], same: &[bool]) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut at = 0;
    // The text since the last part, while it can join the next one to it.
    let mut between = String::new();
    for (token, same) in tokens.iter().zip(same) {
        let end = at + token.encode_utf16().count();
        if *same {
            between.push_str(token);
        } else {
            let joins =
                between == " " || !between.contains(|c: char| c.is_alphanumeric() || c == '_' || c.is_whitespace());
            match parts.last_mut() {
                Some(last) if joins => last[1] = end,
                Some(_) | None => parts.push([at, end]),
            }
            between.clear();
        }
        at = end;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Language, Meaning, Run, highlight},
        *,
    };

    fn plain(old: &str, new: &str, context: usize) -> Diff {
        diff(&Highlighted::plain(old), &Highlighted::plain(new), context)
    }

    #[test]
    fn changes_keep_context_and_leave_the_rest_out() {
        let old: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let shown = plain(&old, &old.replace("line 10\n", "line ten\n"), 3);
        assert_eq!(
            shown.patch(),
            [
                "~6",
                " line 7",
                " line 8",
                " line 9",
                "-line 10",
                "+line ten",
                " line 11",
                " line 12",
                " line 13",
                "~7"
            ]
        );
        let changed = Block::Changed {
            old: 10,
            removed: 1,
            new: 10,
            added: 1,
        };
        let same = |line| Block::Same {
            old: line,
            new: line,
            lines: 3,
        };
        assert_eq!(
            shown.blocks,
            [
                Block::Gap { lines: 6 },
                same(7),
                changed,
                same(11),
                Block::Gap { lines: 7 }
            ]
        );
    }

    /// Between two changes, the lines near neither are left out; the numbers go on in each version.
    #[test]
    fn a_stretch_between_changes_keeps_both_ends() {
        let old: String = (1..=9).map(|i| format!("{i}\n")).collect();
        let new = old.replace("1\n", "1\na\n").replace("9\n", "");
        let near = plain(&old, &new, 2);
        assert_eq!(near.patch(), [" 1", "+a", " 2", " 3", "~3", " 7", " 8", "-9"]);
        assert_eq!(
            near.blocks[4],
            Block::Same {
                old: 7,
                new: 8,
                lines: 2
            }
        );
        assert_eq!(
            plain(&old, &new, 4)
                .patch()
                .iter()
                .filter(|row| row.starts_with('~'))
                .count(),
            0
        );
        assert_eq!(plain(&old, &old, 3).patch(), ["~9"], "nothing changed");
        assert!(plain("", "", 3).blocks.is_empty());
    }

    #[test]
    fn a_cut_diff_keeps_its_first_rows() {
        let whole = plain("a\nlet b = 1;\nc\n", "a\nlet b = 2;\nC\n", 3);
        let rows = whole.patch();
        assert_eq!(
            whole.row_sizes(),
            rows.iter().map(|row| row.len() - 1).collect::<Vec<_>>()
        );
        for kept in 0..=rows.len() {
            let mut cut = whole.clone();
            cut.truncate(kept);
            assert_eq!(cut.patch(), rows[..kept]);
            assert!(cut.old.marks.iter().all(|mark| mark.line < cut.old.code.lines.len()));
            assert!(cut.new.marks.iter().all(|mark| mark.line < cut.new.code.lines.len()));
        }
    }

    /// What's marked in the first removed line and in the first added one.
    fn marked(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
        let (was, is) = changed(old, new, Instant::now() + DEADLINE);
        let cut = |line: &str, parts: Vec<Part>| {
            let units: Vec<u16> = line.encode_utf16().collect();
            parts
                .iter()
                .map(|[start, end]| String::from_utf16(&units[*start..*end]).unwrap())
                .collect()
        };
        (cut(old, was), cut(new, is))
    }

    #[test]
    fn a_changed_line_marks_what_differs() {
        let one = |old: &str, new: &str| (vec![old.to_string()], vec![new.to_string()]);
        assert_eq!(marked("Text(message)", "Text(card.text)"), one("message", "card.text"));
        assert_eq!(
            marked(
                "    .foregroundStyle(theme.danger.fg)",
                "    .foregroundStyle(card.textColor(theme))"
            ),
            one("theme.danger.fg", "card.textColor(theme)"),
            "a word both have, in another place, is part of the change"
        );
        assert_eq!(
            marked("let value = first;", "let value = second;"),
            one("first", "second"),
            "whole words, never their common letters"
        );
        assert_eq!(
            marked("a call(x, y) here", "b call(x, z) here"),
            (vec!["a".into(), "y".into()], vec!["b".into(), "z".into()])
        );
        assert_eq!(
            marked("f(a)", "f(a, b)").0,
            Vec::<String>::new(),
            "nothing was taken out"
        );
        // Counted in UTF-16: the emoji is two units.
        assert_eq!(marked("say(\"👋 hi\", 1)", "say(\"👋 hi\", 2)"), one("1", "2"));
        assert_eq!(
            marked("return None;", "let total = count(items) + 1;"),
            (vec![], vec![]),
            "another line"
        );
    }

    /// Lines are compared with the one beside them; one with none beside it is changed whole.
    #[test]
    fn a_block_compares_line_by_line() {
        let shown = plain("keep\nlet a = 1;\n", "keep\nlet a = 2;\nlet b = 3;\n", 3);
        let mark = |line| Mark { line, start: 8, end: 9 };
        assert_eq!(shown.old.marks, [mark(0)]);
        assert_eq!(shown.new.marks, [mark(1)], "after the unchanged line; none on the last");
    }

    #[test]
    fn a_new_file_is_all_added() {
        assert_eq!(plain("", "a\nb\n", 3).patch(), ["+a", "+b"]);
    }

    /// A hunk that starts inside a block comment is still a comment: the runs come from the whole file. Highlighting
    /// only the hunk's lines would read `*/` and what precedes it as code.
    #[test]
    fn a_hunk_inside_a_comment_keeps_its_meaning() {
        let mut old = String::from("/*\n");
        old.extend((1..=10).map(|i| format!(" * note {i}\n")));
        old.push_str(" */\nfn x() {}\n");
        let new = old.replace(" * note 9\n", " * note nine\n");
        let shown = diff(
            &highlight(Some(Language::Rust), &old),
            &highlight(Some(Language::Rust), &new),
            1,
        );
        let line = shown
            .patch()
            .iter()
            .filter(|row| !row.starts_with(['-', '~']))
            .position(|row| row.starts_with('+'));
        let added = &shown.new.code.lines[line.unwrap()];
        assert_eq!(
            *added,
            [Run {
                text: " * note nine".into(),
                meaning: Some(Meaning::Comment)
            }]
        );
        // The same lines highlighted alone aren't a comment.
        let alone = highlight(Some(Language::Rust), " * note nine\n");
        assert_ne!(alone.lines[0], *added);
    }

    /// Two 5,000-line versions, one edited in places and one rewritten almost entirely, finish within the deadline.
    #[test]
    fn large_input() {
        let old: String = (0..5000).map(|i| format!("let v{i} = {i};\n")).collect();
        let edited = old
            .replace("let v100 = 100;", "let v100 = 0;")
            .replace("v4000 =", "w4000 =");
        let rewritten: String = (0..5000).map(|i| format!("let w{i} = {};\n", i * 7)).collect();
        let old = highlight(Some(Language::Rust), &old);
        for (name, new) in [("edited", edited), ("rewritten", rewritten)] {
            let new = highlight(Some(Language::Rust), &new);
            let started = Instant::now();
            let rows = diff(&old, &new, CONTEXT_LINES).row_sizes().len();
            let took = started.elapsed();
            println!("diffed two 5000-line versions ({name}) in {took:?}: {rows} rows");
            assert!(took < DEADLINE + Duration::from_secs(1), "{name}: {took:?}");
        }
    }
}
