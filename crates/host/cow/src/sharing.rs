//! Values by id, which clones share.

use std::fmt;
use std::marker::PhantomData;
use std::ops::Bound::{Included, Unbounded};
use std::ops::RangeInclusive;

use oleaph_codec::Order;

use super::{CowMap, Lent, Mark, Pack, Parts, Weigh, Weight};

/// What names a value of a [`Sharing`], written so that ids are in the
/// order of their bytes.
pub trait Id: Copy {
    /// Its bytes.
    fn key(&self) -> impl AsRef<[u8]>;

    /// The id of these bytes, if they are of one.
    fn of(key: &[u8]) -> Option<Self>;
}

/// Values by id, whose clones share what they hold: a clone costs the same
/// however many there are, and a change after it copies the one value and the
/// way to it.
#[derive(Clone)]
pub struct Sharing<I, V> {
    values: CowMap<Slot<V>>,
    ids: PhantomData<fn() -> I>,
}

/// A value kept apart from the others of its leaf, however small: none only
/// before it is put there.
#[derive(Clone)]
struct Slot<V>(Option<V>);

impl<V> Default for Slot<V> {
    fn default() -> Self {
        Self(None)
    }
}

impl<V> Weigh for Slot<V> {
    fn weight(&self, _key: &[u8]) -> Weight {
        Weight::new(1, 0)
    }
}

impl<V: Clone> Pack for Slot<V> {
    fn pack(&self) -> Option<Parts<'_>> {
        None
    }

    fn unpack(_parts: Parts<'_>) -> Self {
        Self(None)
    }

    fn weight_of(_parts: Parts<'_>, key: &[u8]) -> Weight {
        Mark.weight(key)
    }
}

/// The value `lent` is of.
const fn lent<V>(lent: Lent<'_, Slot<V>>) -> Option<&V> {
    match lent {
        Lent::Apart(slot) => slot.0.as_ref(),
        Lent::Packed(_) => None,
    }
}

impl<I, V> Default for Sharing<I, V> {
    fn default() -> Self {
        Self {
            values: CowMap::default(),
            ids: PhantomData,
        }
    }
}

impl<I: Id, V: Clone> Sharing<I, V> {
    /// How many it holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether it holds none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The value of `id`, if it holds it.
    #[must_use]
    pub fn get(&self, id: &I) -> Option<&V> {
        lent(self.values.get(id.key().as_ref())?)
    }

    /// The value of `id`, if it holds it, to change.
    pub fn get_mut(&mut self, id: &I) -> Option<&mut V> {
        self.values.apart_mut(id.key().as_ref())?.0.as_mut()
    }

    /// The last of its ids.
    #[must_use]
    pub fn last(&self) -> Option<I> {
        let mut values = self.values.walk(Order::Descending, Unbounded, Unbounded);
        I::of(values.next()?.0)
    }

    /// Its values, in the order of their ids.
    pub fn iter(&self) -> impl Iterator<Item = (I, &V)> {
        let values = self.values.range(Unbounded, Unbounded);
        values.filter_map(|(key, value)| Some((I::of(key)?, lent(value)?)))
    }

    /// Its values whose ids lie in `ids`, in their order.
    pub fn range(&self, ids: &RangeInclusive<I>) -> impl Iterator<Item = (I, &V)> + use<'_, I, V> {
        let (first, last) = (ids.start().key(), ids.end().key());
        let values = self
            .values
            .range(Included(first.as_ref()), Included(last.as_ref()));
        values.filter_map(|(key, value)| Some((I::of(key)?, lent(value)?)))
    }

    /// Keeps `value` under `id`, in place of the one there, which it hands
    /// back.
    pub fn insert(&mut self, id: &I, value: V) -> Option<V> {
        let mut before = None;
        let put = |slot: &mut Slot<V>| before = slot.0.replace(value);
        self.values.update(id.key().as_ref(), put);
        before
    }

    /// Changes the value of `id` as `change` does: the default one, if it
    /// holds none.
    pub fn update<T>(&mut self, id: &I, change: impl FnOnce(&mut V) -> T) -> Option<T>
    where
        V: Default,
    {
        let mut done = None;
        let update = |slot: &mut Slot<V>| done = Some(change(slot.0.get_or_insert_default()));
        self.values.update(id.key().as_ref(), update);
        done
    }

    /// Takes the value of `id` out, if it holds it.
    pub fn remove(&mut self, id: &I) -> Option<V> {
        self.values.remove(id.key().as_ref())?.0
    }

    /// Takes out the values `leaves` says, in the order of their ids.
    pub fn take(&mut self, leaves: impl Fn(I, &V) -> bool) -> Vec<(I, V)> {
        let left = self.iter().filter(|(id, value)| leaves(*id, value));
        let left: Vec<I> = left.map(|(id, _)| id).collect();
        let taken = left.iter().map(|id| Some((*id, self.remove(id)?)));
        taken.flatten().collect()
    }
}

impl<I: Id, V: Clone> Extend<(I, V)> for Sharing<I, V> {
    fn extend<T: IntoIterator<Item = (I, V)>>(&mut self, iter: T) {
        for (id, value) in iter {
            let _before = self.insert(&id, value);
        }
    }
}

impl<I: Id, V: Clone> FromIterator<(I, V)> for Sharing<I, V> {
    fn from_iter<T: IntoIterator<Item = (I, V)>>(iter: T) -> Self {
        let mut sharing = Self::default();
        sharing.extend(iter);
        sharing
    }
}

impl<I: Id + fmt::Debug, V: Clone + fmt::Debug> fmt::Debug for Sharing<I, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<I: Id + PartialEq, V: Clone + PartialEq> PartialEq for Sharing<I, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<I: Id + Eq, V: Clone + Eq> Eq for Sharing<I, V> {}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound::Unbounded;

    use proptest::prelude::*;

    use super::{Id, Sharing, Slot};
    use crate::{HEAD, Pack as _, Weight};

    impl Id for u16 {
        fn key(&self) -> impl AsRef<[u8]> {
            self.to_be_bytes()
        }

        fn of(key: &[u8]) -> Option<Self> {
            Some(Self::from_be_bytes(key.try_into().ok()?))
        }
    }

    type Model = BTreeMap<u16, u8>;

    #[derive(Debug, Clone)]
    enum Op {
        Insert(u16, u8),
        Update(u16, u8),
        Remove(u16),
        Change(u16, u8),
        Take(u16, u8),
    }

    fn op() -> impl Strategy<Value = Op> {
        let one = || (0..300_u16, any::<u8>());
        prop_oneof![
            4 => one().prop_map(|(id, value)| Op::Insert(id, value)),
            4 => one().prop_map(|(id, value)| Op::Update(id, value)),
            2 => one().prop_map(|(id, _)| Op::Remove(id)),
            2 => one().prop_map(|(id, value)| Op::Change(id, value)),
            1 => one().prop_map(|(id, value)| Op::Take(id, value)),
        ]
    }

    fn all(sharing: &Sharing<u16, u8>) -> Model {
        assert_eq!(sharing.is_empty(), sharing.iter().next().is_none());
        assert_eq!(sharing.len(), sharing.iter().count());
        sharing.iter().map(|(id, value)| (id, *value)).collect()
    }

    proptest! {
        #[test]
        fn it_holds_what_a_btree_map_does(ops in prop::collection::vec(op(), 0..200)) {
            let mut sharing = Sharing::default();
            let mut model = Model::new();
            for op in ops {
                let (before, was) = (sharing.clone(), model.clone());
                match op {
                    Op::Insert(id, value) => {
                        prop_assert_eq!(sharing.insert(&id, value), model.insert(id, value));
                        prop_assert_eq!(sharing.get(&id), Some(&value));
                    }
                    Op::Update(id, by) => {
                        let add = |value: &mut u8| {
                            *value = value.wrapping_add(by);
                            *value
                        };
                        let value = add(model.entry(id).or_default());
                        prop_assert_eq!(sharing.update(&id, add), Some(value));
                    }
                    Op::Remove(id) => {
                        prop_assert_eq!(sharing.remove(&id), model.remove(&id));
                        prop_assert_eq!(sharing.get(&id), None);
                    }
                    Op::Change(id, value) => {
                        let put = |held: &mut u8| *held = value;
                        let changed = model.get_mut(&id).map(put);
                        prop_assert_eq!(sharing.get_mut(&id).map(put), changed);
                    }
                    Op::Take(from, least) => {
                        let taken = sharing.take(|id, value| id >= from && *value >= least);
                        let gone = model.extract_if(from.., |_, value| *value >= least);
                        prop_assert_eq!(taken, gone.collect::<Vec<_>>());
                    }
                }
                prop_assert_eq!(all(&sharing), model.clone());
                prop_assert_eq!(sharing.last(), model.last_key_value().map(|(id, _)| *id));
                let among = sharing.range(&(40..=200)).map(|(id, value)| (id, *value));
                let some = model.range(40..=200).map(|(id, value)| (*id, *value));
                prop_assert_eq!(among.collect::<Model>(), some.collect::<Model>());
                prop_assert_eq!(all(&before), was, "what was cloned stays");
                let again: Sharing<_, _> = model.clone().into_iter().collect();
                prop_assert_eq!(&again, &sharing);
            }
        }
    }

    #[test]
    fn each_value_weighs_as_one_key_however_it_is_asked() {
        let sharing: Sharing<u16, u8> = (0..40).map(|id| (id, 7)).collect();
        let all = sharing.values.weigh(Unbounded, Unbounded);
        assert_eq!((all.keys(), all.counted()), (40, 40));
        assert_eq!(
            Slot::<u8>::weight_of(([0; HEAD], &[]), b"id"),
            Weight::new(1, 0)
        );
    }

    #[test]
    fn those_that_hold_other_values_differ() {
        let of = |value: u8| Sharing::from_iter([(1_u16, value)]);
        assert_eq!(of(3), of(3));
        assert_ne!(of(3), of(4));
        assert_ne!(of(3), Sharing::default());
        assert_eq!(format!("{:?}", of(3)), "{1: 3}");
    }
}
