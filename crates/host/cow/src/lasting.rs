//! Values by id, each until its moment.

use std::fmt;
use std::ops::Bound::Unbounded;

use super::{CowMap, Id, Mark, Sharing};

/// What is kept until a moment.
pub trait Lasts: Clone {
    /// That moment.
    fn until(&self) -> u64;
}

/// Values by id, each kept until its moment and then forgotten, whose clones
/// share what they hold, as those of [`Sharing`] do.
#[derive(Clone)]
pub struct Lasting<I, V> {
    values: Sharing<I, V>,
    /// The ids by the moments of their values, so that those whose moment
    /// passed are found without looking at the others.
    moments: CowMap<Mark>,
}

/// The key of the one `key` names by its moment `until`: of two moments, the
/// earlier one's comes first.
fn by_moment(until: u64, key: &[u8]) -> Vec<u8> {
    [&until.to_be_bytes(), key].concat()
}

impl<I, V> Default for Lasting<I, V> {
    fn default() -> Self {
        Self {
            values: Sharing::default(),
            moments: CowMap::default(),
        }
    }
}

impl<I: Id, V: Lasts> Lasting<I, V> {
    /// How many it holds.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether it holds none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The value of `id`, if it holds it.
    #[must_use]
    pub fn get(&self, id: &I) -> Option<&V> {
        self.values.get(id)
    }

    /// Its values, in the order of their ids.
    pub fn iter(&self) -> impl Iterator<Item = (I, &V)> {
        self.values.iter()
    }

    /// Keeps `value` under `id`, in place of the one there.
    pub fn insert(&mut self, id: &I, value: V) {
        let until = value.until();
        if let Some(before) = self.values.insert(id, value) {
            self.unlist(id, &before);
        }
        let moment = by_moment(until, id.key().as_ref());
        Mark::set(&mut self.moments, &moment);
    }

    /// Changes the value of `id` as `change` does, if it holds it.
    pub fn change<T>(&mut self, id: &I, change: impl FnOnce(&mut V) -> T) -> Option<T> {
        let mut value = self.remove(id)?;
        let done = change(&mut value);
        self.insert(id, value);
        Some(done)
    }

    /// Takes the value of `id` out, if it holds it.
    pub fn remove(&mut self, id: &I) -> Option<V> {
        let value = self.values.remove(id)?;
        self.unlist(id, &value);
        Some(value)
    }

    /// Lists `id`, whose value was `value`, by its moment no more.
    fn unlist(&mut self, id: &I, value: &V) {
        let moment = by_moment(value.until(), id.key().as_ref());
        let _mark = self.moments.remove(&moment);
    }

    /// Its values, the one whose moment comes first at the front.
    pub fn by_moment(&self) -> impl Iterator<Item = (I, &V)> {
        let moments = self.moments.range(Unbounded, Unbounded);
        moments.filter_map(|(key, _mark)| {
            let (_until, id) = key.split_first_chunk::<8>()?;
            let id = I::of(id)?;
            Some((id, self.get(&id)?))
        })
    }

    /// Forgets the values whose moments `passed` says, telling `forgot` of
    /// each: it holds of every moment before one of which it does.
    pub fn forget(&mut self, passed: impl Fn(u64) -> bool, mut forgot: impl FnMut(I)) {
        let moments = self.moments.range(Unbounded, Unbounded);
        let named = moments.map_while(|(key, _mark)| {
            let (until, id) = key.split_first_chunk()?;
            passed(u64::from_be_bytes(*until)).then(|| I::of(id))
        });
        let due: Vec<I> = named.flatten().collect();
        for id in due {
            let _forgotten = self.remove(&id);
            forgot(id);
        }
    }

    /// Moves the values `leaves` says into one of their own.
    #[must_use]
    pub fn part(&mut self, leaves: impl Fn(&V) -> bool) -> Self {
        let left = self.values.take(|_, value| leaves(value));
        for (id, value) in &left {
            self.unlist(id, value);
        }
        left.into_iter().collect()
    }
}

impl<I: Id, V: Lasts> Extend<(I, V)> for Lasting<I, V> {
    fn extend<T: IntoIterator<Item = (I, V)>>(&mut self, iter: T) {
        for (id, value) in iter {
            self.insert(&id, value);
        }
    }
}

impl<I: Id, V: Lasts> FromIterator<(I, V)> for Lasting<I, V> {
    fn from_iter<T: IntoIterator<Item = (I, V)>>(iter: T) -> Self {
        let mut lasting = Self::default();
        lasting.extend(iter);
        lasting
    }
}

impl<I: Id + fmt::Debug, V: Lasts + fmt::Debug> fmt::Debug for Lasting<I, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<I: Id + PartialEq, V: Lasts + PartialEq> PartialEq for Lasting<I, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<I: Id + Eq, V: Lasts + Eq> Eq for Lasting<I, V> {}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::{Lasting, Lasts};

    /// Until when, and which.
    impl Lasts for (u64, u8) {
        fn until(&self) -> u64 {
            self.0
        }
    }

    type Model = BTreeMap<u16, (u64, u8)>;

    #[derive(Debug, Clone)]
    enum Op {
        Insert(u16, (u64, u8)),
        Remove(u16),
        Change(u16, u64),
        Forget(u64),
        Part(u8),
    }

    fn op() -> impl Strategy<Value = Op> {
        let id = 0..300_u16;
        prop_oneof![
            8 => (id.clone(), (0..600_u64, any::<u8>())).prop_map(|(id, value)| Op::Insert(id, value)),
            2 => id.clone().prop_map(Op::Remove),
            2 => (id, 0..600_u64).prop_map(|(id, until)| Op::Change(id, until)),
            1 => (0..600_u64).prop_map(Op::Forget),
            1 => any::<u8>().prop_map(Op::Part),
        ]
    }

    fn all(lasting: &Lasting<u16, (u64, u8)>) -> Model {
        assert_eq!(lasting.is_empty(), lasting.iter().next().is_none());
        assert_eq!(lasting.len(), lasting.moments.len(), "each has one moment");
        lasting.iter().map(|(id, value)| (id, *value)).collect()
    }

    proptest! {
        #[test]
        fn it_holds_what_a_btree_map_does(ops in prop::collection::vec(op(), 0..200)) {
            let mut lasting = Lasting::default();
            let mut model = Model::new();
            for op in ops {
                let (before, was) = (lasting.clone(), model.clone());
                match op {
                    Op::Insert(id, value) => {
                        lasting.insert(&id, value);
                        let _was = model.insert(id, value);
                        prop_assert_eq!(lasting.get(&id), Some(&value));
                    }
                    Op::Remove(id) => {
                        prop_assert_eq!(lasting.remove(&id), model.remove(&id));
                        prop_assert_eq!(lasting.get(&id), None);
                    }
                    Op::Change(id, until) => {
                        let change = |value: &mut (u64, u8)| std::mem::replace(&mut value.0, until);
                        let changed = model.get_mut(&id).map(change);
                        prop_assert_eq!(lasting.change(&id, change), changed);
                    }
                    Op::Forget(horizon) => {
                        let mut forgot = Vec::new();
                        lasting.forget(|until| until < horizon, |id| forgot.push(id));
                        forgot.sort_unstable();
                        let gone = model.extract_if(.., |_, (until, _)| *until < horizon);
                        let gone: Vec<u16> = gone.map(|(id, _)| id).collect();
                        prop_assert_eq!(forgot, gone);
                    }
                    Op::Part(from) => {
                        let left = lasting.part(|(_, which)| *which >= from);
                        let gone: Model = model.extract_if(.., |_, (_, which)| *which >= from).collect();
                        prop_assert_eq!(all(&left), gone);
                    }
                }
                prop_assert_eq!(all(&lasting), model.clone());
                prop_assert_eq!(all(&before), was, "what was cloned stays");
                let again: Lasting<_, _> = model.clone().into_iter().collect();
                prop_assert_eq!(&again, &lasting);
                let listed: Vec<_> = lasting.by_moment().map(|(id, (until, _))| (*until, id)).collect();
                let mut in_time: Vec<_> = model.iter().map(|(id, (until, _))| (*until, *id)).collect();
                in_time.sort_unstable();
                prop_assert_eq!(listed, in_time);
            }
        }
    }

    #[test]
    fn those_that_hold_other_values_differ() {
        let of = |value| Lasting::from_iter([(1_u16, value)]);
        assert_eq!(of((2, 3)), of((2, 3)));
        assert_ne!(of((2, 3)), of((2, 4)));
        assert_ne!(of((2, 3)), Lasting::default());
        assert_eq!(format!("{:?}", of((2, 3))), "{1: (2, 3)}");
    }
}
