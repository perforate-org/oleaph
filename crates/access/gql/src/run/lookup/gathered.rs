//! The entries of an index in several stretches of it, no more of them than it takes to
//! know what is in some set of these and in others as well.
//!
//! What has all of several terms is in the stretch of each. Nothing tells which of these
//! is short, and one may be of half of all there is. So the first few entries of each are
//! asked for at once, and then more: once all of one stretch are there, what is wanted is
//! among these.

use std::collections::BTreeMap;

use super::{Entries, Entry};
use crate::catalog::index::entry::Stretch;
use crate::catalog::mark::Mark;
use crate::run::graph::{Beginning, Graph};

/// How many entries of each stretch are asked for, one time after another.
const MOST: [u32; 4] = [1 << 8, 1 << 12, 1 << 16, u32::MAX];

/// Sets of stretches, each ascending and apart: what is wanted has an entry in each set.
pub(super) type Every = Vec<Vec<Stretch>>;

/// What was read of a stretch.
enum Read {
    /// All of its entries.
    All(Vec<Entry>),
    /// Some.
    First,
}

/// What was read of some stretches.
#[derive(Default)]
pub(super) struct Gathered(BTreeMap<Stretch, Read>);

impl Gathered {
    /// All that is in each of `whole`, and enough of each of `every` for
    /// [`Self::within`]; with the mark that `graph` has.
    pub(super) async fn of<G: Graph>(
        graph: &G,
        whole: Vec<Stretch>,
        every: &[&Every],
    ) -> Result<(Option<Mark>, Self), G::Error> {
        let mut gathered = Self::default();
        let mut mark = None;
        let mut whole: BTreeMap<_, _> = whole.into_iter().map(|one| (one, u32::MAX)).collect();
        for most in MOST {
            let mut wanted: BTreeMap<_, _> =
                gathered.missing(every).map(|one| (one, most)).collect();
            // Of one that is wanted both ways, all is.
            wanted.append(&mut whole);
            if wanted.is_empty() {
                break;
            }
            let wanted = wanted.into_iter();
            let wanted = wanted.map(|(stretch, upto)| Beginning {
                stretch,
                most: upto,
            });
            let wanted: Vec<_> = wanted.collect();
            let listing = graph.beginnings(&wanted).await?;
            mark = mark.max(Some(listing.mark));
            gathered.add(wanted, listing.entries);
        }
        Ok((mark, gathered))
    }

    /// Adds the `entries` of each of the stretches that begin so.
    fn add(&mut self, beginnings: Vec<Beginning>, entries: Vec<Vec<Entry>>) {
        let read = beginnings.into_iter().zip(entries);
        self.0.extend(read.map(|(one, its)| {
            let is_all = one.most == u32::MAX || one.has_all(its.len());
            let all = is_all.then_some(its);
            (one.stretch, all.map_or(Read::First, Read::All))
        }));
    }

    /// The stretches of which more is to be read for one of `every`.
    fn missing(&self, every: &[&Every]) -> impl Iterator<Item = Stretch> {
        let is_known = |sets: &Every| sets.iter().any(|set| self.all(set).is_some());
        let unknown = every.iter().filter(|sets| !is_known(sets));
        let all = unknown.flat_map(|sets| sets.iter().flatten());
        let missing = all.filter(|stretch| self.entries(stretch).is_none());
        missing.cloned().collect::<Vec<_>>().into_iter()
    }

    /// What is in `stretch`, if all of it was read.
    fn entries(&self, stretch: &Stretch) -> Option<&Entries> {
        match self.0.get(stretch)? {
            Read::All(entries) => Some(entries),
            Read::First => None,
        }
    }

    /// What is in the stretches of `set`, if all of it was read.
    fn all(&self, set: &[Stretch]) -> Option<Vec<&Entries>> {
        set.iter().map(|stretch| self.entries(stretch)).collect()
    }

    /// What `read` makes of all that is in each of `whole` and of what is within each of
    /// `every`.
    pub(super) fn at<T>(
        &self,
        (whole, every): (&[Stretch], &[Every]),
        read: impl FnOnce(&[&Entries]) -> T,
    ) -> T {
        let some = every.iter().map(|sets| self.within(sets));
        let some: Vec<_> = some.collect();
        let mut entries = self.all(whole).unwrap_or_default();
        entries.extend(some.iter().map(Vec::as_slice));
        read(&entries)
    }

    /// An entry for each that has one in each set of `every`, as far as is known: maybe
    /// for a few others.
    fn within(&self, every: &Every) -> Vec<Entry> {
        let sets = every.iter().filter_map(|set| {
            let entries = set.iter().zip(self.all(set)?);
            let of_whom = |stretch: &Stretch, key: &[u8]| {
                // They have what they are of behind what all of these begin with.
                key.get(stretch.start.len()..).unwrap_or_default().to_vec()
            };
            let entries = entries.flat_map(|(stretch, entries)| {
                let each = entries.iter();
                each.map(move |entry| (of_whom(stretch, &entry.0), entry))
            });
            Some(entries.collect::<BTreeMap<_, _>>())
        });
        let mut sets: Vec<_> = sets.collect();
        sets.sort_by_key(BTreeMap::len);
        let Some((fewest, others)) = sets.split_first() else {
            return Vec::new();
        };
        let found = fewest.iter();
        let found = found.filter(|(whom, _)| others.iter().all(|other| other.contains_key(*whom)));
        found.map(|(_, entry)| (*entry).clone()).collect()
    }
}
