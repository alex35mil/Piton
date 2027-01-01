//! The rules for each kind of field, as the table in `sync` has them.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::merge;

/// A value as both sides had it when they last agreed: Piton's, and what the tracker returned for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair<T> {
    pub ours: T,
    pub theirs: T,
}

/// What to do about a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict<T> {
    Unchanged,
    /// Both sides have the same now.
    Agreed,
    /// Piton's value goes out.
    Send,
    /// Piton gets this: the tracker's value, in Piton's form of it.
    Take(T),
    /// Both changes fit together: both sides get `value`. `theirs` is the tracker's alone, in Piton's form.
    Merge {
        value: T,
        theirs: T,
    },
    /// Both versions are kept until the user chooses.
    Ask,
}

/// Which sides changed since they last agreed.
enum Sides<'a, T> {
    Neither,
    Same,
    Ours,
    Theirs(&'a Pair<T>),
    Both(&'a Pair<T>),
    /// They differ, and never agreed.
    Unknown,
}

impl<'a, T: PartialEq> Sides<'a, T> {
    fn of(agreed: Option<&'a Pair<T>>, ours: &T, theirs: &T) -> Self {
        let Some(pair) = agreed else {
            return match ours == theirs {
                true => Sides::Same,
                false => Sides::Unknown,
            };
        };
        match (pair.ours != *ours, pair.theirs != *theirs) {
            (false, false) => Sides::Neither,
            (true | false, true | false) if ours == theirs => Sides::Same,
            (true, false) => Sides::Ours,
            (false, true) => Sides::Theirs(pair),
            (true, true) => Sides::Both(pair),
        }
    }
}

/// Two different changes are always the user's to settle.
pub fn ask<T: PartialEq + Clone>(agreed: Option<&Pair<T>>, ours: &T, theirs: &T) -> Verdict<T> {
    match Sides::of(agreed, ours, theirs) {
        Sides::Neither => Verdict::Unchanged,
        Sides::Same => Verdict::Agreed,
        Sides::Ours => Verdict::Send,
        Sides::Theirs(_) => Verdict::Take(theirs.clone()),
        Sides::Both(_) | Sides::Unknown => Verdict::Ask,
    }
}

/// Two different changes are merged line by line.
pub fn lines(agreed: Option<&Pair<String>>, ours: &String, theirs: &String) -> Verdict<String> {
    match Sides::of(agreed, ours, theirs) {
        Sides::Neither => Verdict::Unchanged,
        Sides::Same => Verdict::Agreed,
        Sides::Ours => Verdict::Send,
        Sides::Theirs(pair) => Verdict::Take(merge::in_our_form(pair, theirs)),
        Sides::Both(pair) => {
            let theirs = merge::in_our_form(pair, theirs);
            match merge::merge(&pair.ours, ours, &theirs) {
                Some(value) if value == theirs => Verdict::Take(theirs),
                Some(value) => Verdict::Merge { value, theirs },
                None => Verdict::Ask,
            }
        }
        Sides::Unknown => Verdict::Ask,
    }
}

/// When each side's value was last changed (Unix ms). None: nobody can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub ours: Option<u64>,
    pub theirs: Option<u64>,
}

/// Of two different changes, the newer one wins.
pub fn newer<T: PartialEq + Clone>(agreed: Option<&Pair<T>>, ours: &T, theirs: &T, times: Times) -> Verdict<T> {
    match Sides::of(agreed, ours, theirs) {
        Sides::Neither => Verdict::Unchanged,
        Sides::Same => Verdict::Agreed,
        Sides::Ours => Verdict::Send,
        Sides::Theirs(_) => Verdict::Take(theirs.clone()),
        Sides::Both(_) => match (times.ours, times.theirs) {
            (Some(own), Some(other)) if own > other => Verdict::Send,
            (Some(own), Some(other)) if own < other => Verdict::Take(theirs.clone()),
            (Some(_) | None, Some(_) | None) => Verdict::Ask,
        },
        Sides::Unknown => Verdict::Ask,
    }
}

/// What each side does to have the same members again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members<T> {
    pub send_added: BTreeSet<T>,
    pub send_removed: BTreeSet<T>,
    pub take_added: BTreeSet<T>,
    pub take_removed: BTreeSet<T>,
}

/// Each member added or removed is a change of its own. Two different changes of one can't be: it's there or not.
pub fn members<T: Ord + Clone>(agreed: &BTreeSet<T>, ours: &BTreeSet<T>, theirs: &BTreeSet<T>) -> Members<T> {
    // What `has` changed, where `lacks` doesn't have the same already.
    let added = |has: &BTreeSet<T>, lacks: &BTreeSet<T>| &(has - agreed) - lacks;
    let removed = |has: &BTreeSet<T>, lacks: &BTreeSet<T>| &(agreed - has) & lacks;
    Members {
        send_added: added(ours, theirs),
        send_removed: removed(ours, theirs),
        take_added: added(theirs, ours),
        take_removed: removed(theirs, ours),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair<T>(ours: T, theirs: T) -> Pair<T> {
        Pair { ours, theirs }
    }

    const KNOWN: Times = Times {
        ours: Some(1),
        theirs: Some(1),
    };

    /// The columns that are the same for every kind, with a tracker that returned another form of what it was sent.
    #[test]
    fn one_changed_side_goes_to_the_other() {
        let text = |text: &str| text.to_string();
        let agreed = pair(text("a"), text("A"));
        for (ours, theirs, verdict) in [
            ("a", "A", Verdict::Unchanged),
            ("b", "A", Verdict::Send),
            ("a", "B", Verdict::Take(text("B"))),
            ("c", "c", Verdict::Agreed),
            ("a", "a", Verdict::Agreed),
        ] {
            let (ours, theirs) = (text(ours), text(theirs));
            assert_eq!(ask(Some(&agreed), &ours, &theirs), verdict, "{ours} {theirs}");
            assert_eq!(lines(Some(&agreed), &ours, &theirs), verdict, "{ours} {theirs}");
            assert_eq!(newer(Some(&agreed), &ours, &theirs, KNOWN), verdict, "{ours} {theirs}");
        }
        // Never agreed: only the same is settled.
        for (theirs, verdict) in [("a", Verdict::Agreed), ("b", Verdict::Ask)] {
            let (ours, theirs) = (text("a"), text(theirs));
            assert_eq!(ask(None, &ours, &theirs), verdict);
            assert_eq!(lines(None, &ours, &theirs), verdict);
            assert_eq!(newer(None, &ours, &theirs, KNOWN), verdict);
        }
    }

    #[test]
    fn two_different_changes() {
        let agreed = pair(0, 0);
        assert_eq!(ask(Some(&agreed), &1, &2), Verdict::Ask);
        for (ours, theirs, verdict) in [
            (Some(5), Some(4), Verdict::Send),
            (Some(4), Some(5), Verdict::Take(2)),
            (Some(5), Some(5), Verdict::Ask),
            (None, Some(5), Verdict::Ask),
            (Some(5), None, Verdict::Ask),
            (None, None, Verdict::Ask),
        ] {
            assert_eq!(newer(Some(&agreed), &1, &2, Times { ours, theirs }), verdict);
        }
        let text = |text: &str| text.to_string();
        let agreed = pair(text("a\n\nb"), text("a\n\nb"));
        let both = |ours: &str, theirs: &str| lines(Some(&agreed), &text(ours), &text(theirs));
        assert_eq!(
            both("A\n\nb", "a\n\nB"),
            Verdict::Merge {
                value: text("A\n\nB"),
                theirs: text("a\n\nB")
            }
        );
        assert_eq!(
            both("A\n\nb", "A\n\nB"),
            Verdict::Take(text("A\n\nB")),
            "ours is in theirs"
        );
        assert_eq!(both("A\n\nb", "X\n\nb"), Verdict::Ask);
    }

    /// Every combination of three members on both sides.
    #[test]
    fn members_change_one_by_one_and_end_equal() {
        let set = |bits: u32| (0..3u32).filter(|bit| bits >> bit & 1 == 1).collect::<BTreeSet<_>>();
        for (agreed, ours, theirs) in (0..512).map(|n| (set(n & 7), set(n >> 3 & 7), set(n >> 6))) {
            let found = members(&agreed, &ours, &theirs);
            let theirs_then = &(&theirs | &found.send_added) - &found.send_removed;
            let ours_then = &(&ours | &found.take_added) - &found.take_removed;
            assert_eq!(ours_then, theirs_then, "{agreed:?} {ours:?} {theirs:?}");
            for member in 0..3 {
                let has = |set: &BTreeSet<u32>| set.contains(&member);
                let changed = has(&ours) != has(&agreed) || has(&theirs) != has(&agreed);
                assert_eq!(has(&ours_then), has(&agreed) != changed, "a change of {member} is kept");
            }
        }
    }
}
