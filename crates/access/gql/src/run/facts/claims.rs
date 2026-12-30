//! What only one may have, told as soon as an edit is over: before the changes
//! are made, when it is told of all of them.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use crate::catalog::index::entry::Place;
use crate::row::element::Owner;
use crate::run::fault::Fault;

/// Who is to have what only one may, as far as that was asked.
#[derive(Debug, Clone, Default)]
pub(super) struct Claims {
    /// What was written since then.
    written: BTreeSet<Owner>,
    /// Who came last to where the graph had none, or one that left.
    held: BTreeMap<Place, Owner>,
}

/// Values that something came to have and that only one may: whether another has
/// them, the graph is to say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Claimed(Vec<Place>);

impl Claimed {
    /// The keys that tell who has them, if anyone.
    #[must_use]
    pub fn keys(&self) -> Vec<Vec<u8>> {
        self.0.iter().map(Place::key).collect()
    }

    /// Nothing, if nothing else has any of it by what is `holding`, where the graph
    /// has `told` under each of the [keys](Self::keys).
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when something does.
    pub(super) fn granted(
        &self,
        told: &[Option<Vec<u8>>],
        holding: &impl Holding,
    ) -> Result<(), Fault> {
        for (place, kept) in self.0.iter().zip(told) {
            let Some(kept) = kept else { continue };
            let has = |owner| holding.has(owner, place);
            if holding.told(place, kept).map_or(Ok(true), has)? {
                return Err(taken(place));
            }
        }
        Ok(())
    }
}

/// That two are to have `place`.
fn taken(place: &Place) -> Fault {
    Fault::Taken(Some(place.doubled()))
}

/// What was written, for whoever asks what of it only one may have.
pub(super) trait Holding {
    /// What `owner` had that only one may before any of it was written, but for what
    /// is new to the graph, and what it has now; `None` for what is not there.
    fn turned(&self, owner: Owner) -> Result<Option<Turned>, Fault>;

    /// Whether `owner`, which had `place` once, still does.
    fn has(&self, owner: Owner, place: &Place) -> Result<bool, Fault>;

    /// Whether the graph knows nothing yet of the index of `place`.
    fn is_new(&self, place: &Place) -> bool;

    /// What the entry of `place` that keeps `kept` tells of.
    fn told(&self, place: &Place, kept: &[u8]) -> Option<Owner>;
}

/// What something that was written has that only one may.
#[derive(Debug)]
pub(super) struct Turned {
    /// What it had and has no more.
    pub lost: BTreeSet<Place>,
    /// All that it has.
    pub has: Vec<Place>,
}

impl Claims {
    /// Has `owners` be asked about, of which something was written.
    pub(super) fn write(&mut self, owners: impl IntoIterator<Item = Owner>) {
        self.written.extend(owners);
    }

    /// What was written came to have that only one may since this was last asked,
    /// where nothing else that was written has it.
    ///
    /// # Errors
    ///
    /// [`Fault::Taken`] when something else has, and [`Fault::Unordered`].
    pub(super) fn claim(&mut self, holding: &impl Holding) -> Result<Claimed, Fault> {
        let mut claimed = Vec::new();
        for owner in mem::take(&mut self.written) {
            let came = self.comes_to(owner, holding)?;
            // Of an index that is new the graph has nothing, and what somebody left
            // was asked about already.
            let is_asked =
                |place: &&Place| !self.held.contains_key(place) && !holding.is_new(place);
            claimed.extend(came.iter().filter(is_asked).cloned());
            self.held
                .extend(came.into_iter().map(|place| (place, owner)));
        }
        Ok(Claimed(claimed))
    }

    /// What `owner` has that only one may, but for what it had before, or as this
    /// was last asked, and nobody was given since.
    fn comes_to(&self, owner: Owner, holding: &impl Holding) -> Result<Vec<Place>, Fault> {
        let Some(Turned { lost, has }) = holding.turned(owner)? else {
            return Ok(Vec::new());
        };
        let mut came = Vec::new();
        for place in has {
            let is_new = match self.held.get(&place) {
                Some(other) if *other == owner => false,
                Some(other) if holding.has(*other, &place)? => return Err(taken(&place)),
                Some(_) => true,
                None => !lost.contains(&place),
            };
            came.extend(is_new.then_some(place));
        }
        Ok(came)
    }
}
