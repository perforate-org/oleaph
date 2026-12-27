//! [`Op::Pick`](crate::command::script::Op::Pick): members drawn from a seed, the same on
//! every replica, and taken.

use std::collections::BTreeSet;

use super::{Act, Head, Members};
use crate::across::Deadline;
use crate::command::script::{Holding, Overlay, member_ran};
use crate::outcome::{Answer, Failure};

/// Numbers drawn from a seed, as `SplitMix64` draws them: the same seed
/// draws the same numbers everywhere.
///
/// ```
/// use oleaph_storage::Draw;
///
/// let places = Draw::new(7).places(10, 3);
/// assert_eq!(places.len(), 3);
/// assert_eq!(places, Draw::new(7).places(10, 3));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw(u64);

impl Draw {
    /// Draws from `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next number.
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    /// A number from zero to `most`, both included.
    pub const fn upto(&mut self, most: u64) -> u64 {
        let drawn = self.next();
        match most.checked_add(1) {
            Some(span) => match drawn.checked_rem(span) {
                Some(within) => within,
                None => drawn,
            },
            None => drawn,
        }
    }

    /// `take` distinct places among `count`, from zero, in order: every
    /// place when `take` is `count` or more. Floyd's sampling: one draw
    /// per place taken, however many there are.
    #[must_use]
    pub fn places(mut self, count: u64, take: u64) -> BTreeSet<u64> {
        if take >= count {
            return (0..count).collect();
        }
        let mut places = BTreeSet::new();
        for last in count.saturating_sub(take)..count {
            let place = self.upto(last);
            if !places.insert(place) {
                let _new = places.insert(last);
            }
        }
        places
    }
}

/// Runs [`Op::Pick`](crate::command::script::Op::Pick) at `now`: takes the members at
/// the places `draw` picks among those the head counts.
///
/// A write may leave any count in the head: no more places are drawn than
/// there are members, or one command would have a shard fill its memory.
pub(in crate::command::script) fn ran<H: Holding + ?Sized>(
    members: &Members,
    draw: Draw,
    count: u64,
    keys: &mut Overlay<'_, H>,
    now: Deadline,
) -> Result<Result<Answer, Failure>, H::Error> {
    let head = match Head::of(members.head(), keys.held(members.head())?.as_ref(), now) {
        Ok(head) => head,
        Err(failure) => return Ok(Err(failure)),
    };
    let Head::Alive(counted, _) = head else {
        return Ok(Ok(Answer::Values(Vec::new())));
    };
    let range = members.range();
    let present = counted.min(keys.count(&range)?);
    let found = keys.nths(&range, draw.places(present, count))?;
    let mut names = Vec::with_capacity(found.len());
    for key in found {
        let Some(name) = key.strip_prefix(members.prefix()) else {
            continue;
        };
        let member = members.member(name);
        if let Err(failure) = member_ran(&member, &Act::Take, keys, now)? {
            return Ok(Err(failure));
        }
        names.push(name.to_vec());
    }
    Ok(Ok(Answer::Values(names)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draw_is_splitmix64() {
        // The first numbers SplitMix64 draws from seed 0.
        let mut draw = Draw::new(0);
        assert_eq!(draw.next(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(draw.next(), 0x6E78_9E6A_A1B9_65F4);
    }

    #[test]
    fn a_draw_picks_distinct_places_within_the_count() {
        for seed in 0..200 {
            let places = Draw::new(seed).places(10, 3);
            assert_eq!(places.len(), 3);
            assert!(places.iter().all(|place| *place < 10));
            assert_eq!(places, Draw::new(seed).places(10, 3), "the same seed");
        }
        assert_eq!(Draw::new(7).places(3, 5), (0..3).collect());
        assert_eq!(Draw::new(7).places(3, 3), (0..3).collect());
        assert!(Draw::new(7).places(0, 1).is_empty());
        assert!(Draw::new(7).places(5, 0).is_empty());
    }

    #[test]
    fn a_draw_reaches_every_place() {
        let mut seen = BTreeSet::new();
        for seed in 0..400 {
            seen.extend(Draw::new(seed).places(8, 1));
        }
        assert_eq!(seen, (0..8).collect());
    }

    #[test]
    fn a_draw_spreads_over_the_places() {
        let mut hits = [0_u32; 4];
        let places = (0..4000).flat_map(|seed| Draw::new(seed).places(4, 1));
        for place in places {
            *hits.get_mut(usize::try_from(place).unwrap()).unwrap() += 1;
        }
        assert!(hits.iter().all(|hit| (800..1200).contains(hit)), "{hits:?}");
    }
}
