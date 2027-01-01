//! What a script sees of its keys: the values they held before it, and what
//! it wrote so far over them.

use std::cmp::Ordering;
use std::collections::{BTreeMap, btree_map};
use std::ops::Bound;
use std::{iter, option, vec};

use oleaph_codec::Order;

use super::Left;
use super::holding::{Entries, Held, Holding, some};
use super::worked::Recalled;
use crate::command::txn::{KeyRange, WriteBatch};
use crate::span::Window;

/// The value that `held` is, without its lifetime.
fn value(held: Option<&Held>) -> Option<&[u8]> {
    held.map(|(value, _)| value.as_slice())
}

/// What a script left keys holding, in key order: a value, or nothing.
type Writes<'written> =
    iter::Flatten<option::IntoIter<btree_map::Range<'written, Vec<u8>, Option<Held>>>>;

/// Those of `written` in `range`.
fn among<'written>(
    written: &'written BTreeMap<Vec<u8>, Option<Held>>,
    range: &KeyRange,
) -> Writes<'written> {
    let bounds = (range.start(), range.end());
    let within = range.is_ordered().then(|| written.range::<[u8], _>(bounds));
    within.into_iter().flatten()
}

/// The keys a script runs on, with what it wrote so far over them.
pub(super) struct Overlay<'held, H: ?Sized> {
    holding: &'held mut H,
    /// What each key the script wrote holds now: a value, or nothing.
    written: BTreeMap<Vec<u8>, Option<Held>>,
    /// While writes may yet be undone, what each key written since held
    /// in `written` before, oldest first.
    undo: Option<Vec<Undo>>,
    toll: Toll,
}

/// What a script moved, as the instructions that would take as long.
#[derive(Debug, Clone, Copy, Default)]
struct Toll(u64);

impl Toll {
    /// What coming to one key counts as. A byte of a value counts as one.
    const KEY: u64 = 100;

    /// Counts a value read or written, if there was one.
    fn value(&mut self, value: Option<&[u8]>) {
        let bytes = value.map_or(0, <[u8]>::len);
        self.0 = self
            .0
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
    }

    /// Counts a key it came to in a range, whether it is one of those it
    /// found or not.
    const fn key(&mut self) {
        self.0 = self.0.saturating_add(Self::KEY);
    }
}

/// A key a script wrote, and what `written` held for it before: nothing
/// when the script had not written it.
type Undo = (Vec<u8>, Option<Option<Held>>);

impl<'held, H: Holding + ?Sized> Overlay<'held, H> {
    pub(super) const fn new(holding: &'held mut H) -> Self {
        Self {
            holding,
            written: BTreeMap::new(),
            undo: None,
            toll: Toll(0),
        }
    }

    /// What the script moved so far, in instructions: each byte of the values
    /// it read or wrote, and each key it came to in a range.
    pub(super) const fn toll(&self) -> u64 {
        self.toll.0
    }

    /// Has moved as much as `toll` says, and no more.
    pub(super) const fn reset_toll(&mut self, toll: u64) {
        self.toll.0 = toll;
    }

    /// The result for `question`, as [`Holding::result`] finds it.
    pub(super) fn result(&mut self, question: &[u8]) -> Result<Recalled, H::Error> {
        self.holding.result(question)
    }

    /// What `key` holds now.
    pub(super) fn held(&mut self, key: &[u8]) -> Result<Option<Held>, H::Error> {
        let held = match self.written.get(key) {
            Some(written) => written.clone(),
            None => self.holding.held(key)?,
        };
        self.toll.value(value(held.as_ref()));
        Ok(held)
    }

    /// What each of `keys`, which lie beside the graph, holds.
    pub(super) fn beside(&mut self, keys: &[Vec<u8>]) -> Result<Vec<Option<Held>>, H::Error> {
        let found = self.holding.beside(keys)?;
        for held in &found {
            self.toll.value(value(held.as_ref()));
        }
        Ok(found)
    }

    /// The entries that each of `windows`, which lie beside the graph, asks
    /// for, if they are not more than `most`.
    pub(super) fn windows(
        &mut self,
        windows: &[Window],
        most: usize,
    ) -> Result<Option<Vec<Entries>>, H::Error> {
        let found = self.holding.windows(windows, most)?;
        for (_, value) in found.iter().flatten().flatten() {
            self.toll.key();
            self.toll.value(Some(value));
        }
        Ok(found)
    }

    /// Leaves `key` as `left` says.
    pub(super) fn leave(&mut self, key: &[u8], left: Left) {
        let now = match left {
            Left::Untouched => return,
            Left::Set(value, lifetime) => Some((value, lifetime)),
            Left::Removed => None,
        };
        self.write(key.to_vec(), now);
    }

    /// Leaves `key` holding `now`, as a write that may be undone.
    pub(super) fn write(&mut self, key: Vec<u8>, now: Option<Held>) {
        self.toll.value(value(now.as_ref()));
        match &mut self.undo {
            Some(undo) => {
                let before = self.written.insert(key.clone(), now);
                undo.push((key, before));
            }
            None => {
                let _before = self.written.insert(key, now);
            }
        }
    }

    /// Starts writes that [`Overlay::undo`] may undo, until
    /// [`Overlay::keep`].
    pub(super) fn save(&mut self) {
        self.undo = Some(Vec::new());
    }

    /// Whether the script wrote any key.
    pub(super) fn has_written(&self) -> bool {
        !self.written.is_empty()
    }

    /// Keeps the writes since [`Overlay::save`].
    pub(super) fn keep(&mut self) {
        self.undo = None;
    }

    /// Undoes every write, as if none had run.
    pub(super) fn forget(&mut self) {
        self.written.clear();
        self.undo = None;
    }

    /// Undoes the writes since [`Overlay::save`].
    pub(super) fn undo(&mut self) {
        for (key, before) in self.undo.take().into_iter().flatten().rev() {
            let _undone = match before {
                Some(before) => self.written.insert(key, before),
                None => self.written.remove(&key),
            };
        }
    }

    /// What the script left the keys in `range` holding, in order.
    fn writes_in(&self, range: &KeyRange) -> Writes<'_> {
        among(&self.written, range)
    }

    /// Whether the script wrote a key in `range`.
    fn writes_within(&self, range: &KeyRange) -> bool {
        self.writes_in(range).next().is_some()
    }

    /// How many keys in `range` hold a value now: counted down the keys
    /// as they were unless the script wrote one in `range`.
    pub(super) fn count(&mut self, range: &KeyRange) -> Result<u64, H::Error> {
        if self.writes_within(range) {
            let count = self.keys_between(range)?.len();
            return Ok(u64::try_from(count).unwrap_or(u64::MAX));
        }
        self.holding.count_between(range.start(), range.end())
    }

    /// The keys in `range` that hold a value now, in order.
    pub(super) fn keys_between(&mut self, range: &KeyRange) -> Result<Vec<Vec<u8>>, H::Error> {
        self.first_in(Order::Ascending, range, u64::MAX)
    }

    /// The first `take` keys of `range`, in `order`, that hold a value now:
    /// found from that end of the keys as they were.
    pub(super) fn first_in(
        &mut self,
        order: Order,
        range: &KeyRange,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        let asked = (order, range, take);
        let writes = among(&self.written, range);
        match order {
            Order::Ascending => first((&mut *self.holding, &mut self.toll), asked, writes),
            Order::Descending => first((&mut *self.holding, &mut self.toll), asked, writes.rev()),
        }
    }

    /// The `take` keys after the first `skip` in `range` that hold a value
    /// now, in order: found down the keys as they were unless the script
    /// wrote one in `range`.
    pub(super) fn some(
        &mut self,
        range: &KeyRange,
        skip: u64,
        take: u64,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        if self.writes_within(range) {
            let keys = self.first_in(Order::Ascending, range, skip.saturating_add(take))?;
            return Ok(some(keys, skip, take));
        }
        self.holding
            .some_between(range.start(), range.end(), skip, take)
    }

    /// The keys in `range` that hold a value now at each of `indices`,
    /// counted from zero in key order: found down the keys as they were
    /// unless the script wrote one in `range`.
    pub(super) fn nths(
        &mut self,
        range: &KeyRange,
        indices: impl IntoIterator<Item = u64>,
    ) -> Result<Vec<Vec<u8>>, H::Error> {
        if self.writes_within(range) {
            let keys = self.keys_between(range)?;
            return Ok(indices
                .into_iter()
                .filter_map(|index| {
                    let index = usize::try_from(index).ok()?;
                    keys.get(index).cloned()
                })
                .collect());
        }
        let mut found = Vec::new();
        for index in indices {
            found.extend(
                self.holding
                    .nth_between(range.start(), range.end(), index)?,
            );
        }
        Ok(found)
    }

    /// Removes every key in `range` that holds a value now.
    pub(super) fn clear(&mut self, range: &KeyRange) -> Result<(), H::Error> {
        for key in self.keys_between(range)? {
            self.write(key, None);
        }
        Ok(())
    }

    /// The writes the script made, in key order.
    pub(super) fn into_batch(self) -> WriteBatch {
        self.written
            .into_iter()
            .fold(WriteBatch::new(), |batch, (key, left)| match left {
                Some((value, lifetime)) => batch.put_for(key, value, lifetime),
                None => batch.delete(key),
            })
    }
}

/// A key a [`Walk`] came to.
struct Met(Vec<u8>);

/// The keys between two bounds as they were before a script, in an order: read
/// as they are asked for, and ever more at once.
struct Walk<'held, H: ?Sized> {
    holding: &'held mut H,
    order: Order,
    /// Where those that are yet to be read lie, if there may be any.
    rest: Option<KeyRange>,
    /// How many to read next.
    ask: u64,
    read: vec::IntoIter<Vec<u8>>,
}

impl<H: Holding + ?Sized> Walk<'_, H> {
    fn next(&mut self) -> Result<Option<Met>, H::Error> {
        if let Some(key) = self.read.next() {
            return Ok(Some(Met(key)));
        }
        let Some(rest) = self.rest.take() else {
            return Ok(None);
        };
        let bounds = (rest.start(), rest.end());
        let read = self.holding.first_between(self.order, bounds, self.ask)?;
        if u64::try_from(read.len()).is_ok_and(|read| read >= self.ask) {
            let last = read.last().map(|last| Bound::Excluded(last.as_slice()));
            self.rest = last.map(|last| rest.onward(self.order, last));
        }
        self.ask = self.ask.saturating_mul(2);
        self.read = read.into_iter();
        Ok(self.read.next().map(Met))
    }
}

/// The first `take` keys, in `order`, that hold a value among those `holding`
/// has in `range`, once `writes`, which come in that order too, left
/// each of theirs a value or nothing.
///
/// Each key it comes to counts in `toll`, those the script removed too.
///
/// It reads of `holding` the keys it takes, those of `writes` that come before
/// the last of them, and at most about as many again.
fn first<'written, H: Holding + ?Sized>(
    (holding, toll): (&mut H, &mut Toll),
    (order, range, take): (Order, &KeyRange, u64),
    mut writes: impl Iterator<Item = (&'written Vec<u8>, &'written Option<Held>)>,
) -> Result<Vec<Vec<u8>>, H::Error> {
    let most = usize::try_from(take).unwrap_or(usize::MAX);
    let mut walk = Walk {
        holding,
        order,
        rest: Some(range.clone()),
        ask: take,
        read: Vec::new().into_iter(),
    };
    let mut found = Vec::new();
    let mut held = None;
    let mut next = writes.next();
    while found.len() < most {
        if held.is_none() {
            held = walk.next()?;
        }
        let first = match (&held, next) {
            (None, None) => break,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(Met(key)), Some((written, _))) => match order {
                Order::Ascending => key.cmp(written),
                Order::Descending => written.cmp(key),
            },
        };
        toll.key();
        match first {
            Ordering::Less => {
                found.extend(held.take().map(|Met(key)| key));
                continue;
            }
            Ordering::Equal => held = None,
            Ordering::Greater => {}
        }
        if let Some((key, Some(_))) = next {
            found.push(key.clone());
        }
        next = writes.next();
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::convert::Infallible;
    use std::ops::Bound;

    use proptest::prelude::*;

    use super::*;
    use crate::lifetime::Lifetime;

    /// Keys of a map, which count those that are read of them.
    struct Counted(BTreeMap<Vec<u8>, Held>, usize);

    impl Counted {
        fn holding(keys: impl IntoIterator<Item = u8>) -> Self {
            Self(keys.into_iter().map(|key| (vec![key], held())).collect(), 0)
        }
    }

    impl Holding for Counted {
        type Error = Infallible;

        fn held(&mut self, key: &[u8]) -> Result<Option<Held>, Infallible> {
            self.0.held(key)
        }

        fn keys_between(
            &mut self,
            start: Bound<&[u8]>,
            end: Bound<&[u8]>,
        ) -> Result<Vec<Vec<u8>>, Infallible> {
            self.first_between(Order::Ascending, (start, end), u64::MAX)
        }

        fn first_between(
            &mut self,
            order: Order,
            (start, end): (Bound<&[u8]>, Bound<&[u8]>),
            take: u64,
        ) -> Result<Vec<Vec<u8>>, Infallible> {
            let mut keys = self.0.keys_between(start, end)?;
            if order == Order::Descending {
                keys.reverse();
            }
            keys.truncate(usize::try_from(take).unwrap_or(usize::MAX));
            self.1 = self.1.saturating_add(keys.len());
            Ok(keys)
        }

        fn count_between(
            &mut self,
            start: Bound<&[u8]>,
            end: Bound<&[u8]>,
        ) -> Result<u64, Infallible> {
            self.0.count_between(start, end)
        }
    }

    fn held() -> Held {
        (b"1".to_vec(), Lifetime::Lasting)
    }

    fn sure<T>(result: Result<T, Infallible>) -> T {
        let Ok(value) = result;
        value
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            Just(Bound::Unbounded),
            (0_u8..24).prop_map(|key| Bound::Included(vec![key])),
            (0_u8..24).prop_map(|key| Bound::Excluded(vec![key])),
        ]
    }

    proptest! {
        /// Whatever a script wrote or removed, a read finds what a map with
        /// the same writes holds.
        #[test]
        fn reads_find_what_was_held_and_written(
            before in proptest::collection::btree_set(0_u8..24, 0..24),
            writes in proptest::collection::btree_map(0_u8..24, any::<bool>(), 0..24),
            (start, end) in (bound(), bound()),
            (skip, take) in (0_u64..6, prop_oneof![0_u64..8, Just(u64::MAX)]),
        ) {
            let mut counted = Counted::holding(before.iter().copied());
            let mut overlay = Overlay::new(&mut counted);
            let mut model = before;
            for (key, stays) in writes {
                overlay.write(vec![key], stays.then(held));
                if stays {
                    let _new = model.insert(key);
                } else {
                    let _was = model.remove(&key);
                }
            }
            let bounds = (start.as_ref().map(Vec::as_slice), end.as_ref().map(Vec::as_slice));
            let range = KeyRange::new(bounds.0, bounds.1);
            let model = model.into_iter().map(|key| vec![key]);
            let all: Vec<_> = model.filter(|key| range.contains(key)).collect();
            let most = usize::try_from(take).unwrap_or(usize::MAX);
            let first: Vec<_> = all.iter().take(most).cloned().collect();
            prop_assert_eq!(sure(overlay.first_in(Order::Ascending, &range, take)), first);
            let last: Vec<_> = all.iter().rev().take(most).cloned().collect();
            prop_assert_eq!(sure(overlay.first_in(Order::Descending, &range, take)), last);
            let past = usize::try_from(skip).unwrap();
            let some: Vec<_> = all.iter().skip(past).take(most).cloned().collect();
            prop_assert_eq!(sure(overlay.some(&range, skip, take)), some);
            prop_assert_eq!(sure(overlay.count(&range)), u64::try_from(all.len()).unwrap());
            prop_assert_eq!(sure(overlay.keys_between(&range)), all);
        }
    }

    /// A read of the last key costs no more for all that lie before it, also
    /// when the script wrote among them.
    #[test]
    fn a_read_reaches_no_further_than_it_must() {
        let all = KeyRange::new(Bound::Unbounded, Bound::Unbounded);
        let mut counted = Counted::holding(0..200);
        let mut overlay = Overlay::new(&mut counted);
        overlay.write(vec![250], Some(held()));
        let last = sure(overlay.first_in(Order::Descending, &all, 1));
        assert_eq!(last, [[250]]);
        for gone in 190..200 {
            overlay.write(vec![gone], None);
        }
        let both = sure(overlay.first_in(Order::Descending, &all, 2));
        assert_eq!(both, [[250], [189]]);
        let first = sure(overlay.first_in(Order::Ascending, &all, 3));
        assert_eq!(first, [[0], [1], [2]]);
        // One for the first, 2 + 4 + 8 past those removed, and three.
        // The count is asked for, as nothing is written there.
        let unwritten = KeyRange::new(Bound::Unbounded, Bound::Excluded(&[100]));
        assert_eq!(sure(overlay.count(&unwritten)), 100);
        assert_eq!(counted.1, 1 + 14 + 3);
    }

    /// Each byte of a value counts, and each key a read came to, also one
    /// that the script removed.
    #[test]
    fn what_a_script_moves_is_counted() {
        let all = KeyRange::new(Bound::Unbounded, Bound::Unbounded);
        let mut counted = Counted::holding(0..5);
        let mut overlay = Overlay::new(&mut counted);
        assert_eq!(overlay.toll(), 0);
        overlay.write(vec![5], Some((vec![0; 30], Lifetime::Lasting)));
        assert_eq!(overlay.toll(), 30, "written");
        assert!(sure(overlay.held(&[5])).is_some());
        assert_eq!(overlay.toll(), 60, "read back");
        assert!(sure(overlay.held(&[0])).is_some());
        assert_eq!(overlay.toll(), 61, "read of what was held");
        assert!(sure(overlay.held(&[9])).is_none());
        overlay.write(vec![0], None);
        assert_eq!(overlay.toll(), 61, "nothing moved");
        assert_eq!(
            sure(overlay.first_in(Order::Ascending, &all, 2)),
            [[1], [2]]
        );
        assert_eq!(overlay.toll(), 361, "one removed and two found");
        assert_eq!(sure(overlay.first_in(Order::Descending, &all, 1)), [[5]]);
        assert_eq!(overlay.toll(), 461);
    }
}
