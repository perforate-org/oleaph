//! Making the keys of a state another's, of which only what differs is at
//! hand.

use std::collections::BTreeSet;
use std::ops::Bound;

use oleaph_field::{FieldError, Fields, Written};

use super::label::{key_of, label};
use super::{Fielded, Gathered, Gathering, StateLeaves, digest};
use crate::state::medium::paged::decode;
use crate::state::medium::{Gathers as _, Keys as _, Lanes as _, Medium as _, PagedError, Swept};
use crate::state::{Depth, Footprint, Version, Versions};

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
    /// These take the place of any there, all of which are among them: it need
    /// not look for others.
    Hold(StateLeaves),
}

/// About how many bytes it changed wait in memory before some are written into
/// files, if they are to be: enough that few files are written twice.
const BULK: u64 = 16 << 20;

/// The keys of a state on the way to being another's, a part at a time in
/// the order of the keys: a key in none of the parts goes.
///
/// The parts may be more than fit in memory together: what they changed can
/// be written into files [meanwhile](Self::gathering).
#[derive(Debug)]
pub struct Mending {
    keys: Fielded,
    newest: Version,
    /// The last key of the parts so far.
    after: Option<Vec<u8>>,
    /// What it changed since it last told.
    written: Vec<Written>,
    /// How many bytes of changes may wait in memory.
    most: u64,
    /// How many of them are written into files at once.
    bulk: u64,
}

impl Mending {
    /// That of `keys`, none of whose versions is to be newer than `newest`.
    #[must_use]
    pub fn new(keys: Fielded, newest: Version) -> Self {
        // What waited before it began is not its own to write.
        let most = keys.changed().bytes().saturating_add(BULK);
        Self {
            keys,
            newest,
            after: None,
            written: Vec::new(),
            most,
            bulk: BULK,
        }
    }

    /// The same, of whose changes `bulk` bytes may wait in memory: what tests
    /// see it do with few keys.
    #[cfg(test)]
    pub(in crate::state) const fn of_at_most(mut self, bulk: u64) -> Self {
        (self.most, self.bulk) = (bulk, bulk);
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
                let set = self.read(&leaves)?;
                if let Some((last, _)) = set.last() {
                    let same = self.clear(Bound::Included(last), &set)?;
                    self.set(set, &same)?;
                }
            }
            Mend::Hold(leaves) => {
                let set = self.read(&leaves)?;
                self.set(set, &BTreeSet::new())?;
            }
        }
        Ok(())
    }

    /// Goes on through some stretches of keys side by side, each as `take`
    /// does with a part of these keys that is its own: `first`, and those in
    /// `rest` in order, each with the last label before it.
    ///
    /// # Errors
    ///
    /// As `take`, or when a key cannot be read: the keys are then of no use.
    pub fn split<T: Send, E: From<PagedError> + Send>(
        &mut self,
        first: T,
        rest: Vec<(Vec<u8>, T)>,
        take: impl Fn(&mut Self, T) -> Result<(), E> + Sync,
    ) -> Result<(), E> {
        if rest.is_empty() {
            return take(self, first);
        }
        let mut stretches = vec![first];
        let mut before = vec![self.after.take()];
        for (last, stretch) in rest {
            before.push(Some(key(&last)?.to_vec()));
            stretches.push(stretch);
        }
        // What lies between two stretches is of the later one.
        let next = |last: &Vec<u8>| [last.as_slice(), &[0]].concat();
        let cuts: Vec<_> = before.iter().skip(1).flatten().map(next).collect();
        let lanes = self.keys.part_apart(&cuts)?.into_iter().zip(before);
        let lanes = lanes.map(|(keys, after)| Self {
            keys,
            after,
            written: Vec::new(),
            ..*self
        });
        let tasks = lanes.zip(stretches).collect();
        let done = oleaph_hands::split(tasks, oleaph_hands::most(), |(mut lane, stretch)| {
            take(&mut lane, stretch)?;
            Ok::<_, E>(lane)
        })?;
        let mut keys = Vec::with_capacity(done.len());
        for lane in done {
            keys.push(lane.keys);
            self.after = lane.after;
            self.written.extend(lane.written);
        }
        self.keys.unite(keys)?;
        Ok(())
    }

    /// The keys that `leaves` are, with what they hold: those after the ones
    /// so far, in order.
    fn read(&self, leaves: &StateLeaves) -> Result<Vec<(Vec<u8>, Versions)>, PagedError> {
        let set = leaves
            .iter()
            .map(|(label, content)| Ok((key(label)?.to_vec(), decode(content, self.newest)?)));
        let set = set.collect::<Result<Vec<_>, PagedError>>()?;
        if let Some((first, _)) = set.first() {
            self.follows(first)?;
        }
        let is_sorted = set.is_sorted_by(|(one, _), (next, _)| one < next);
        is_sorted
            .then_some(set)
            .ok_or_else(|| FieldError::Order.into())
    }

    /// Has the keys of `set` hold what it says, but for those that are the
    /// `same` already, and goes on after them.
    fn set(
        &mut self,
        set: Vec<(Vec<u8>, Versions)>,
        same: &BTreeSet<usize>,
    ) -> Result<(), PagedError> {
        self.after = set
            .last()
            .map(|(last, _)| last.clone())
            .or_else(|| self.after.take());
        for (_, (key, versions)) in (0..).zip(set).filter(|(at, _)| !same.contains(at)) {
            self.written
                .push((label(&key), digest(&(&versions).into())));
            self.keys.set(&key, self.newest, Some(versions))?;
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
        for record in self.keys.range(start, end, Depth::whole(self.newest)) {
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
            self.written.push((label(&key), None));
        }
        Ok(same)
    }

    /// The leaves that changed since this last told, in order, as
    /// [`Fielded::written`] gives them: what brings a tree over the keys up to
    /// date.
    #[must_use]
    pub fn written(&mut self) -> Vec<Written> {
        let mut written = std::mem::take(&mut self.written);
        written.sort_unstable();
        written
    }

    /// Some of what changed, to write into files, if much waits in memory: not
    /// for keys that have no directory.
    #[must_use]
    pub fn gathering(&self) -> Option<Gathering> {
        let is_much = self.keys.changed().bytes() > self.most;
        is_much
            .then(|| self.keys.gathering_of(self.bulk.max(1)))
            .flatten()
    }

    /// Whether more changes wait in memory than may once those of one
    /// [gathering](Self::gathering) left it.
    #[must_use]
    pub fn is_behind(&self) -> bool {
        self.keys.changed().bytes() > self.most.saturating_add(self.bulk)
    }

    /// Goes by the files `gathered` for the keys they took, which leave
    /// memory.
    ///
    /// # Errors
    ///
    /// As [`Gathers::install`](super::Gathers::install).
    pub fn install(&mut self, gathered: &Gathered) -> Result<(), PagedError> {
        self.keys.install(gathered)
    }

    /// The fields of the keys so far: see [`Fielded::fields`].
    #[must_use]
    pub fn fields(&self) -> Option<&Fields> {
        self.keys.fields()
    }

    /// What a tree over the keys so far goes by to name the files `gathered`:
    /// see [`Fielded::since`].
    #[must_use]
    pub fn since(&self, gathered: &Gathered) -> Option<(&Fields, Vec<Written>)> {
        self.keys.since(gathered)
    }

    /// Takes out the keys after the last part: those of the state are the
    /// ones there are then.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub fn end(&mut self) -> Result<(), PagedError> {
        let _none = self.clear(Bound::Unbounded, &[])?;
        Ok(())
    }

    /// The keys, once every part was taken and it [ended](Self::end).
    #[must_use]
    pub fn finish(self) -> Fielded {
        self.keys
    }
}

/// The key whose label is `label`.
fn key(label: &[u8]) -> Result<&[u8], PagedError> {
    Ok(key_of(label).ok_or(FieldError::Order)?)
}
