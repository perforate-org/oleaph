//! Which bundles are packed anew: those of which little is needed, for what
//! nobody needs to go, and short ones, for few files to hold much.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_objects::Moment;

use crate::head::Head;
use crate::name::FileName;
use crate::page::Placement;
use crate::sealed::bundle::{LISTED, ROOM};
use crate::sealed::{FRAME, frames};

/// How many bytes are needed at least of a bundle that is not short.
const HALF: u64 = ROOM >> 1;

/// The bundles whose chunks are to be packed anew by the page put after `head`
/// at `now`: none, unless that is to say it all, as the pages before it need
/// them.
pub(crate) fn repacked(head: &Head, now: Moment) -> BTreeSet<FileName> {
    if head.ends(now) {
        loose(head.needed())
    } else {
        BTreeSet::new()
    }
}

/// Of the bundles that chunks lie in as `needed` says, those whose chunks are
/// better packed anew.
///
/// Those are the ones of which less than half is needed, and short ones where
/// together they come to a bundle at least twice as long as each: so however
/// often this is asked, a chunk is not packed anew more than a few times.
fn loose(needed: impl Iterator<Item = Placement>) -> BTreeSet<FileName> {
    let mut used: BTreeMap<FileName, u64> = BTreeMap::new();
    for placed in needed {
        let bytes = used.entry(placed.bundle).or_default();
        *bytes = bytes
            .saturating_add(LISTED)
            .saturating_add(placed.len.into());
    }
    let frame = u64::try_from(FRAME).unwrap_or(u64::MAX);
    let is_sparse = |(name, bytes): &(&FileName, &u64)| {
        // The last frame may hold no more than where the index lies.
        let filled = frames(name).saturating_sub(1);
        bytes.div_ceil(frame).saturating_mul(2) < filled
    };
    let sparse = used.iter().filter(is_sparse).map(|(name, _)| *name);
    let mut loose: BTreeSet<_> = sparse.collect();
    let short = used.iter().filter(|(_, bytes)| **bytes < HALF);
    let mut short: Vec<_> = short.map(|(name, bytes)| (*bytes, *name)).collect();
    short.sort_unstable();
    let (mut together, mut passed) = (0_u64, Vec::new());
    for (bytes, name) in short {
        passed.push(name);
        if bytes <= together {
            loose.extend(std::mem::take(&mut passed));
        }
        together = together.saturating_add(bytes);
    }
    loose
}

#[cfg(test)]
mod tests {
    use super::{LISTED, loose};
    use crate::name::FileName;
    use crate::page::Placement;
    use crate::sealed::FRAME;

    /// Whether each of some bundles is loose, by how many bytes are needed of
    /// it and how many frames it has.
    fn are_loose<const N: usize>(bundles: [(u64, usize); N]) -> [bool; N] {
        let named = (0_u8..).zip(bundles).map(|(id, (needed, frames))| {
            let file = vec![0; frames.saturating_mul(FRAME)];
            (FileName::of([id; 16], &file), needed)
        });
        let named: Vec<_> = named.collect();
        let needed = named.iter().map(|(bundle, needed)| Placement {
            bundle: *bundle,
            at: 0,
            len: u32::try_from(needed.saturating_sub(LISTED)).unwrap(),
        });
        let found = loose(needed);
        std::array::from_fn(|at| found.contains(&named[at].0))
    }

    #[test]
    fn short_bundles_are_packed_anew_where_they_come_to_twice_each() {
        let mib = 1 << 20;
        assert_eq!(are_loose([(mib, 1)]), [false]);
        assert_eq!(are_loose([(mib, 1), (mib, 1)]), [true, true]);
        assert_eq!(are_loose([(mib, 1), (mib + 1, 1)]), [false, false]);
        assert_eq!(
            are_loose([(9 * mib, 9), (mib, 1), (2 * mib, 2), (mib, 1)]),
            [false, true, true, true]
        );
        // The longest two come to enough with what is short beside them.
        assert_eq!(
            are_loose([(mib, 1), (5 * mib, 5), (6 * mib, 6)]),
            [true, true, true]
        );
        // Half of the 255 MiB that a bundle holds is not short.
        let half = (255 * mib) >> 1;
        assert_eq!(are_loose([(half, 1), (half, 1)]), [false, false]);
        assert_eq!(are_loose([(half - 1, 1), (half - 1, 1)]), [true, true]);
    }

    #[test]
    fn a_bundle_of_which_little_is_needed_is_packed_anew() {
        let frame = u64::try_from(FRAME).unwrap();
        let of = |needed| are_loose([(needed, 6)]);
        assert_eq!(of(3 * frame), [false]);
        assert_eq!(of(2 * frame), [true]);
        assert_eq!(of(2 * frame + 1), [false]);
        assert_eq!(are_loose([(LISTED + 1, 3)]), [false], "one that is full");
    }
}
