//! Which mails of a line arrived.

use serde::{Deserialize, Serialize};

/// The numbers of a line that arrived, as runs of them: the first and the
/// last of each, in order, with one missing at least between two.
///
/// Two shards that were one bring the mails of its line each in its own
/// time, so that a number may come after a greater one
/// (`specs/mailbox`). All come in the end, and leave one run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Arrived(Vec<(u64, u64)>);

impl Arrived {
    /// Whether the mail of `number` did.
    pub(crate) fn has(&self, number: u64) -> bool {
        let mut runs = self.0.iter();
        runs.any(|(first, last)| (*first..=*last).contains(&number))
    }

    /// Notes that the mail of `number` did: whether it is the first time.
    pub(crate) fn add(&mut self, number: u64) -> bool {
        if self.has(number) {
            return false;
        }
        let (mut first, mut last) = (number, number);
        self.0.retain(|run| {
            if run.1.checked_add(1) == Some(number) {
                first = run.0;
            } else if number.checked_add(1) == Some(run.0) {
                last = run.1;
            } else {
                return true;
            }
            false
        });
        let place = self.0.partition_point(|run| run.0 < first);
        self.0.insert(place, (first, last));
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::Arrived;

    proptest! {
        #[test]
        fn each_number_arrives_once_and_runs_stay_apart(
            numbers in prop::collection::vec(0..20_u64, 0..40),
        ) {
            let (mut arrived, mut all) = (Arrived::default(), BTreeSet::new());
            for number in numbers {
                prop_assert_eq!(arrived.add(number), all.insert(number));
                let has: BTreeSet<_> = (0..20).filter(|each| arrived.has(*each)).collect();
                prop_assert_eq!(&has, &all);
                let apart = arrived.0.windows(2).all(|pair| pair[0].1.saturating_add(1) < pair[1].0);
                prop_assert!(apart, "{:?}", arrived);
            }
        }
    }

    #[test]
    fn a_gap_that_fills_leaves_one_run() {
        let mut arrived = Arrived::default();
        for number in [1, 2, 5, 4, u64::MAX] {
            assert!(arrived.add(number), "{number}");
        }
        assert_eq!(arrived.0, [(1, 2), (4, 5), (u64::MAX, u64::MAX)]);
        assert!(arrived.add(3), "the gap");
        assert_eq!(arrived.0, [(1, 5), (u64::MAX, u64::MAX)]);
    }
}
