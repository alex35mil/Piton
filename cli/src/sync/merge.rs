//! Two changes of one text, put together line by line. Changes that overlap or touch clash, as in Git, unless they're the
//! same.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

use super::rules::Pair;

/// A comparison past this stops refining: its changes are larger than they have to be, so more of them clash.
const DEADLINE: Duration = Duration::from_secs(2);

/// `base` with both changes; none when they clash.
pub fn merge(base: &str, ours: &str, theirs: &str) -> Option<String> {
    let base: Vec<&str> = base.split('\n').collect();
    let (mut ours, mut theirs) = (Side::of(&base, ours), Side::of(&base, theirs));
    let mut merged: Vec<&str> = Vec::new();
    let mut done = 0;
    while let Some(start) = [ours.next_start(), theirs.next_start()].into_iter().flatten().min() {
        merged.extend(&base[done..start]);
        let shifts = (ours.shift, theirs.shift);
        let (mut end, mut by_us, mut by_them) = (start, false, false);
        loop {
            let (ours_to, more) = ours.take_touching(end);
            let (theirs_to, more_theirs) = theirs.take_touching(ours_to);
            by_us |= more;
            by_them |= more_theirs;
            if theirs_to == end {
                break;
            }
            end = theirs_to;
        }
        let region = start..end;
        let (own, other) = (ours.lines(&region, shifts.0), theirs.lines(&region, shifts.1));
        merged.extend(match (by_us, by_them) {
            (_, false) => own,
            (false, true) => other,
            (true, true) if own == other => own,
            (true, true) => return None,
        });
        done = end;
    }
    merged.extend(&base[done..]);
    Some(merged.join("\n"))
}

/// The tracker's new text in Piton's form: lines that are still as the tracker returned them are as Piton wrote them, where
/// both clearly say the same: they have exactly the same words. Any other line is the tracker's. So whatever the tracker made
/// of a text, this has the words of `theirs`, no more and no less.
pub fn in_our_form(agreed: &Pair<String>, theirs: &str) -> String {
    if agreed.ours == agreed.theirs {
        return theirs.to_string();
    }
    if agreed.theirs == theirs {
        return agreed.ours.clone();
    }
    let split = |text| str::split(text, '\n').collect::<Vec<&str>>();
    let (own, was, now) = (split(&agreed.ours), split(&agreed.theirs), split(theirs));
    let forms = forms(&was, &own);
    let mut lines: Vec<&str> = Vec::new();
    for op in capture_diff_slices_deadline(Algorithm::Myers, &was, &now, Some(Instant::now() + DEADLINE)) {
        let kept = match op {
            DiffOp::Equal { .. } => op.old_range(),
            DiffOp::Delete { .. } | DiffOp::Insert { .. } | DiffOp::Replace { .. } => {
                lines.extend(&now[op.new_range()]);
                continue;
            }
        };
        for Form { returned, written } in &forms {
            let (start, end) = (returned.start.max(kept.start), returned.end.min(kept.end));
            if start >= end {
                continue;
            }
            match start == returned.start && end == returned.end && same_words(&was[start..end], &own[written.clone()])
            {
                true => lines.extend(&own[written.clone()]),
                false => lines.extend(&was[start..end]),
            }
        }
    }
    lines.join("\n")
}

/// Lines as the tracker returned them, and as Piton wrote them.
struct Form {
    returned: Range<usize>,
    written: Range<usize>,
}

impl Form {
    fn by_line(&self, returned: &[&str], written: &[&str]) -> bool {
        let mut lines = self.returned.clone().zip(self.written.clone());
        self.returned.len() == self.written.len()
            && lines.all(|(at, own)| same_words(&returned[at..=at], &written[own..=own]))
    }
}

/// Whether both say the same, in whatever Markdown. Lines without words have to be the same.
fn same_words(some: &[&str], others: &[&str]) -> bool {
    fn words<'a>(lines: &[&'a str]) -> Vec<&'a str> {
        let words = lines
            .iter()
            .flat_map(|line| line.split(|letter: char| !letter.is_alphanumeric()));
        words.filter(|word| !word.is_empty()).collect()
    }
    let said = words(some);
    some == others || !said.is_empty() && said == words(others)
}

/// The whole text in such parts, line by line where each line has the same words.
fn forms(returned: &[&str], written: &[&str]) -> Vec<Form> {
    let mut parts: Vec<(bool, Form)> = Vec::new();
    for op in capture_diff_slices_deadline(Algorithm::Myers, returned, written, Some(Instant::now() + DEADLINE)) {
        let same = match op {
            DiffOp::Equal { .. } => true,
            DiffOp::Delete { .. } | DiffOp::Insert { .. } | DiffOp::Replace { .. } => false,
        };
        let (returned, written) = (op.old_range(), op.new_range());
        match parts.last_mut() {
            Some((false, last)) if !same => {
                last.returned.end = returned.end;
                last.written.end = written.end;
            }
            Some(_) | None => parts.push((same, Form { returned, written })),
        }
    }
    parts
        .into_iter()
        .flat_map(|(_, part)| match part.by_line(returned, written) {
            true => {
                let lines = part.returned.zip(part.written);
                let line = |(returned, written)| Form {
                    returned: returned..returned + 1,
                    written: written..written + 1,
                };
                lines.map(line).collect()
            }
            false => vec![part],
        })
        .collect()
}

/// Lines of the base, and how many more (or fewer) there are in their place.
struct Changed {
    base: Range<usize>,
    grows: isize,
}

/// A side's text and its changes, in order.
struct Side<'a> {
    lines: Vec<&'a str>,
    changes: std::iter::Peekable<std::vec::IntoIter<Changed>>,
    /// How much longer it is than the base, up to here.
    shift: isize,
}

impl<'a> Side<'a> {
    fn of(base: &[&str], text: &'a str) -> Self {
        let lines: Vec<&str> = text.split('\n').collect();
        let deadline = Some(Instant::now() + DEADLINE);
        let changes: Vec<Changed> = capture_diff_slices_deadline(Algorithm::Myers, base, &lines, deadline)
            .into_iter()
            .filter(|op| match op {
                DiffOp::Equal { .. } => false,
                DiffOp::Delete { .. } | DiffOp::Insert { .. } | DiffOp::Replace { .. } => true,
            })
            .map(|op| Changed {
                base: op.old_range(),
                grows: op.new_range().len() as isize - op.old_range().len() as isize,
            })
            .collect();
        Side {
            lines,
            changes: changes.into_iter().peekable(),
            shift: 0,
        }
    }

    fn next_start(&mut self) -> Option<usize> {
        self.changes.peek().map(|change| change.base.start)
    }

    /// Takes the changes that touch the region up to `end`: where it ends then, and whether there were any.
    fn take_touching(&mut self, mut end: usize) -> (usize, bool) {
        let mut any = false;
        while let Some(change) = self.changes.next_if(|change| change.base.start <= end) {
            end = end.max(change.base.end);
            self.shift += change.grows;
            any = true;
        }
        (end, any)
    }

    /// Its lines for `region` of the base, when it was `shift` longer before it.
    fn lines(&self, region: &Range<usize>, shift: isize) -> &[&'a str] {
        &self.lines[region.start.saturating_add_signed(shift)..region.end.saturating_add_signed(self.shift)]
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Small random numbers, the same in every run.
    pub struct Random(pub u64);

    impl Random {
        /// One below `limit`.
        pub fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit.max(1) as u64) as usize
        }
    }

    const BASE: &str = "one\n\ntwo\n\nthree\n";

    #[test]
    fn changes_of_different_lines_fit_together() {
        let fits = |ours: &str, theirs: &str, both: &str| {
            assert_eq!(merge(BASE, ours, theirs).as_deref(), Some(both), "{ours:?} {theirs:?}");
            assert_eq!(merge(BASE, theirs, ours).as_deref(), Some(both), "{theirs:?} {ours:?}");
        };
        fits(
            "ONE\n\ntwo\n\nthree\n",
            "one\n\ntwo\n\nTHREE\n",
            "ONE\n\ntwo\n\nTHREE\n",
        );
        fits(
            "two\n\nthree\n",
            "one\n\ntwo\n\nthree\n\nfour\n",
            "two\n\nthree\n\nfour\n",
        );
        fits("ONE\n\ntwo\n\nthree\n", "ONE\n\ntwo\n\nthree", "ONE\n\ntwo\n\nthree");
        fits(BASE, "", "");
    }

    #[test]
    fn changes_of_the_same_or_touching_lines_clash() {
        for (ours, theirs) in [
            ("one\n\nours\n\nthree\n", "one\n\ntheirs\n\nthree\n"),
            ("one\nours\ntwo\n\nthree\n", "one\n\ntheirs\n\nthree\n"),
            ("one\n\nthree\n", "one\n\ntheirs\n\nthree\n"),
            ("one\n\ntwo\n\nthree\nours", "one\n\ntwo\n\nthree\ntheirs"),
        ] {
            assert_eq!(merge(BASE, ours, theirs), None, "{ours:?} {theirs:?}");
            assert_eq!(merge(BASE, theirs, ours), None, "{theirs:?} {ours:?}");
        }
    }

    #[test]
    fn what_the_tracker_rewrote_stays_as_piton_wrote_it() {
        let pair = Pair {
            ours: "- a\n- b\n\n__bold__".to_string(),
            theirs: "* a\n* b\n\n**bold**".to_string(),
        };
        assert_eq!(in_our_form(&pair, &pair.theirs), pair.ours);
        for (theirs, ours) in [
            ("* a\n* b\n\n**bold**\n\nmore", "- a\n- b\n\n__bold__\n\nmore"),
            ("* a\n* b\n\n**bolder**", "- a\n- b\n\n**bolder**"),
            ("* a\n* b, really\n\n**bold**", "- a\n* b, really\n\n__bold__"),
            ("* a\n* new\n* b\n\n**bold**", "- a\n* new\n- b\n\n__bold__"),
            ("* b\n\n**bold**", "- b\n\n__bold__"),
            ("", ""),
        ] {
            assert_eq!(in_our_form(&pair, theirs), ours);
        }
        // Another number of lines, with a blank line where Piton had none and the other way around.
        let pair = Pair {
            ours: "Title\n=====\n- a\n- b\n".to_string(),
            theirs: "# Title\n\n* a\n* b".to_string(),
        };
        assert_eq!(in_our_form(&pair, &pair.theirs), pair.ours);
        assert_eq!(in_our_form(&pair, "# Updated\n\n* a\n* b"), "# Updated\n\n* a\n* b");
        // The same letters aren't the same words.
        let pair = Pair {
            ours: "now here\n\nend".to_string(),
            theirs: "nowhere\n\nend".to_string(),
        };
        assert_eq!(in_our_form(&pair, "nowhere\n\nthe end"), "nowhere\n\nthe end");
    }

    /// Whatever a tracker makes of lines and blank lines, and whatever someone changes then.
    #[test]
    fn putting_a_text_in_pitons_form_keeps_exactly_its_words() {
        let mut random = Random(11);
        // By spaces, as a reader tells words apart, and without the marks around them.
        let words = |text: &str| -> Vec<String> {
            let words = text
                .split_whitespace()
                .map(|word| word.trim_matches(['-', '*', '_', '=', '#']));
            words.filter(|word| !word.is_empty()).map(str::to_string).collect()
        };
        let mut restored = 0;
        for case in 0..20_000 {
            let (mut ours, mut returned) = (Vec::new(), Vec::new());
            for nth in 0..1 + random.below(7) {
                // Some words come twice.
                let word = format!("w{}", random.below(5 + nth));
                let (own, form) = match random.below(8) {
                    6 => (format!("{word} here"), format!("{word}here")),
                    0 => (format!("{word}\n====="), format!("# {word}\n")),
                    1 => (format!("- {word}"), format!("* {word}")),
                    2 => (format!("{word}\nand"), format!("{word} and")),
                    3 => (format!("__{word}__\n\n"), format!("**{word}**")),
                    4 => (String::new(), format!("\n{word}")),
                    5 => ("---".to_string(), String::new()),
                    _ => (word.clone(), word),
                };
                ours.push(own);
                returned.push(form);
            }
            let pair = Pair {
                ours: ours.join("\n"),
                theirs: returned.join("\n"),
            };
            let mut lines: Vec<String> = pair.theirs.split('\n').map(str::to_string).collect();
            for nth in 0..1 + random.below(3) {
                let at = random.below(lines.len());
                match random.below(3) {
                    0 => lines.insert(at, format!("new{nth}")),
                    1 => lines[at] = format!("other{nth}"),
                    _ if lines.len() > 1 => drop(lines.remove(at)),
                    _ => {}
                }
            }
            let theirs = lines.join("\n");
            if theirs == pair.theirs {
                continue;
            }
            let form = in_our_form(&pair, &theirs);
            assert_eq!(words(&form), words(&theirs), "{case}: {pair:?} {theirs:?}: {form:?}");
            restored += u32::from(form != theirs);
        }
        assert!(restored > 3_000, "{restored} kept something of Piton's form");
    }

    /// Lines that are never twice in one text, so each one's fate can be followed.
    #[test]
    fn no_random_change_is_lost() {
        let mut random = Random(7);
        let (mut fitted, mut clashed) = (0, 0);
        for case in 0..20_000 {
            let base: Vec<String> = (0..random.below(9)).map(|line| format!("b{line}")).collect();
            let mut edit = |side: &str| {
                let mut lines = base.clone();
                for nth in 0..random.below(3) {
                    let at = random.below(lines.len() + 1);
                    match random.below(3) {
                        0 => lines.insert(at, format!("{side}{nth}")),
                        1 if at < lines.len() => lines[at] = format!("{side}{nth}"),
                        _ if at < lines.len() => drop(lines.remove(at)),
                        _ => {}
                    }
                }
                lines
            };
            let (ours, theirs) = (edit("o"), edit("t"));
            let (b, o, t) = (base.join("\n"), ours.join("\n"), theirs.join("\n"));
            assert_eq!(merge(&b, &o, &b).as_ref(), Some(&o));
            assert_eq!(merge(&b, &b, &t).as_ref(), Some(&t));
            assert_eq!(merge(&b, &o, &o).as_ref(), Some(&o));
            let Some(both) = merge(&b, &o, &t) else {
                clashed += 1;
                continue;
            };
            fitted += 1;
            assert_eq!(merge(&b, &t, &o).as_ref(), Some(&both), "{case}: whoever comes first");
            let has = |lines: &[String], line: &String| lines.contains(line);
            let both: Vec<String> = both.split('\n').map(str::to_string).collect();
            for line in ours.iter().chain(&theirs).chain(&base) {
                let kept = match has(&base, line) {
                    true => has(&ours, line) && has(&theirs, line),
                    false => true,
                };
                assert_eq!(has(&both, line), kept, "{case}: {line} of {b:?} {o:?} {t:?}: {both:?}");
            }
        }
        assert!(fitted > 5_000 && clashed > 2_000, "{fitted} fitted, {clashed} clashed");
    }
}
