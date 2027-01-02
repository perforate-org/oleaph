//! The leaves of a map.

use std::iter::repeat_n;
use std::mem;
use std::sync::Arc;

use super::packed::Packed;
use super::values::{HEAD, Lent, Pack, Parts};
use super::{Added, Keep, MOST, Pruned, Shift, Weight, Wrote};

/// The longest value kept in the buffer of its leaf: what lies there is copied
/// with the others when a write changes the leaf.
const BESIDE: usize = 128;

/// Entries in key order, packed in one buffer: each key, and its value after
/// it. A value too long for that, or one that does not pack, is shared with
/// the copies of the leaf until a write changes it there.
#[derive(Clone)]
pub(super) struct Leaf<V> {
    /// Each key, and what its value packs to: nothing for one kept apart.
    rows: Packed,
    /// The values kept apart, in the order of their keys.
    apart: Vec<Apart<V>>,
}

/// A value kept apart.
enum Apart<V> {
    /// What it packs to: its head and the rest.
    Packed(Arc<[u8]>),
    /// The value.
    Whole(Arc<V>),
}

impl<V> Clone for Apart<V> {
    fn clone(&self) -> Self {
        match self {
            Self::Packed(bytes) => Self::Packed(Arc::clone(bytes)),
            Self::Whole(value) => Self::Whole(Arc::clone(value)),
        }
    }
}

impl<V> Apart<V> {
    fn packed((head, rest): Parts<'_>) -> Self {
        let len = HEAD.saturating_add(rest.len());
        let mut bytes: Arc<[u8]> = repeat_n(0, len).collect();
        if let Some((start, end)) = Arc::get_mut(&mut bytes).and_then(<[u8]>::split_first_chunk_mut)
        {
            *start = head;
            end.copy_from_slice(rest);
        }
        Self::Packed(bytes)
    }

    fn lent(&self) -> Option<Lent<'_, V>> {
        match self {
            Self::Packed(bytes) => bytes
                .split_first_chunk()
                .map(|(head, rest)| Lent::Packed((*head, rest))),
            Self::Whole(value) => Some(Lent::Apart(value)),
        }
    }
}

/// Where the key at `at` is among the rows: its value is next.
const fn row(at: usize) -> usize {
    at.saturating_mul(2)
}

/// Where the value of the key at `at` is among the rows.
const fn beside(at: usize) -> usize {
    row(at).saturating_add(1)
}

impl<V> Leaf<V> {
    /// A leaf that holds nothing.
    pub(super) const fn new() -> Self {
        Self {
            rows: Packed::new(),
            apart: Vec::new(),
        }
    }

    /// How many entries it holds.
    pub(super) const fn len(&self) -> usize {
        self.rows.len() >> 1
    }

    /// Its keys, in order.
    pub(super) fn keys(&self) -> impl Iterator<Item = &[u8]> + Clone {
        self.rows.iter().step_by(2)
    }

    /// The key at `at`.
    pub(super) fn key(&self, at: usize) -> Option<&[u8]> {
        self.rows.get(row(at))
    }

    /// How many of its first keys in a row `before` holds for.
    pub(super) fn count_while(&self, before: impl Fn(&[u8]) -> bool) -> usize {
        self.keys().take_while(|key| before(key)).count()
    }

    /// Where the value at `at` is among those kept apart, if it is one, or
    /// would go.
    fn place(&self, at: usize) -> usize {
        let values = self.rows.iter().skip(1).step_by(2).take(at);
        values.filter(|packed| packed.is_empty()).count()
    }

    /// The value at `at`.
    pub(super) fn value(&self, at: usize) -> Option<Lent<'_, V>> {
        if let Some((head, rest)) = self.rows.get(beside(at))?.split_first_chunk() {
            return Some(Lent::Packed((*head, rest)));
        }
        self.apart.get(self.place(at))?.lent()
    }

    /// Where `key` is among its keys, or where it would go: a scan from
    /// the first, whose reads of the keys do not wait on each other as a
    /// binary search's do, through keys that lie in order in memory.
    pub(super) fn find(&self, key: &[u8]) -> Result<usize, usize> {
        let at = self.count_while(|kept| kept < key);
        match self.key(at) {
            Some(kept) if kept == key => Ok(at),
            _ => Err(at),
        }
    }

    /// Splits off its entries from `at` on.
    pub(super) fn split_off(&mut self, at: usize) -> Self {
        let from = self.place(at);
        let right = Self {
            apart: self.apart.split_off(from),
            rows: self.rows.split_off(row(at)),
        };
        self.apart.shrink_to_fit();
        right
    }

    /// Takes the entries of `more`, whose keys all come after its own.
    pub(super) fn append(&mut self, mut more: Self) {
        self.rows.append(&more.rows);
        self.apart.reserve_exact(more.apart.len());
        self.apart.append(&mut more.apart);
    }

    /// Where it splits if the key added at `at` made it too large: in the
    /// middle, or where the next key like that one comes last in what is
    /// left of it.
    ///
    /// Keys of a kind often come in order, and those of another lie past
    /// them. So the leaves they fill stay full, where halves would stay half
    /// empty for good.
    fn parting(&self, at: usize) -> usize {
        let half = MOST >> 1;
        let next = at.saturating_add(1);
        let ends_kind = || {
            let [first, key, after] = [0, at, next].map(|at| self.key(at));
            let (first, key, after) = (first?, key?, after?);
            Some(alike(first, key) > alike(key, after))
        };
        if at < half {
            half
        } else if next > MOST {
            MOST
        } else if ends_kind() == Some(true) {
            next
        } else {
            half
        }
    }

    /// Splits off its entries from `at` on if it has too many, and gives them
    /// with the lowest key among them.
    pub(super) fn split(&mut self, at: usize) -> Option<(Vec<u8>, Self)> {
        if self.len() <= MOST {
            return None;
        }
        let right = self.split_off(at);
        let low = right.key(0)?.to_vec();
        Some((low, right))
    }
}

#[cfg(test)]
impl<V> Leaf<V> {
    /// How many values it shares with `other`, a copy of it.
    pub(super) fn shares(&self, other: &Self) -> usize {
        let both = self.apart.iter().zip(&other.apart);
        both.filter(|(one, two)| match (one, two) {
            (Apart::Packed(one), Apart::Packed(two)) => Arc::ptr_eq(one, two),
            (Apart::Whole(one), Apart::Whole(two)) => Arc::ptr_eq(one, two),
            (Apart::Packed(_) | Apart::Whole(_), _) => false,
        })
        .count()
    }
}

impl<V: Clone> Leaf<V> {
    /// The value at `at`, to change, if it does not pack.
    pub(super) fn apart_mut(&mut self, at: usize) -> Option<&mut V> {
        if !self.rows.get(beside(at))?.is_empty() {
            return None;
        }
        let place = self.place(at);
        match self.apart.get_mut(place)? {
            Apart::Whole(value) => Some(Arc::make_mut(value)),
            Apart::Packed(_) => None,
        }
    }
}

impl<V: Pack> Leaf<V> {
    /// The leaf of `entries`, which are in key order, each key once.
    pub(super) fn of(entries: impl IntoIterator<Item = (Vec<u8>, V)>) -> Self {
        let mut leaf = Self::new();
        for (key, value) in entries {
            leaf.insert(leaf.len(), &key, value);
        }
        leaf
    }

    /// Its entries, in key order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&[u8], Lent<'_, V>)> {
        let entries = self.keys().enumerate();
        entries.filter_map(|(at, key)| Some((key, self.value(at)?)))
    }

    /// Its keys, in order, each with what it weighs.
    pub(super) fn weights(&self) -> impl Iterator<Item = (&[u8], Weight)> {
        self.iter().map(|(key, value)| (key, value.weight(key)))
    }

    /// What the value at `at` weighs under `key`.
    fn weight(&self, at: usize, key: &[u8]) -> Weight {
        self.value(at)
            .map_or(Weight::ZERO, |value| value.weight(key))
    }

    /// Puts `key` and `value` at `at`, before those from `at` on.
    pub(super) fn insert(&mut self, at: usize, key: &[u8], value: V) {
        self.put(row(at)..row(at), Some(key), (at, value));
    }

    /// Has the rows at `within` be `key`, if there is one, and the value at
    /// `at`, which none of those kept apart is that of.
    fn put(&mut self, within: std::ops::Range<usize>, key: Option<&[u8]>, (at, value): (usize, V)) {
        let packed = value.pack();
        let (head, rest) = match &packed {
            Some((head, rest)) if rest.len() <= BESIDE => (&head[..], *rest),
            Some(_) | None => (&[][..], &[][..]),
        };
        match key {
            Some(key) => self.rows.splice(within, &[&[key], &[head, rest]]),
            None => self.rows.splice(within, &[&[head, rest]]),
        }
        if head.is_empty() {
            let apart = packed.map(Apart::packed);
            let apart = apart.unwrap_or_else(|| Apart::Whole(Arc::new(value)));
            self.apart.reserve_exact(1);
            self.apart.insert(self.place(at), apart);
        }
    }

    /// Takes the value at `at` from those kept apart, if it is one: its row
    /// stays.
    fn take(&mut self, at: usize) -> Option<V> {
        if let Some((head, rest)) = self.rows.get(beside(at))?.split_first_chunk() {
            return Some(V::unpack((*head, rest)));
        }
        let place = self.place(at);
        if place >= self.apart.len() {
            return None;
        }
        match self.apart.remove(place) {
            Apart::Whole(value) => Some(Arc::unwrap_or_clone(value)),
            packed @ Apart::Packed(_) => Some(packed.lent()?.whole().into_owned()),
        }
    }

    /// Takes the entry at `at` out, and gives its value.
    pub(super) fn remove(&mut self, at: usize) -> Option<V> {
        let value = self.take(at)?;
        self.rows.splice(row(at)..row(at.saturating_add(1)), &[]);
        Some(value)
    }

    /// Changes the value at `at` by `change`, and packs it or keeps it as it
    /// is then.
    fn change<R>(&mut self, at: usize, change: impl FnOnce(&mut V) -> R) -> Option<R> {
        let mut value = self.take(at)?;
        let changed = change(&mut value);
        let own = beside(at);
        self.put(own..own.saturating_add(1), None, (at, value));
        Some(changed)
    }

    /// Changes the value at `at`, that of `key`, by `prune`, and takes the
    /// entry out if it says so.
    pub(super) fn prune(
        &mut self,
        at: usize,
        key: &[u8],
        prune: impl FnOnce(&mut V) -> Keep,
    ) -> Option<Pruned> {
        let was = self.weight(at, key);
        Some(match self.change(at, prune)? {
            Keep::Kept => Pruned::Kept(Shift {
                was,
                now: self.weight(at, key),
            }),
            Keep::Dropped => {
                drop(self.remove(at));
                Pruned::Dropped(was)
            }
        })
    }

    /// Keeps the entries `keep` says to, which may change their values.
    pub(super) fn retain(&mut self, keep: &mut impl FnMut(&[u8], &mut V) -> bool) {
        let all = mem::replace(self, Self::new());
        for (key, value) in all.iter() {
            let mut value = value.whole().into_owned();
            if keep(key, &mut value) {
                self.insert(self.len(), key, value);
            }
        }
    }
}

impl<V: Pack + Default> Leaf<V> {
    /// Changes the value of `key`, as [`CowMap::update`](super::CowMap::update)
    /// does, and splits off part of it if it grew too large.
    pub(super) fn update(&mut self, key: &[u8], change: impl FnOnce(&mut V)) -> Wrote<Self> {
        let (at, now) = match self.find(key) {
            Ok(at) => {
                let was = self.weight(at, key);
                let _changed = self.change(at, change);
                let now = self.weight(at, key);
                return Wrote {
                    added: Added::Nothing,
                    shift: Shift { was, now },
                    split: None,
                };
            }
            Err(at) => {
                let mut value = V::default();
                change(&mut value);
                let now = value.weight(key);
                self.insert(at, key, value);
                (at, now)
            }
        };
        let shift = Shift {
            was: Weight::ZERO,
            now,
        };
        Wrote {
            added: Added::Key,
            shift,
            split: self.split(self.parting(at)),
        }
    }
}

/// How many bytes `one` and `other` start with alike.
fn alike(one: &[u8], other: &[u8]) -> usize {
    one.iter().zip(other).take_while(|(a, b)| a == b).count()
}

#[cfg(test)]
mod tests {
    use super::{BESIDE, HEAD, Leaf, MOST, Pack, Parts, Weight};
    use crate::Weigh;

    /// As many zeros.
    #[derive(Clone)]
    struct Zeros(Vec<u8>);

    impl Weigh for Zeros {
        fn weight(&self, _key: &[u8]) -> Weight {
            Weight::default()
        }
    }

    impl Pack for Zeros {
        fn pack(&self) -> Option<Parts<'_>> {
            Some(([0; HEAD], &self.0))
        }

        fn unpack((_, rest): Parts<'_>) -> Self {
            Self(rest.to_vec())
        }

        fn weight_of(_parts: Parts<'_>, _key: &[u8]) -> Weight {
            Weight::default()
        }
    }

    #[test]
    fn a_short_value_lies_in_its_leaf_and_a_longer_one_apart() {
        let mut leaf = Leaf::new();
        for (at, len) in [0, BESIDE, BESIDE + 1].into_iter().enumerate() {
            leaf.insert(at, &[u8::try_from(at).expect("few")], Zeros(vec![0; len]));
        }
        assert_eq!(leaf.apart.len(), 1);
        for (at, len) in [0, BESIDE, BESIDE + 1].into_iter().enumerate().rev() {
            let value = leaf.remove(at).expect("it holds one there");
            assert_eq!(value.0.len(), len);
        }
    }

    #[test]
    fn a_leaf_splits_after_the_last_key_of_its_kind() {
        // One more than fit, the first `like` of them of one kind.
        let leaf = |like: usize| {
            let mut leaf = Leaf::<u32>::new();
            for at in 0..=MOST {
                let key = [u8::from(at >= like), u8::try_from(at).expect("few")];
                leaf.insert(at, &key, 0);
            }
            leaf
        };
        let half = MOST >> 1;
        // Added last of its kind, and past the middle.
        for at in half..MOST {
            assert_eq!(leaf(at + 1).parting(at), at + 1, "{at}");
        }
        // Last of its kind, but with few before it.
        assert_eq!(leaf(3).parting(2), half);
        // Among its own kind, near the end and in the middle.
        for at in [half, MOST - 1] {
            assert_eq!(leaf(MOST + 1).parting(at), half, "{at}");
        }
        // Last of all.
        assert_eq!(leaf(MOST + 1).parting(MOST), MOST);
        // As like the one before it as the one after.
        let mut even = Leaf::<u32>::new();
        for at in 0..=MOST {
            even.insert(at, &[u8::try_from(at).expect("few")], 0);
        }
        assert_eq!(even.parting(half + 1), half);
    }
}
