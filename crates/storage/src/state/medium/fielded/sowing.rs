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
