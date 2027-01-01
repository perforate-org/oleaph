//! When overlays are merged, and into what.
//!
//! A merge that rewrote the whole base every few checkpoints would cost
//! the space's size each time: filling a large space would take time
//! that grows with the square of its size. Instead the base is rewritten
//! once the overlays hold half as many pages as it, so each rewrite is
//! paid for by as many pages written since, and the space on disk stays
//! under one and a half times the base.
//!
//! An overlay costs a read only a search of its index, in memory, so
//! overlays may pile up; but not without bound. They are squashed in
//! tiers, as an LSM tree's runs are: an overlay's tier is the base
//! [`FANOUT`] logarithm of its pages, and the newest [`FANOUT`] are
//! squashed into one once they are all of one tier. A page is so
//! squashed about once a tier, and past
//! [`MOST`] overlays the newest are squashed whatever their tiers.

/// How many overlays of a tier are squashed into one of the next.
const FANOUT: u8 = 4;

/// The most overlays there are before the newest are squashed whatever
/// their tiers.
const MOST: usize = 24;

/// How many overlays of about one size are squashed into one while a space is
/// being filled: up to 4 GiB of a snapshot, put in pages 64 MiB at a time, is
/// written once, and 256 GiB twice.
const FILLING_FANOUT: u8 = 64;

/// What to merge next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Fold the base and every overlay into a new base.
    Fold,
    /// Squash the overlays from this one, by position, to the newest
    /// into one overlay.
    Squash(usize),
}

/// What to merge, given the pages of the base, `base`, and those of each
/// overlay, `overlays`, oldest first: `None` while nothing needs to be.
pub(crate) fn plan(base: u64, overlays: &[u64]) -> Option<Plan> {
    if overlays.len() < 2 {
        return None;
    }
    let total = overlays
        .iter()
        .fold(0_u64, |sum, &pages| sum.saturating_add(pages));
    if total >= base >> 1 {
        return Some(Plan::Fold);
    }
    tiered(overlays, FANOUT).or_else(|| {
        let from = overlays.len().checked_sub(usize::from(FANOUT))?;
        (overlays.len() > MOST).then_some(Plan::Squash(from))
    })
}

/// What to merge in a space that is being filled, given the pages of each
/// overlay, `overlays`, oldest first.
pub(crate) fn plan_filling(overlays: &[u64]) -> Option<Plan> {
    tiered(overlays, FILLING_FANOUT)
}

/// The squash of the newest `fanout` overlays, if they are all of a tier.
fn tiered(overlays: &[u64], fanout: u8) -> Option<Plan> {
    let from = overlays.len().checked_sub(usize::from(fanout))?;
    let newest = overlays.get(from..)?;
    let first = tier(*newest.first()?, fanout);
    let all = newest.iter().all(|&pages| tier(pages, fanout) == first);
    all.then_some(Plan::Squash(from))
}

/// The tier of an overlay of `pages` pages, where `fanout` of one tier make one
/// of the next.
fn tier(pages: u64, fanout: u8) -> u32 {
    pages.checked_ilog(u64::from(fanout)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{FANOUT, Plan, plan, plan_filling};

    /// The overlays after `plan` is carried out, with squashed ones as
    /// large as the sum of theirs, and the base after a fold as large as
    /// the base and the overlays.
    fn carry_out(base: &mut u64, overlays: &mut Vec<u64>, planned: Plan) {
        match planned {
            Plan::Fold => {
                *base = overlays.drain(..).fold(*base, u64::saturating_add);
            }
            Plan::Squash(from) => {
                let squashed = overlays.drain(from..).fold(0, u64::saturating_add);
                overlays.push(squashed);
            }
        }
    }

    #[test]
    fn one_overlay_is_left_alone() {
        assert_eq!(plan(0, &[]), None, "none");
        assert_eq!(plan(0, &[5]), None, "one, over no base");
    }

    #[test]
    fn overlays_half_the_base_fold_into_it() {
        assert_eq!(plan(100, &[30, 20]), Some(Plan::Fold), "half");
        assert_eq!(plan(100, &[40, 9]), None, "less");
        assert_eq!(plan(0, &[1, 1]), Some(Plan::Fold), "no base yet");
    }

    #[test]
    fn the_newest_overlays_of_a_tier_squash() {
        assert_eq!(plan(1000, &[40, 4, 4, 4]), None, "too few of a tier");
        assert_eq!(
            plan(1000, &[40, 4, 5, 6, 7]),
            Some(Plan::Squash(1)),
            "four of a tier"
        );
        assert_eq!(plan(1000, &[40, 4, 5, 6, 1]), None, "one lower");
        assert_eq!(plan(1000, &[40, 4, 5, 16, 4]), None, "one higher");
        let many = [1_u64; 25];
        assert_eq!(plan(1000, &many), Some(Plan::Squash(21)), "too many");
        assert_eq!(plan(1000, &many[..24]), Some(Plan::Squash(20)), "of a tier");
        let mut mixed = vec![1_u64; 22];
        mixed.extend([16, 1, 1, 1]);
        assert_eq!(
            plan(1000, &mixed),
            Some(Plan::Squash(22)),
            "far too many, mixed"
        );
        assert_eq!(
            plan(1000, &mixed[1..]),
            Some(Plan::Squash(21)),
            "too many, mixed"
        );
        assert_eq!(plan(1000, &mixed[2..]), None, "not too many, mixed");
        assert_eq!(super::tier(0, FANOUT), 0, "an empty overlay");
        assert_eq!(super::tier(3, FANOUT), 0, "below four");
        assert_eq!(super::tier(4, FANOUT), 1, "four");
        assert_eq!(super::tier(16, FANOUT), 2, "sixteen");
    }

    #[test]
    fn overlays_of_a_space_being_filled_are_squashed_once_they_are_many() {
        let mut overlays = vec![100_u64; 63];
        assert_eq!(plan_filling(&overlays), None, "few");
        overlays.push(4095);
        assert_eq!(plan_filling(&overlays), Some(Plan::Squash(0)), "of a tier");
        overlays.push(4096);
        assert_eq!(plan_filling(&overlays), None, "the newest is larger");
        overlays.extend([64; 64]);
        assert_eq!(plan_filling(&overlays), Some(Plan::Squash(65)), "again");
    }

    proptest! {
        /// However checkpoints come, the overlays stay few, and pages are
        /// written a few times over, not once a checkpoint.
        #[test]
        fn overlays_stay_few_and_pages_are_written_a_few_times(
            checkpoints in proptest::collection::vec(1_u64..1000, 1..400),
        ) {
            let (mut base, mut overlays) = (0_u64, Vec::new());
            let (mut written, mut merged) = (0_u64, 0_u64);
            for pages in checkpoints {
                overlays.push(pages);
                written = written.saturating_add(pages);
                if let Some(planned) = plan(base, &overlays) {
                    merged = merged.saturating_add(match planned {
                        Plan::Fold => overlays.iter().fold(base, |sum, &p| sum.saturating_add(p)),
                        Plan::Squash(from) => overlays.iter().skip(from).sum(),
                    });
                    carry_out(&mut base, &mut overlays, planned);
                }
                let total: u64 = overlays.iter().sum();
                prop_assert!(overlays.len() <= super::MOST, "{overlays:?}");
                prop_assert!(total.saturating_mul(2) <= base.saturating_add(2000), "{base} {overlays:?}");
            }
            // Each page is folded a few times as the base grows by half,
            // and squashed about once a tier.
            let tiers = u64::from(super::tier(written, FANOUT)).saturating_add(2);
            prop_assert!(merged <= written.saturating_mul(tiers.saturating_add(4)), "{merged} {written}");
        }
    }
}
