//! Which passages are whose: the documents of a part and the run of
//! passages each has.

use std::ops::Range;

/// The passages of a part by document: those of one follow one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Runs {
    /// The docid of each document's first passage.
    starts: Vec<u32>,
    /// How many passages there are.
    count: u32,
}

impl Runs {
    /// The runs that start at `starts` among `count` passages, if every
    /// passage is in one and every run has some.
    pub(super) fn new(starts: Vec<u32>, count: u32) -> Option<Self> {
        let whole = starts.first() == Some(&0)
            && starts.is_sorted_by(|a, b| a < b)
            && starts.last().is_some_and(|&last| last < count);
        whole.then_some(Self { starts, count })
    }

    /// The passages of `document`; none for one past the last.
    pub(super) fn of(&self, document: u32) -> Range<u32> {
        let start = |at: Option<u32>| {
            at.and_then(|at| self.starts.get(usize::try_from(at).ok()?).copied())
                .unwrap_or(self.count)
        };
        start(Some(document))..start(document.checked_add(1))
    }

    /// The document that `passage` is of.
    pub(super) fn holder(&self, passage: u32) -> u32 {
        let after = self.starts.partition_point(|&start| start <= passage);
        u32::try_from(after.saturating_sub(1)).unwrap_or(u32::MAX)
    }

    /// Each document's first passage, in order.
    pub(super) fn starts(&self) -> &[u32] {
        &self.starts
    }
}

#[cfg(test)]
mod tests {
    use super::Runs;

    #[test]
    fn a_passage_is_in_the_run_of_its_document() {
        let runs = Runs::new(vec![0, 2, 3], 7).unwrap();
        assert_eq!([0, 1, 2, 3].map(|n| runs.of(n)), [0..2, 2..3, 3..7, 7..7]);
        assert_eq!(runs.of(u32::MAX), 7..7);
        let holders = [0, 1, 2, 3, 6].map(|passage| runs.holder(passage));
        assert_eq!(holders, [0, 0, 1, 2, 2]);
    }

    #[test]
    fn runs_leave_no_passage_out_and_none_is_empty() {
        assert!(Runs::new(vec![0], 1).is_some());
        for (starts, count) in [
            (vec![], 0),
            (vec![], 1),
            (vec![1], 2),
            (vec![0, 0], 2),
            (vec![0, 2, 1], 3),
            (vec![0, 1], 1),
        ] {
            assert_eq!(Runs::new(starts.clone(), count), None, "{starts:?}");
        }
    }
}
