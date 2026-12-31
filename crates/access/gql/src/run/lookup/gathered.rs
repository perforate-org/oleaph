//! The entries of an index in several stretches of it, no more of them than it takes to
//! know what is in some set of these and in others as well.
//!
//! What has all of several terms is in the stretch of each. Nothing tells which of these
//! is short, and one may be of half of all there is. So the first few entries of each are
//! asked for at once, and then more: once all of one stretch are there, what is wanted is
//! among these.

use std::collections::BTreeMap;

use oleaph_shares::{Full, Lease};

use super::{Entries, Entry};
use crate::catalog::index::entry::Stretch;
use crate::catalog::mark::Mark;
use crate::run::Broken;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::graph::{Beginning, Graph};

/// How many entries of each stretch are asked for, one time after another.
const MOST: [u32; 4] = [256, 4_096, 65_536, u32::MAX];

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
pub(super) struct Gathered {
    read: BTreeMap<Stretch, Read>,
    /// What the entries take.
    lease: Lease,
}

impl Gathered {
    /// All that is in each of `whole`, and enough of each of `every` for
    /// [`Self::within`], counted by `lease`; with the mark that `graph` has.
    pub(super) async fn of<G: Graph>(
        graph: &G,
        lease: Lease,
        whole: Vec<Stretch>,
        every: &[&Every],
    ) -> Result<(Option<Mark>, Self), Broken<G::Error>> {
        let mut gathered = Self {
            read: BTreeMap::new(),
            lease,
        };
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
            let listing = graph.beginnings(&wanted).await.map_err(Broken::Unread)?;
            mark = mark.max(Some(listing.mark));
            gathered.add(wanted, listing.entries)?;
        }
        Ok((mark, gathered))
    }

    /// Adds the `entries` of each of the stretches that begin so, if there is room for
    /// them.
    fn add(&mut self, beginnings: Vec<Beginning>, entries: Vec<Vec<Entry>>) -> Result<(), Full> {
        for (one, its) in beginnings.into_iter().zip(entries) {
            let read = if one.most == u32::MAX || one.has_all(its.len()) {
                self.lease.add(Weigh::weigh_all(&its))?;
                Read::All(its)
            } else {
                Read::First
            };
            let _first = self.read.insert(one.stretch, read);
        }
        Ok(())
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
        match self.read.get(stretch)? {
            Read::All(entries) => Some(entries),
            Read::First => None,
        }
    }

    /// What is in the stretches of `set`, if all of it was read.
    fn all(&self, set: &[Stretch]) -> Option<Vec<&Entries>> {
        set.iter().map(|stretch| self.entries(stretch)).collect()
    }

    /// What `read` makes of all that is in each of `whole` and of what is within each of
    /// `every`, where `whom` tells whose an entry is.
    pub(super) fn at<T>(
        &self,
        (whole, every): (&[Stretch], &[Every]),
        whom: impl Fn(&Entry) -> Vec<u8>,
        read: impl FnOnce(&[&Entries]) -> T,
    ) -> T {
        let some = every.iter().map(|sets| self.within(sets, &whom));
        let some: Vec<_> = some.collect();
        let mut entries = self.all(whole).unwrap_or_default();
        entries.extend(some.iter().map(Vec::as_slice));
        read(&entries)
    }

    /// An entry for each that has one in each set of `every`, as far as is known: maybe
    /// for a few others.
    fn within(&self, every: &Every, whom: impl Fn(&Entry) -> Vec<u8>) -> Vec<Entry> {
        let sets = every.iter().filter_map(|set| {
            let entries = self.all(set)?.into_iter().flatten();
            let entries = entries.map(|entry| (whom(entry), entry));
            Some(entries.collect::<BTreeMap<_, _>>())
        });
        let mut sets: Vec<_> = sets.collect();
        sets.sort_by_key(BTreeMap::len);
        let Some((fewest, others)) = sets.split_first() else {
            return Vec::new();
        };
        let found = fewest.iter();
        let found = found.filter(|(who, _)| others.iter().all(|other| other.contains_key(*who)));
        found.map(|(_, entry)| (*entry).clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_shares::{Full, Room};

    use super::{Entry, Gathered};
    use crate::catalog::index::Sharing;
    use crate::plan::access::tests::look;
    use crate::run::graph::Beginning;

    /// So many bytes at a time are taken.
    const PIECE: usize = 65_536;

    #[test]
    fn what_is_kept_of_an_index_is_counted_and_has_a_bound() {
        let stretch = look(&[1], Sharing::Many, &[]).index.shelf(None).all();
        let stretch = stretch.unwrap();
        // An entry that takes just as much as is taken at a time.
        let long = PIECE - size_of::<Entry>();
        let entry = || (vec![0; long - 1], vec![0; 1]);
        let room = Room::for_most(2 * PIECE);
        let mut gathered = Gathered {
            read: BTreeMap::new(),
            lease: room.keep(),
        };
        let mut add = |most, many| {
            let entries = (0..many).map(|_| entry()).collect();
            let stretch = stretch.clone();
            gathered.add(vec![Beginning { stretch, most }], vec![entries])
        };
        assert_eq!(add(2, 2), Ok(()));
        assert_eq!(room.taken(), 0, "there may be more, and none is kept");
        assert_eq!(add(4, 2), Ok(()));
        assert_eq!(room.taken(), 2 * PIECE);
        assert_eq!(add(u32::MAX, 1), Err(Full::default()));
        drop(gathered);
        assert_eq!(room.taken(), 0);
    }
}
