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

use std::ops::Range;

/// How many overlays of a tier are squashed into one of the next.
const FANOUT: u8 = 4;

/// The most overlays there are before the newest are squashed whatever
/// their tiers.
const MOST: usize = 24;

/// The strain of a space whose merges are as far behind as they may be.
const STRAINED: u32 = 1000;

/// The pages that overlays may hold however small the base is, before they are
/// told to be much: 1 GiB.
const MUCH: u64 = 1 << 18;

/// How many overlays of about one size are squashed into one while a space is
/// being filled: up to 4 GiB of a snapshot, put in pages 64 MiB at a time, is
/// written once, and 256 GiB twice.
const FILLING_FANOUT: u8 = 64;

/// What to merge next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Fold the base and so many overlays, the oldest, into a new base.
    Fold(usize),
    /// Squash these overlays, by position, into one.
    Squash(Range<usize>),
}

/// An overlay, as a plan sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Load {
    /// It holds so many pages.
    Free(u64),
    /// A merge under way is of it.
    Claimed,
}

impl Load {
    /// Its pages, if no merge is of it.
    const fn free(self) -> Option<u64> {
        match self {
            Self::Free(pages) => Some(pages),
            Self::Claimed => None,
        }
    }
}

/// What to merge beside the merges under way, given the pages of the base,
/// `base`, and `overlays`, oldest first: `None` while nothing needs to be.
///
/// A fold takes long where the base is large, and overlays pile up meanwhile,
/// so those are squashed beside it. It is always of the oldest overlay, so
/// there is one at a time.
pub(crate) fn plan(base: u64, overlays: &[Load]) -> Option<Plan> {
    let oldest = overlays.iter().map_while(|overlay| overlay.free());
    let (count, pages) = oldest.fold((0_usize, 0_u64), |(count, sum), pages| {
        (count.saturating_add(1), sum.saturating_add(pages))
    });
    if count > 1 && pages >= base >> 1 {
        return Some(Plan::Fold(count));
    }
    let free = overlays.iter().filter_map(|overlay| overlay.free());
    squash(overlays, FANOUT, alike).or_else(|| {
        let many = free.count() > MOST;
        many.then(|| squash(overlays, FANOUT, |_, _| true))?
    })
}

/// How far merges are behind, up to [`STRAINED`], given the pages of the base
/// and how many overlays there are, with how many pages.
///
/// A fold under way keeps those it is of, and as many may come beside it. They
/// hold half as many pages as the base as one begins, and with it as many as the
/// base as it ends, if it keeps up.
pub(crate) fn strain(base: u64, (overlays, pages): (usize, u64)) -> u32 {
    let most = u64::try_from(MOST).unwrap_or(u64::MAX);
    let overlays = u64::try_from(overlays).unwrap_or(u64::MAX);
    past(overlays, most).max(past(pages, base.max(MUCH)))
}

/// How far `held` is past `most`, up to [`STRAINED`] once it is twice that.
fn past(held: u64, most: u64) -> u32 {
    let past = held.saturating_sub(most).saturating_mul(STRAINED.into());
    let strain = past.checked_div(most).unwrap_or(0);
    u32::try_from(strain).map_or(STRAINED, |strain| strain.min(STRAINED))
}

/// What to merge in a space that is being filled, given `overlays`, oldest
/// first.
pub(crate) fn plan_filling(overlays: &[Load]) -> Option<Plan> {
    squash(overlays, FILLING_FANOUT, alike)
}

/// The squash of `fanout` overlays next to each other, the newest such that
/// are all free and `go` together.
fn squash(overlays: &[Load], fanout: u8, go: fn(&[u64], u8) -> bool) -> Option<Plan> {
    let many = usize::from(fanout);
    let newest = overlays.windows(many).enumerate().rev();
    let mut together = newest.filter_map(|(from, run)| {
        let run: Option<Vec<u64>> = run.iter().map(|overlay| overlay.free()).collect();
        run.filter(|run| go(run, fanout)).map(|_| from)
    });
    let from = together.next()?;
    Some(Plan::Squash(from..from.saturating_add(many)))
}

/// Whether all of `run` are of one tier.
fn alike(run: &[u64], fanout: u8) -> bool {
    let mut tiers = run.iter().map(|&pages| tier(pages, fanout));
    let first = tiers.next();
    tiers.all(|tier| Some(tier) == first)
}

/// The tier of an overlay of `pages` pages, where `fanout` of one tier make one
/// of the next.
fn tier(pages: u64, fanout: u8) -> u32 {
    pages.checked_ilog(u64::from(fanout)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{FANOUT, Load, MOST, MUCH, Plan, STRAINED, plan, plan_filling, strain};

    fn free(overlays: &[u64]) -> Vec<Load> {
        overlays.iter().copied().map(Load::Free).collect()
    }

    /// The overlays after `plan` is carried out, with squashed ones as
    /// large as the sum of theirs, and the base after a fold as large as
    /// the base and the overlays.
    fn carry_out(base: &mut u64, overlays: &mut Vec<u64>, planned: Plan) {
        match planned {
            Plan::Fold(count) => {
                *base = overlays.drain(..count).fold(*base, u64::saturating_add);
            }
            Plan::Squash(run) => {
                let at = run.start;
                let squashed = overlays.drain(run).fold(0, u64::saturating_add);
                overlays.insert(at, squashed);
            }
        }
    }

    #[test]
    fn one_overlay_is_left_alone() {
        assert_eq!(plan(0, &[]), None, "none");
        assert_eq!(plan(0, &free(&[5])), None, "one, over no base");
    }

    #[test]
    fn overlays_half_the_base_fold_into_it() {
        assert_eq!(plan(100, &free(&[30, 20])), Some(Plan::Fold(2)), "half");
        assert_eq!(plan(100, &free(&[40, 9])), None, "less");
        assert_eq!(plan(0, &free(&[1, 1])), Some(Plan::Fold(2)), "no base yet");
    }

    #[test]
    fn the_newest_overlays_of_a_tier_squash() {
        let plan = |overlays: &[u64]| plan(1000, &free(overlays));
        assert_eq!(plan(&[40, 4, 4, 4]), None, "too few of a tier");
        assert_eq!(
            plan(&[40, 4, 5, 6, 7]),
            Some(Plan::Squash(1..5)),
            "four of a tier"
        );
        assert_eq!(plan(&[40, 4, 5, 6, 1]), None, "one lower");
        assert_eq!(plan(&[40, 4, 5, 16, 4]), None, "one higher");
        assert_eq!(
            plan(&[40, 4, 5, 6, 7, 1]),
            Some(Plan::Squash(1..5)),
            "under one that came meanwhile"
        );
        let mut mixed = [1_u64, 1, 1, 4].repeat(5);
        mixed.extend([1, 1, 4, 1]);
        assert_eq!(plan(&mixed), None, "not too many, mixed");
        mixed.push(1);
        assert_eq!(plan(&mixed), Some(Plan::Squash(21..25)), "too many, mixed");
        assert_eq!(super::tier(0, FANOUT), 0, "an empty overlay");
        assert_eq!(super::tier(3, FANOUT), 0, "below four");
        assert_eq!(super::tier(4, FANOUT), 1, "four");
        assert_eq!(super::tier(16, FANOUT), 2, "sixteen");
    }

    #[test]
    fn overlays_are_squashed_beside_the_merges_under_way() {
        let claimed = [Load::Claimed; 2];
        let beside = |overlays: &[u64]| [&claimed[..], &free(overlays)].concat();
        assert_eq!(
            plan(4, &beside(&[9, 9])),
            None,
            "a fold under way is the only one"
        );
        assert_eq!(
            plan(100, &beside(&[1, 1, 1, 1])),
            Some(Plan::Squash(2..6)),
            "those that came since"
        );
        let split = [&free(&[1, 1])[..], &claimed, &free(&[1, 1])].concat();
        assert_eq!(plan(100, &split), None, "not across one under way");
        assert_eq!(
            plan(4, &split),
            Some(Plan::Fold(2)),
            "those before a squash fold"
        );
    }

    #[test]
    fn a_space_is_strained_by_many_overlays_or_large_ones() {
        assert_eq!(strain(0, (MOST, 1)), 0, "as many as there may be");
        assert_eq!(strain(0, (MOST + MOST / 2, 1)), 500, "half as many more");
        assert_eq!(strain(0, (3 * MOST, 1)), STRAINED, "too many");
        assert_eq!(strain(0, (1, MUCH)), 0, "not much yet");
        assert_eq!(strain(0, (1, MUCH + MUCH / 4)), 250, "over a small base");
        assert_eq!(strain(4 * MUCH, (1, 5 * MUCH)), 250, "over a large one");
        assert_eq!(strain(MUCH, (1, u64::MAX)), STRAINED, "far too large");
    }

    #[test]
    fn overlays_of_a_space_being_filled_are_squashed_once_they_are_many() {
        let plan_filling = |overlays: &[u64]| plan_filling(&free(overlays));
        let mut overlays = vec![100_u64; 63];
        assert_eq!(plan_filling(&overlays), None, "few");
        overlays.push(4095);
        assert_eq!(
            plan_filling(&overlays),
            Some(Plan::Squash(0..64)),
            "of a tier"
        );
        let mut overlays = vec![100_u64; 63];
        overlays.push(4096);
        assert_eq!(plan_filling(&overlays), None, "the newest is larger");
        overlays.extend([64; 64]);
        assert_eq!(
            plan_filling(&overlays),
            Some(Plan::Squash(64..128)),
            "again"
        );
    }

    /// A merge under way: the overlays it is of, by name, and how many pages
    /// are left to write.
    struct Under {
        names: Vec<u32>,
        left: u64,
        plan: Plan,
    }

    /// Checkpoints of `pages` each, one a step, on a disk that writes `most`
    /// pages a step, an equal share to each merge under way: the most overlays
    /// there were.
    fn piled_up(pages: u64, most: u64, steps: u32) -> usize {
        let (mut base, mut overlays) = (0_u64, Vec::<(u32, u64)>::new());
        let (mut under, mut highest) = (Vec::<Under>::new(), 0);
        for name in 0..steps {
            overlays.push((name, pages));
            loop {
                let loads: Vec<Load> = overlays
                    .iter()
                    .map(|(name, pages)| {
                        let claimed = under.iter().any(|merge| merge.names.contains(name));
                        if claimed {
                            Load::Claimed
                        } else {
                            Load::Free(*pages)
                        }
                    })
                    .collect();
                let Some(plan) = plan(base, &loads) else {
                    break;
                };
                let (run, old) = match &plan {
                    Plan::Fold(count) => (0..*count, base),
                    Plan::Squash(run) => (run.clone(), 0),
                };
                let of = &overlays[run];
                under.push(Under {
                    names: of.iter().map(|(name, _)| *name).collect(),
                    left: of.iter().map(|(_, pages)| *pages).sum::<u64>() + old,
                    plan,
                });
            }
            let share = most / u64::try_from(under.len()).unwrap().max(1);
            for merge in &mut under {
                merge.left = merge.left.saturating_sub(share);
            }
            let (done, rest) = under.into_iter().partition(|merge| merge.left == 0);
            under = rest;
            for Under { names, plan, .. } in Vec::<Under>::from(done) {
                let at = overlays.iter().position(|(name, _)| *name == names[0]);
                let at = at.unwrap();
                let of = overlays.drain(at..at + names.len());
                let sum: u64 = of.map(|(_, pages)| pages).sum();
                if matches!(plan, Plan::Fold(_)) {
                    base += sum;
                } else {
                    overlays.insert(at, (names[0], sum));
                }
            }
            highest = highest.max(overlays.len());
        }
        highest
    }

    #[test]
    fn overlays_stay_few_while_a_large_base_is_folded() {
        // A disk that writes a dozen times what comes keeps up.
        let highest = piled_up(100, 1200, 3000);
        assert!(highest <= 2 * MOST, "{highest}");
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
                if let Some(planned) = plan(base, &free(&overlays)) {
                    merged = merged.saturating_add(match &planned {
                        Plan::Fold(_) => overlays.iter().fold(base, |sum, &p| sum.saturating_add(p)),
                        Plan::Squash(run) => overlays[run.clone()].iter().sum(),
                    });
                    carry_out(&mut base, &mut overlays, planned);
                }
                let total: u64 = overlays.iter().sum();
                prop_assert!(overlays.len() <= MOST, "{overlays:?}");
                prop_assert!(total.saturating_mul(2) <= base.saturating_add(2000), "{base} {overlays:?}");
            }
            // Each page is folded a few times as the base grows by half,
            // and squashed about once a tier.
            let tiers = u64::from(super::tier(written, FANOUT)).saturating_add(2);
            prop_assert!(merged <= written.saturating_mul(tiers.saturating_add(4)), "{merged} {written}");
        }
    }
}
