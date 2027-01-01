//! Writing all the keys of a state into files, in place of those it has.

use std::ops::Bound;

use oleaph_crypto::merkle::{Plot, between};
use oleaph_field::{Bounds, FieldError, Fields, Merged};

use super::label::{key_of, label, labels};
use super::{Dir, Fielded, Kept, StateLeaves};
use crate::state::medium::paged::{decode, encode};
use crate::state::medium::tallies::{Tallies, Tally};
use crate::state::medium::{Keys as _, Memory, PagedError};
use crate::state::{Depth, Version};

/// Where the keys of a state go that takes the place of another's whole, some
/// of them side by side with others: see [`Sows::sowing`].
#[derive(Debug)]
pub struct Sowing {
    fields: Fields,
    /// How many bytes the keys weigh at most that are tallied together.
    tallied: u64,
}

/// Some of those keys, in files: see [`Sowing::write`].
#[derive(Debug)]
pub struct Sown {
    merged: Merged,
    tallies: Tallies,
}

impl Sowing {
    /// Writes `leaves`, every key between the label `before` them and the one
    /// `after`, each the nearest, or none where these are the first or the
    /// last of all.
    ///
    /// # Errors
    ///
    /// When they are out of order, one is none of a key or does not decode, or
    /// a file cannot be written.
    pub fn write(
        &self,
        (before, after): (Option<&[u8]>, Option<&[u8]>),
        leaves: StateLeaves,
    ) -> Result<Sown, PagedError> {
        let (Some((first, _)), Some((last, _))) = (leaves.first(), leaves.last()) else {
            return Err(FieldError::Order.into());
        };
        let all = labels();
        let start = before.map_or_else(|| all.start().to_vec(), |before| between(before, first));
        let end = after.map_or_else(
            || all.end().map(<[u8]>::to_vec),
            |after| Some(between(last, after)),
        );
        let newest = Version::new(u64::MAX);
        let weighed = leaves.iter().map(|(label, content)| {
            let key = key_of(label).ok_or(FieldError::Order)?;
            Ok::<_, PagedError>((key, Tally::of(key, &decode(content, newest)?)))
        });
        let tallies = Tallies::of(weighed, self.tallied)?;
        let leaves = leaves
            .into_iter()
            .map(|(key, content)| (key, Some(content)));
        let merged = self.fields.sowing(&Bounds::new(start, end)).write(leaves)?;
        Ok(Sown { merged, tallies })
    }
}

/// What can have others take the place of all its keys without holding them in
/// memory on the way.
pub trait Sows {
    /// What writes the keys that are to take the place of all of these, in the
    /// same directory: `None` without one of their own.
    #[must_use]
    fn sowing(&self) -> Option<Sowing>;

    /// Has the keys of `sown`, which lie side by side in their order, in place
    /// of all it had, and gives the plots that a tree over them has.
    ///
    /// # Errors
    ///
    /// When they are not of every key together, or it has no directory.
    fn sow(&mut self, sown: Vec<Sown>) -> Result<Vec<Plot>, PagedError>;

    /// The leaves of its keys whose [labels](Fielded::label) are from `first`
    /// to `last`, in order.
    ///
    /// # Errors
    ///
    /// When those are no labels of keys, or a file cannot be read.
    fn leaves(&self, first: &[u8], last: &[u8]) -> Result<StateLeaves, PagedError>;
}

impl Sows for Fielded {
    fn sowing(&self) -> Option<Sowing> {
        let kept = self.kept.as_ref().filter(|kept| kept.dir == Dir::Own)?;
        Some(Sowing {
            fields: kept.fields.clone(),
            tallied: kept.tallies.most(),
        })
    }

    fn sow(&mut self, sown: Vec<Sown>) -> Result<Vec<Plot>, PagedError> {
        let kept = self.kept.as_ref().ok_or(FieldError::Stale)?;
        let before: Vec<_> = kept.fields.ids().collect();
        let mut tallies = Tallies::default().of_at_most(kept.tallies.most());
        let (merged, parts): (_, Vec<_>) = sown
            .into_iter()
            .map(|sown| (sown.merged, sown.tallies))
            .unzip();
        for part in parts {
            tallies.append(part);
        }
        let (fields, plots) = kept.fields.sown(merged)?;
        let mut kept = Kept {
            fields,
            tallies,
            ..kept.clone()
        };
        kept.layers.left(before, &kept.fields);
        kept.layers.end();
        *self = Self {
            changed: Memory::default(),
            kept: Some(kept),
        };
        Ok(plots)
    }

    fn leaves(&self, first: &[u8], last: &[u8]) -> Result<StateLeaves, PagedError> {
        let (first, last) = (key_of(first), key_of(last));
        let (first, last) = first.zip(last).ok_or(FieldError::Order)?;
        let depth = Depth::whole(Version::new(u64::MAX));
        let records = self.range(Bound::Included(first), Bound::Included(last), depth);
        records
            .map(|record| {
                let (key, held) = record?;
                Ok((label(&key), encode(&held.into_versions())?))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Fielded, Sown, Sows as _};
    use crate::state::Version;
    use crate::state::medium::fielded::StateLeaves;
    use crate::state::medium::paged::encode;
    use crate::state::medium::{Gathers as _, Keys as _, Medium as _, Versions};

    /// The keys `keys`, each with a byte.
    fn leaves(keys: std::ops::Range<u8>) -> StateLeaves {
        let content = encode(&Versions::once(Version::new(1), &[7])).unwrap();
        keys.map(|key| (Fielded::label(&[key]), content.clone()))
            .collect()
    }

    /// Every leaf of `keys`.
    fn all(keys: &Fielded) -> StateLeaves {
        let ends = [&[][..], &[u8::MAX]].map(Fielded::label);
        keys.leaves(&ends[0], &ends[1]).unwrap()
    }

    #[test]
    fn what_is_sown_takes_the_place_of_every_key() {
        assert!(Fielded::default().sowing().is_none(), "it has no directory");
        let dir = tempfile::tempdir().unwrap();
        let mut keys = Fielded::new(dir.path()).unwrap();
        for key in [3, 200] {
            let write = |held: &mut Versions| *held = Versions::once(Version::new(1), &[9]);
            keys.write(&[key], Version::new(1), write).unwrap();
        }
        let sowing = keys.sowing().unwrap();
        let sow = |parts: &[(u8, u8)]| -> Vec<Sown> {
            let each = parts.iter().map(|&(from, to)| {
                let before = from.checked_sub(1).map(|key| Fielded::label(&[key]));
                let after = (to < 9).then(|| Fielded::label(&[to]));
                let between = (before.as_deref(), after.as_deref());
                sowing.write(between, leaves(from..to)).unwrap()
            });
            each.collect()
        };
        let was = all(&keys);
        for parts in [&[][..], &[(0, 4)], &[(4, 9)], &[(4, 9), (0, 4)]] {
            assert!(keys.sow(sow(parts)).is_err(), "{parts:?}");
            assert_eq!(all(&keys), was, "it is as it was");
        }
        let plots = keys.sow(sow(&[(0, 4), (4, 5), (5, 9)])).unwrap();
        assert_eq!(all(&keys), leaves(0..9));
        assert!(plots.len() >= 3, "each has its own");
        assert_eq!((keys.count(), keys.waiting()), (9, 0));
        let tallies = &keys.kept.as_ref().unwrap().tallies;
        assert_eq!(tallies.stretches().len(), 1, "they weigh little together");
        let none = sowing.write((None, None), StateLeaves::new());
        assert!(none.is_err(), "no key says where that lies");
        let mut turned = leaves(0..2);
        turned.reverse();
        assert!(sowing.write((None, None), turned).is_err(), "out of order");
    }
}
