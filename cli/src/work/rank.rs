//! An item's place in the user's order, as a text that sorts byte by byte: moving an item writes only its own. Ten digits,
//! then, for places between two neighbors, more digits of base 36 that never end in `0`. An item at either end takes
//! the next whole number, so only places in the middle get longer, by a character for about five moves to one spot.

const WHOLE: usize = 10;
const START: u64 = 5_000_000_000;
const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank(String);

impl Rank {
    /// The first item's.
    pub fn start() -> Self {
        Self::whole(START)
    }

    /// `text` as a place; none when it isn't one.
    pub fn parse(text: &str) -> Option<Self> {
        let (whole, rest) = text.as_bytes().split_at_checked(WHOLE)?;
        let valid = whole.iter().all(u8::is_ascii_digit)
            && rest.iter().all(|b| DIGITS.contains(b))
            && rest.last() != Some(&b'0');
        valid.then(|| Rank(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A place right below `above`, the last item.
    pub fn after(above: &Rank) -> Self {
        Self::whole(above.number() + 1)
    }

    /// A place right above `below`, the first item. Five billion of these fit.
    pub fn before(below: &Rank) -> Self {
        Self::whole(below.number().saturating_sub(1))
    }

    /// A place between two neighbors; `above` sorts before `below`.
    pub fn between(above: &Rank, below: &Rank) -> Self {
        let (from, to) = (above.number(), below.number());
        if to > from + 1 {
            return Self::whole(from + 1);
        }
        let limit = (from == to).then(|| below.fraction());
        let middle = middle(above.fraction(), limit);
        Rank(format!("{from:0WHOLE$}{}", String::from_utf8_lossy(&middle)))
    }

    fn whole(number: u64) -> Self {
        Rank(format!("{number:0WHOLE$}"))
    }

    fn number(&self) -> u64 {
        self.0[..WHOLE].parse().unwrap_or(START)
    }

    fn fraction(&self) -> &[u8] {
        &self.0.as_bytes()[WHOLE..]
    }
}

fn value(digit: u8) -> usize {
    DIGITS.iter().position(|d| *d == digit).unwrap_or(0)
}

/// Digits after `from` and before `to` (none: the next whole number), which don't end in `0`.
fn middle(from: &[u8], to: Option<&[u8]>) -> Vec<u8> {
    if let Some(to) = to {
        let same = to
            .iter()
            .enumerate()
            .take_while(|(i, digit)| from.get(*i).unwrap_or(&b'0') == *digit)
            .count();
        if same > 0 && same < to.len() {
            let mut out = to[..same].to_vec();
            out.extend(middle(from.get(same..).unwrap_or_default(), Some(&to[same..])));
            return out;
        }
    }
    let low = from.first().map_or(0, |digit| value(*digit));
    let high = to.and_then(<[u8]>::first).map_or(DIGITS.len(), |digit| value(*digit));
    if high > low + 1 {
        return vec![DIGITS[(low + high) / 2]];
    }
    // Neighboring digits: `to`'s first alone sorts before all of it, when it has more.
    match to {
        Some(to) if to.len() > 1 => vec![to[0]],
        Some(_) | None => {
            let mut out = vec![DIGITS[low]];
            out.extend(middle(from.get(1..).unwrap_or_default(), None));
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moves at random, against a plain list: the places sort as the list does, and none is given twice.
    #[test]
    fn places_sort_as_the_list_does() {
        let mut random = fastrand::Rng::with_seed(1120);
        let mut list = vec![Rank::start()];
        for _ in 0..4000 {
            let moved = (list.len() > 40).then(|| list.remove(random.usize(..list.len())));
            let at = random.usize(..=list.len());
            let place = match (at.checked_sub(1).map(|i| &list[i]), list.get(at)) {
                (Some(above), Some(below)) => Rank::between(above, below),
                (Some(above), None) => Rank::after(above),
                (None, Some(below)) => Rank::before(below),
                (None, None) => Rank::start(),
            };
            assert_eq!(Rank::parse(place.as_str()).as_ref(), Some(&place), "{place:?}");
            list.insert(at, place);
            assert!(list.is_sorted_by(|a, b| a < b), "after moving {moved:?} to {at}");
        }
    }

    /// Always dropped at one spot, places grow slowly; at the ends they don't grow.
    #[test]
    fn places_stay_short() {
        let (above, mut below) = (Rank::start(), Rank::after(&Rank::start()));
        let mut higher = above.clone();
        for _ in 0..500 {
            below = Rank::between(&above, &below);
            higher = Rank::between(&higher, &below);
        }
        assert!(below.as_str().len() < 130, "{}", below.as_str().len());
        let mut last = Rank::start();
        let mut first = Rank::start();
        for _ in 0..5000 {
            last = Rank::after(&last);
            first = Rank::before(&first);
        }
        assert_eq!((last.as_str().len(), first.as_str().len()), (WHOLE, WHOLE));
        assert!(first < Rank::start() && Rank::start() < last);
    }

    #[test]
    fn only_places_are_read() {
        for text in ["", "5", "500000000x", "50000000000", "5000000000A", "5000000000é"] {
            assert_eq!(Rank::parse(text), None, "{text:?}");
        }
        assert!(Rank::parse("5000000000i").is_some());
    }
}
