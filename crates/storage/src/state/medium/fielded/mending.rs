//! Making the keys of a state another's, of which only what differs is at
//! hand.

use std::collections::BTreeSet;
use std::ops::Bound;

use oleaph_field::FieldError;

use super::label::key_of;
use super::{Fielded, StateLeaves};
use crate::state::medium::paged::decode;
use crate::state::medium::{Gathers as _, Keys as _, Medium as _, PagedError, Swept};
use crate::state::{Footprint, Version, Versions};

/// What some keys of a state are to become: see [`Mending`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mend {
    /// The keys whose [labels](super::Fielded::label) are from the first to the
    /// last stay as they are.
    Stay(Vec<u8>, Vec<u8>),
    /// The keys after those before it stay as they are, up to the one whose
    /// label this is.
    Further(Vec<u8>),
    /// These take the place of any there.
    Are(StateLeaves),
}

/// About how many bytes of changes wait in memory before they are written
/// into files, if they are to be: enough that few files are written twice.
const BULK: u64 = 16 << 20;

/// The keys of a state on the way to being another's, a part at a time in
/// the order of the keys: a key in none of the parts goes.
///
/// The parts may be more than fit in memory together: what they changed can
/// be written into files [meanwhile](Self::relieve).
#[derive(Debug)]
pub struct Mending {
    keys: Fielded,
    newest: Version,
    /// The last key of the parts so far.
    after: Option<Vec<u8>>,
    altered: Altered,
    /// How many bytes of changes may wait in memory.
    bulk: u64,
}

/// Which keys changed as the keys of a state became another's.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Altered {
    /// These, or some of them: no other did.
    Keys(Vec<Vec<u8>>),
    /// Too many to tell: they are in files.
    Many,
}

impl Mending {
    /// That of `keys`, none of whose versions is to be newer than `newest`.
    #[must_use]
    pub const fn new(keys: Fielded, newest: Version) -> Self {
        Self {
            keys,
            newest,
            after: None,
            altered: Altered::Keys(Vec::new()),
            bulk: BULK,
        }
    }

    /// The same, of whose changes `bulk` bytes may wait in memory: what tests
    /// see it do with few keys.
    #[cfg(test)]
    pub(in crate::state) const fn of_at_most(mut self, bulk: u64) -> Self {
        self.bulk = bulk;
        self
    }

    /// What the keys so far in memory hold: of those in a directory, the ones
    /// not in its files yet.
    #[must_use]
    pub fn changed(&self) -> Footprint {
        self.keys.changed()
    }

    /// How many those are.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.keys.waiting()
    }

    /// Goes on to `part`, the keys after those before it.
    ///
    /// # Errors
    ///
    /// When it is not after them, a content does not decode, or a key cannot
    /// be read: the keys are then of no use.
    pub fn take(&mut self, part: Mend) -> Result<(), PagedError> {
        match part {
            Mend::Stay(first, last) => {
                let (first, last) = (key(&first)?, key(&last)?);
                self.follows(first)?;
                if last < first {
                    return Err(FieldError::Order.into());
                }
                let _none = self.clear(Bound::Excluded(first), &[])?;
                self.after = Some(last.to_vec());
            }
            Mend::Further(last) => {
                let last = key(&last)?;
                self.follows(last)?;
                self.after = Some(last.to_vec());
            }
            Mend::Are(leaves) => {
                let newest = self.newest;
                let set = leaves
                    .iter()
                    .map(|(label, content)| Ok((key(label)?.to_vec(), decode(content, newest)?)));
                let set = set.collect::<Result<Vec<_>, PagedError>>()?;
                let ends = set.first().zip(set.last());
                let Some(((first, _), (last, _))) = ends else {
                    return Ok(());
                };
                self.follows(first)?;
                if !set.is_sorted_by(|(one, _), (next, _)| one < next) {
                    return Err(FieldError::Order.into());
                }
                let last = last.clone();
                let same = self.clear(Bound::Included(&last), &set)?;
                self.after = Some(last);
                for (_, (key, versions)) in (0..).zip(set).filter(|(at, _)| !same.contains(at)) {
                    self.keys.set(&key, newest, Some(versions))?;
                    self.note(key);
                }
            }
        }
        Ok(())
    }

    /// Whether `first` is after every key so far.
    fn follows(&self, first: &[u8]) -> Result<(), FieldError> {
        let is_next = self.after.as_deref().is_none_or(|after| after < first);
        is_next.then_some(()).ok_or(FieldError::Order)
    }

    /// Takes the keys out after those so far, up to `end`, but for those that
    /// `set` has, and returns which of `set` they have just as it does.
    fn clear(
        &mut self,
        end: Bound<&[u8]>,
        set: &[(Vec<u8>, Versions)],
    ) -> Result<BTreeSet<usize>, PagedError> {
        let start = self.after.as_deref();
        let start = start.map_or(Bound::Unbounded, Bound::Excluded);
        let mut same = BTreeSet::new();
        let mut gone = Vec::new();
        for record in self.keys.range(start, end, self.newest) {
            let (key, held) = record?;
            let at = set.binary_search_by(|(one, _)| one.as_slice().cmp(&key));
            match at.ok().and_then(|at| set.get(at)) {
                None => gone.push(key.into_owned()),
                Some((_, versions)) if *held.into_versions() == *versions => same.extend(at),
                Some(_) => {}
            }
        }
        for key in gone {
            let _gone =
                self.keys
                    .sweep_key(&key, self.newest, |_| true, |_, _| (Swept::Gone, ()))?;
            self.note(key);
        }
        Ok(same)
    }

    /// Notes that `key` changed.
    fn note(&mut self, key: Vec<u8>) {
        if let Altered::Keys(keys) = &mut self.altered {
            keys.push(key);
        }
    }

    /// Writes what changed into files, if that is much, and lets it go from
    /// memory: keys that have no directory stay there.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written: the keys are then of no use.
    pub fn relieve(&mut self) -> Result<(), PagedError> {
        while self.keys.changed().bytes() > self.bulk
            && let Some(gathering) = self.keys.gathering_of(self.bulk.max(1))
        {
            self.altered = Altered::Many;
            self.keys.install(&gathering.write()?)?;
        }
        Ok(())
    }

    /// The keys once every part was taken, and which of them changed.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn finish(mut self) -> Result<(Fielded, Altered), PagedError> {
        let _none = self.clear(Bound::Unbounded, &[])?;
        Ok((self.keys, self.altered))
    }
}

/// The key whose label is `label`.
fn key(label: &[u8]) -> Result<&[u8], PagedError> {
    Ok(key_of(label).ok_or(FieldError::Order)?)
}
