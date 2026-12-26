//! Which parts to merge: those of like size, so that a passage is written
//! again once for each time the index grows [`FANOUT`]-fold, not once for
//! every few batches.

/// How many parts of a tier are merged into one, and how many times larger
/// than the last each tier's parts are.
const FANOUT: usize = 8;

/// How many of a part's passages are live and how many were deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fill {
    live: usize,
    deleted: usize,
}

impl Fill {
    pub(super) const fn new(live: usize, deleted: usize) -> Self {
        Self { live, deleted }
    }

    /// How many passages are live.
    pub(super) const fn live(self) -> usize {
        self.live
    }

    /// Whether writing the part again would leave out more than it keeps.
    const fn is_hollow(self) -> bool {
        self.deleted > self.live
    }

    /// The part's tier: tier `t` holds `FANOUT^t` live passages or more,
    /// and fewer than `FANOUT^(t + 1)`.
    fn tier(self) -> u32 {
        self.live.checked_ilog(FANOUT).unwrap_or(0)
    }
}

/// The places among `parts` of those to merge into one next, if any: the
/// hollow ones, or else a tier that holds [`FANOUT`] or more, the smallest
/// first.
///
/// Merging what this picks until it picks nothing comes to an end: a merge
/// of hollow parts drops what was deleted, and one of a full tier makes one
/// part of a higher tier out of several.
pub(super) fn pick(parts: &[Fill]) -> Option<Vec<usize>> {
    let places = |wanted: &dyn Fn(Fill) -> bool| -> Vec<usize> {
        parts
            .iter()
            .enumerate()
            .filter(|(_, part)| wanted(**part))
            .map(|(place, _)| place)
            .collect()
    };
    let hollow = places(&Fill::is_hollow);
    if !hollow.is_empty() {
        return Some(hollow);
    }
    let mut tiers: Vec<u32> = parts.iter().map(|part| part.tier()).collect();
    tiers.sort_unstable();
    tiers.dedup();
    tiers
        .into_iter()
        .map(|tier| places(&|part| part.tier() == tier))
        .find(|places| places.len() >= FANOUT)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{FANOUT, Fill, pick};

    fn full(live: usize) -> Fill {
        Fill::new(live, 0)
    }

    #[test]
    fn a_tier_is_merged_once_it_holds_the_fanout() {
        let mut parts = vec![full(1); FANOUT - 1];
        parts.insert(0, full(FANOUT));
        assert_eq!(pick(&parts), None, "one short, beside a larger part");
        parts.push(full(FANOUT - 1));
        assert_eq!(pick(&parts), Some((1..=FANOUT).collect()), "the small ones");
    }

    #[test]
    fn the_smallest_full_tier_goes_first() {
        let mut parts = vec![full(FANOUT * FANOUT); FANOUT];
        parts.extend(vec![full(2); FANOUT]);
        assert_eq!(pick(&parts), Some((FANOUT..FANOUT * 2).collect()));
    }

    #[test]
    fn a_part_mostly_deleted_is_written_again() {
        assert_eq!(pick(&[full(9), Fill::new(5, 5)]), None, "half is kept");
        assert_eq!(pick(&[full(9), Fill::new(5, 6)]), Some(vec![1]));
        assert_eq!(pick(&[Fill::new(0, 1)]), Some(vec![0]), "nothing left");
    }

    proptest! {
        /// Merging what is picked ends, and leaves less than the fanout in
        /// each tier and no hollow part.
        #[test]
        fn merging_comes_to_an_end(parts in prop::collection::vec((0..5000_usize, 0..5000_usize), 0..60)) {
            let mut parts: Vec<Fill> = parts.into_iter().map(|(live, deleted)| Fill::new(live, deleted)).collect();
            let total: usize = parts.iter().map(|part| part.live).sum();
            // The hollow parts go at once, and each merge after that leaves
            // fewer.
            for _ in 0..=parts.len() {
                let Some(picked) = pick(&parts) else { break };
                let live: usize = picked.iter().map(|&place| parts[place].live).sum();
                parts = (0..)
                    .zip(parts)
                    .filter(|(place, _)| !picked.contains(place))
                    .map(|(_, part)| part)
                    .collect();
                if live > 0 {
                    parts.push(full(live));
                }
            }
            prop_assert_eq!(pick(&parts), None, "still merging");
            prop_assert_eq!(parts.iter().map(|part| part.live).sum::<usize>(), total);
            prop_assert!(parts.iter().all(|part| part.deleted <= part.live));
            for tier in 0..8 {
                prop_assert!(parts.iter().filter(|part| part.tier() == tier).count() < FANOUT);
            }
        }
    }
}
