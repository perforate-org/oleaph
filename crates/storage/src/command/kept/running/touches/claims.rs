//! Who touched which keys, to find those that are in the way of a call without
//! a look at each.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use super::Touches;
use crate::command::txn::KeyRange;

/// Those that touched each key, by their places.
type Places = BTreeMap<Vec<u8>, BTreeSet<u64>>;

/// What is held for several calls, each at a place of its own, by key.
///
/// It tells what [`Touches::holds_back`] of each would, and takes as long as
/// those take that share a key with the call, not as all of them: but for those
/// that read a range of keys, which are all looked at where a call writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Claims {
    written: Places,
    read: Places,
    ranges: BTreeMap<u64, Vec<KeyRange>>,
}

impl Claims {
    /// None.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            written: BTreeMap::new(),
            read: BTreeMap::new(),
            ranges: BTreeMap::new(),
        }
    }

    /// Holds what `touched` says for the call at `place`, for which nothing is
    /// held.
    pub fn hold(&mut self, place: u64, touched: &Touches) {
        add_all(&mut self.written, touched.written(), place);
        add_all(&mut self.read, touched.read(), place);
        let ranges: Vec<_> = touched.ranges().cloned().collect();
        if !ranges.is_empty() {
            let _none = self.ranges.insert(place, ranges);
        }
    }

    /// Lets go of what `touched` says, which is held for the call at `place`.
    pub fn release(&mut self, place: u64, touched: &Touches) {
        drop_all(&mut self.written, touched.written(), place);
        drop_all(&mut self.read, touched.read(), place);
        let _ranges = self.ranges.remove(&place);
    }

    /// Whether one of the calls that `counts` holds back one that touches
    /// `touched`.
    pub fn hold_back(&self, touched: &Touches, counts: impl Fn(u64) -> bool) -> bool {
        let any = |places: &BTreeSet<u64>| places.iter().any(|place| counts(*place));
        let by = |places: &Places, key: &[u8]| places.get(key).is_some_and(any);
        let mut writes = touched.written();
        let mut reads = touched.read();
        let mut ranges = touched.ranges();
        writes.any(|key| by(&self.written, key) || by(&self.read, key) || self.ranged(key, &counts))
            || reads.any(|key| by(&self.written, key))
            || ranges.any(|range| self.writes_in(range, any))
    }

    /// Whether one of the calls that `counts` read a range that `key` lies in.
    fn ranged(&self, key: &[u8], counts: impl Fn(u64) -> bool) -> bool {
        let mut ranges = self.ranges.iter();
        ranges.any(|(place, read)| read.iter().any(|range| range.contains(key)) && counts(*place))
    }

    /// Whether `any` is so of those that wrote some key of `range`.
    fn writes_in(&self, range: &KeyRange, any: impl Fn(&BTreeSet<u64>) -> bool) -> bool {
        // One that ends before it starts holds nothing, and is none to ask for.
        if !range.is_ordered() {
            return false;
        }
        let within: (Bound<&[u8]>, Bound<&[u8]>) = (range.start(), range.end());
        let mut written = self.written.range::<[u8], _>(within);
        written.any(|(_, places)| any(places))
    }
}

/// Adds `place` to those of each of `keys`.
fn add_all<'key>(places: &mut Places, keys: impl Iterator<Item = &'key [u8]>, place: u64) {
    for key in keys {
        let _new = places.entry(key.to_vec()).or_default().insert(place);
    }
}

/// Takes `place` from those of each of `keys`.
fn drop_all<'key>(places: &mut Places, keys: impl Iterator<Item = &'key [u8]>, place: u64) {
    for key in keys {
        if let Some(held) = places.get_mut(key) {
            let _was = held.remove(&place);
            if held.is_empty() {
                let _none = places.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::{btree_set, vec};
    use proptest::prelude::*;

    use super::*;
    use crate::command::txn::ReadSet;

    fn key() -> impl Strategy<Value = Vec<u8>> {
        (0_u8..6).prop_map(|key| vec![key])
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            key().prop_map(Bound::Included),
            key().prop_map(Bound::Excluded),
            Just(Bound::Unbounded),
        ]
    }

    fn touches() -> impl Strategy<Value = Touches> {
        let range = (bound(), bound()).prop_map(|(start, end)| {
            let [start, end] = [&start, &end].map(|bound| bound.as_ref().map(Vec::as_slice));
            KeyRange::new(start, end)
        });
        let read = (btree_set(key(), 0..3), vec(range, 0..2));
        (read, btree_set(key(), 0..3)).prop_map(|((keys, ranges), written)| Touches {
            read: ReadSet::new(keys, ranges),
            written,
        })
    }

    proptest! {
        #[test]
        fn they_hold_back_what_one_of_them_does(
            held in vec((touches(), any::<bool>(), any::<bool>()), 0..5),
            call in touches(),
        ) {
            let mut claims = Claims::new();
            let places = || (0_u64..).zip(&held);
            for (place, (touched, _, _)) in places() {
                claims.hold(place, touched);
            }
            for (place, (touched, stays, _)) in places() {
                if !stays {
                    claims.release(place, touched);
                }
            }
            let counts = |at: u64| places().any(|(place, (_, _, does))| place == at && *does);
            let one = held.iter().any(|(touched, stays, does)| {
                *stays && *does && touched.holds_back(&call)
            });
            prop_assert_eq!(claims.hold_back(&call, counts), one);
            for (place, (touched, stays, _)) in places() {
                if *stays {
                    claims.release(place, touched);
                }
            }
            prop_assert_eq!(claims, Claims::new(), "nothing is left");
        }
    }
}
