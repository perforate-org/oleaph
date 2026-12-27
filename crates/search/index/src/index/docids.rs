//! Sets of a part's passages.

use std::ops::{Range, RangeInclusive};

use concorde_segment::Deletions;

/// Some of the passages of a part, by docid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Docids {
    /// A bit for each docid, the lowest first.
    words: Vec<u64>,
}

impl Docids {
    /// None of `count` passages.
    pub(super) fn none(count: u32) -> Self {
        let words = usize::try_from(count.div_ceil(u64::BITS)).unwrap_or(0);
        Self {
            words: vec![0; words],
        }
    }

    /// Adds `docid`, if it is one of the passages.
    pub(super) fn insert(&mut self, docid: u32) {
        let (at, bit) = place(docid);
        if let Some(word) = self.words.get_mut(at) {
            *word |= bit;
        }
    }

    /// Takes `docid` out.
    pub(super) fn remove(&mut self, docid: u32) {
        let (at, bit) = place(docid);
        if let Some(word) = self.words.get_mut(at) {
            *word &= !bit;
        }
    }

    /// It without the passages in `runs`.
    pub(super) fn without(mut self, runs: &[Range<u32>]) -> Self {
        for docid in runs.iter().cloned().flatten() {
            self.remove(docid);
        }
        self
    }

    /// None of the passages that may be in this set.
    pub(super) fn emptied(&self) -> Self {
        Self {
            words: vec![0; self.words.len()],
        }
    }

    /// How many it has.
    pub(super) fn len(&self) -> u64 {
        let ones = self.words.iter().map(|word| u64::from(word.count_ones()));
        ones.sum()
    }

    /// Those it has, in order.
    pub(super) fn iter(&self) -> impl Iterator<Item = u32> {
        let next = |docid: &u32| self.next(docid.checked_add(1)?, |word| word);
        std::iter::successors(self.next(0, |word| word), next)
    }

    /// Each passage that `keep` keeps, given whether this and `other` have
    /// it.
    pub(super) fn with(mut self, other: &Self, keep: impl Fn(u64, u64) -> u64) -> Self {
        for (word, others) in self.words.iter_mut().zip(&other.words) {
            *word = keep(*word, *others);
        }
        self
    }

    pub(super) fn contains(&self, docid: u32) -> bool {
        let (at, bit) = place(docid);
        self.words.get(at).is_some_and(|word| word & bit != 0)
    }

    /// The first docid from `docid` on whose bit is set in what `seen` makes
    /// of each word.
    fn next(&self, docid: u32, seen: impl Fn(u64) -> u64) -> Option<u32> {
        let (first, bit) = place(docid);
        let from = bit.wrapping_neg();
        let words = self.words.iter().enumerate().skip(first);
        words
            .map(|(at, word)| (at, seen(*word) & if at == first { from } else { u64::MAX }))
            .find(|&(_, word)| word != 0)
            .and_then(|(at, word)| {
                let start = u32::try_from(at).ok()?.checked_mul(u64::BITS)?;
                start.checked_add(word.trailing_zeros())
            })
    }
}

/// The word of `docid`'s bit, and the bit.
fn place(docid: u32) -> (usize, u64) {
    let at = usize::try_from(docid.div_euclid(u64::BITS)).unwrap_or(usize::MAX);
    (at, 1 << (docid % u64::BITS))
}

/// A search that keeps to the set passes over every other passage as if it
/// were deleted.
impl Deletions for Docids {
    fn live_run(&self, docid: u32) -> Option<RangeInclusive<u32>> {
        let start = self.next(docid, |word| word)?;
        let end = self.next(start, |word| !word);
        Some(start..=end.map_or(u32::MAX, |end| end.saturating_sub(1)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ops::RangeInclusive;

    use concorde_segment::Deletions as _;
    use proptest::prelude::*;

    use super::Docids;

    proptest! {
        #[test]
        fn a_set_is_what_was_put_in(
            put in prop::collection::btree_set(0_u32..200, 0..200),
            gone in (0_u32..200, 0_u32..200),
            from in 0_u32..200,
        ) {
            let mut set = Docids::none(200);
            for docid in &put {
                set.insert(*docid);
            }
            let runs = [gone.0..gone.1, 7..9];
            let set = set.without(&runs);
            let live = |docid: &u32| runs.iter().all(|run| !run.contains(docid));
            let has: BTreeSet<u32> = put.into_iter().filter(live).collect();
            for docid in 0..200 {
                prop_assert_eq!(set.contains(docid), has.contains(&docid));
            }
            let run = set.live_run(from);
            let start = has.range(from..).next();
            prop_assert_eq!(run.as_ref().map(RangeInclusive::start), start);
            if let Some(run) = run {
                let (first, end) = run.into_inner();
                prop_assert!((first..=end).all(|docid| has.contains(&docid)));
                let next = end.saturating_add(1);
                prop_assert!(!has.contains(&next), "{} ends the run", next);
            }
        }
    }
}
