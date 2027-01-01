//! Who watches a place, among many who watch many.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_graph::Spot;

use crate::reads::{Look, Looked, Reads};
use crate::recent::Touch;
use crate::stretch::{Place, Stretch};

use self::apart::{Apart, Kept};
use self::stretches::Stretches;

mod apart;
mod stretches;

/// One watch, of those a registry has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WatchId(u64);

impl WatchId {
    pub(crate) const fn new(count: u64) -> Self {
        Self(count)
    }
}

/// Some watches: mostly one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ids {
    One(WatchId),
    Many(BTreeSet<WatchId>),
}

/// Whether watches are left after one went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
    Some,
    Nothing,
}

impl Ids {
    fn add(&mut self, id: WatchId) {
        match self {
            Self::One(one) => *self = Self::Many([*one, id].into()),
            Self::Many(many) => {
                let _new = many.insert(id);
            }
        }
    }

    fn remove(&mut self, id: WatchId) -> Left {
        let is_empty = match self {
            Self::One(one) => *one == id,
            Self::Many(many) => many.remove(&id) && many.is_empty(),
        };
        if is_empty { Left::Nothing } else { Left::Some }
    }

    fn has(&self, id: WatchId) -> bool {
        match self {
            Self::One(one) => *one == id,
            Self::Many(many) => many.contains(&id),
        }
    }

    fn each(&self) -> impl Iterator<Item = WatchId> {
        let (one, many) = match self {
            Self::One(one) => (Some(*one), None),
            Self::Many(many) => (None, Some(many)),
        };
        one.into_iter().chain(many.into_iter().flatten().copied())
    }
}

/// Which watches look at which keys, and at which spots of the graph.
#[derive(Debug, Default)]
pub(crate) struct Lookers {
    keys: Index<Box<[u8]>>,
    spots: Index<Spot>,
}

impl Lookers {
    /// Adds the watch `id`, which looks at what `reads` tells.
    pub(crate) fn add(&mut self, id: WatchId, reads: &Reads) {
        self.keys.add(id, reads.looked_keys());
        self.spots.add(id, reads.looked_spots());
    }

    /// Removes it, which looked at what `reads` tells.
    pub(crate) fn remove(&mut self, id: WatchId, reads: &Reads) {
        self.keys.remove(id, reads.looked_keys());
        self.spots.remove(id, reads.looked_spots());
    }

    /// Adds the watches that look at some of what `touch` changed to `into`.
    pub(crate) fn at(&self, touch: &Touch, into: &mut Vec<WatchId>) {
        match touch {
            Touch::Key(key) => self.keys.at(key, into),
            Touch::Keys(keys) => self.keys.within(keys, into),
            Touch::Spots(spots) => self.spots.within(spots, into),
        }
    }
}

/// Which watches look at which places of one kind.
#[derive(Debug)]
struct Index<P> {
    /// By the places looked at one by one, which most are.
    places: BTreeMap<P, Ids>,
    /// Stretches that met none of these when they came.
    apart: Apart<P>,
    /// The others.
    stretches: Stretches<P>,
}

impl<P: Place> Default for Index<P> {
    fn default() -> Self {
        Self {
            places: BTreeMap::new(),
            apart: Apart::default(),
            stretches: Stretches::default(),
        }
    }
}

impl<P: Place> Index<P> {
    /// Adds the watch `id`, which looks at `looked`.
    pub(crate) fn add(&mut self, id: WatchId, looked: &Looked<P>) {
        for look in looked.looks() {
            match look {
                Look::At(place) => self.add_at(place, id),
                Look::Along(stretch) => self.add_along(stretch, id),
            }
        }
    }

    fn add_at(&mut self, place: &P, id: WatchId) {
        if let Some(ids) = self.places.get_mut(place) {
            ids.add(id);
        } else {
            let _none = self.places.insert(place.clone(), Ids::One(id));
        }
    }

    fn add_along(&mut self, stretch: Stretch<P>, id: WatchId) {
        if let Kept::Meets(stretch) = self.apart.add(stretch, id) {
            self.stretches.add(stretch, id);
        }
    }

    /// Removes it, which looked at `looked`.
    pub(crate) fn remove(&mut self, id: WatchId, looked: &Looked<P>) {
        for look in looked.looks() {
            match look {
                Look::At(place) => self.remove_at(place, id),
                Look::Along(stretch) => self.remove_along(&stretch, id),
            }
        }
    }

    fn remove_at(&mut self, place: &P, id: WatchId) {
        let ids = self.places.get_mut(place);
        if ids.is_some_and(|ids| ids.remove(id) == Left::Nothing) {
            let _gone = self.places.remove(place);
        }
    }

    fn remove_along(&mut self, stretch: &Stretch<P>, id: WatchId) {
        if self.apart.has(stretch, id) {
            self.apart.remove(stretch, id);
        } else {
            self.stretches.remove(stretch, id);
        }
    }

    /// Adds to `found` those that look at `place`.
    pub(crate) fn at(&self, place: &P, found: &mut Vec<WatchId>) {
        if let Some(ids) = self.places.get(place) {
            found.extend(ids.each());
        }
        self.apart.at(place, found);
        self.stretches.at(place, found);
    }

    /// Adds to `found` those that look at some place of `stretch`, each once
    /// or more.
    pub(crate) fn within(&self, stretch: &Stretch<P>, found: &mut Vec<WatchId>) {
        let places = self.places.range(stretch.start()..);
        let places = places.take_while(|(place, _)| stretch.has(place));
        found.extend(places.flat_map(|(_, ids)| ids.each()));
        self.apart.within(stretch, found);
        self.stretches.within(stretch, found);
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Bound;

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::{Index, WatchId};
    use crate::reads::Reads;
    use crate::stretch::Stretch;
    use crate::tests::{key, span};

    fn reads() -> impl Strategy<Value = Reads> {
        (vec(key(), 0..4), vec(span(), 0..3)).prop_map(|(keys, spans)| {
            let mut reads = Reads::default();
            for key in &keys {
                reads.key(key);
            }
            for span in &spans {
                reads.keys(Bound::Included(span.start()), span.end().bound());
            }
            reads
        })
    }

    proptest! {
        /// It finds whoever a look at each one's reads does, as they come and
        /// go.
        #[test]
        fn it_finds_those_that_look_there(
            watches in vec((reads(), any::<bool>()), 0..40),
            places in vec(key(), 1..8),
            spans in vec(span(), 1..8),
        ) {
            let mut index = Index::default();
            let ids = |at: usize| WatchId(u64::try_from(at).unwrap());
            for (at, (reads, _)) in watches.iter().enumerate() {
                index.add(ids(at), reads.looked_keys());
            }
            for (at, (reads, stays)) in watches.iter().enumerate() {
                if !stays {
                    index.remove(ids(at), reads.looked_keys());
                }
            }
            let places = places.iter().map(|key| Stretch::of(key.as_slice().into()));
            let spans = spans.iter().map(Stretch::from);
            for stretch in places.chain(spans) {
                let expected: Vec<_> = { watches.iter().enumerate() }
                    .filter(|(_, (reads, stays))| *stays && reads.looked_keys().meets(&stretch))
                    .map(|(at, _)| ids(at))
                    .collect();
                let sorted = |mut found: Vec<WatchId>| {
                    found.sort_unstable();
                    found.dedup();
                    found
                };
                let mut found = Vec::new();
                index.within(&stretch, &mut found);
                prop_assert_eq!(sorted(found), &expected[..], "{:?}", &stretch);
                if stretch == Stretch::of(stretch.start().clone()) {
                    let mut there = Vec::new();
                    index.at(stretch.start(), &mut there);
                    prop_assert_eq!(sorted(there), expected, "{:?}", stretch);
                }
            }
        }
    }
}
