//! Which rows of a batch are alike.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::Arc;

use leaph_gql::{GroupKey, Value};
use oleaph_graph::GlobalVertexId;

use super::column::{Beside, Column};
use crate::row::Held;
use crate::run::group::Key;

/// What makes two values one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Likeness {
    /// They are equal, whatever their types.
    Equal,
    /// They are the very same: 5 and 5.0 are two.
    Same,
}

/// Rows by the groups of those alike.
#[derive(Debug, Default)]
pub(super) struct Alike {
    /// The group of each row.
    pub groups: Vec<u32>,
    /// The first row of each group.
    pub firsts: Vec<u32>,
}

/// Numbers, spread by a number of this map's own that nobody can guess: whoever
/// picks what is stored cannot have many of them meet.
#[derive(Debug, Clone, Copy)]
pub(super) struct Spread(u64);

impl Default for Spread {
    fn default() -> Self {
        Self(RandomState::new().hash_one(0_u64))
    }
}

impl BuildHasher for Spread {
    type Hasher = Folded;

    fn build_hasher(&self) -> Folded {
        Folded(self.0)
    }
}

/// Numbers, each multiplied in and folded in two.
#[derive(Debug, Clone, Copy)]
pub(super) struct Folded(u64);

/// An odd number whose bits are as good as random.
const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;

impl Hasher for Folded {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for some in bytes.chunks(8) {
            let mut word = [0; 8];
            for (to, byte) in word.iter_mut().zip(some) {
                *to = *byte;
            }
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(number.into());
    }

    fn write_u64(&mut self, number: u64) {
        let spread = u128::from(self.0 ^ number).wrapping_mul(u128::from(FACTOR | self.0));
        let [low, high] = [spread, spread >> 64_u32].map(|half| half & u128::from(u64::MAX));
        self.0 = u64::try_from(low ^ high).unwrap_or_default();
    }
}

/// So many different keys at most have their places made before they come.
const ROOM: usize = 1 << 12;

/// Rows whose keys are `keys`, by which are equal.
fn by<K: Hash + Eq, S: BuildHasher + Default>(keys: impl ExactSizeIterator<Item = K>) -> Alike {
    let few = keys.len().min(ROOM);
    let mut places: HashMap<K, u32, S> = HashMap::with_capacity_and_hasher(few, S::default());
    let mut alike = Alike {
        groups: Vec::with_capacity(keys.len()),
        firsts: Vec::new(),
    };
    for (place, key) in (0_u32..).zip(keys) {
        let next = u32::try_from(alike.firsts.len()).unwrap_or(u32::MAX);
        let group = *places.entry(key).or_insert(next);
        if group == next {
            alike.firsts.push(place);
        }
        alike.groups.push(group);
    }
    alike
}

/// What each of `held` is by `of`, if all are.
fn all<'h, T>(held: &'h [Held], of: impl Fn(&'h Value) -> Option<T>) -> Option<Vec<T>> {
    let of = |held: &'h Held| match held {
        Held::Value(value) => of(value),
        Held::Element(_) => None,
    };
    let _is_one = of(held.first()?)?;
    held.iter().map(of).collect()
}

/// `value`, if it is an integer of eight bytes.
const fn integer(value: &Value) -> Option<i64> {
    if let Value::Int64(number) = value {
        Some(*number)
    } else {
        None
    }
}

/// `value`, if it is a text.
fn text(value: &Value) -> Option<&str> {
    if let Value::Text(text) = value {
        Some(text)
    } else {
        None
    }
}

impl Alike {
    /// So many `rows`, which hold these in some places, by what makes them
    /// one.
    pub(super) fn of(columns: &[Option<Arc<Column>>], rows: usize, by_what: Likeness) -> Self {
        let columns = columns.iter().flatten();
        let alike = columns.map(|column| Self::by_one(column, rows, by_what));
        // Rows are alike in two places when they are in each.
        let both =
            |one: Self, other: Self| by::<_, Spread>(one.groups.into_iter().zip(other.groups));
        alike.reduce(both).unwrap_or_else(|| Self {
            groups: vec![0; rows],
            firsts: (0..1).take(rows).collect(),
        })
    }

    /// Rows that hold `nodes`, by these.
    pub(super) fn nodes(nodes: &[GlobalVertexId]) -> Self {
        by::<_, Spread>(nodes.iter().copied())
    }

    /// Rows that hold `held`, by these, if they are all integers.
    fn integers(held: &[Held]) -> Option<Self> {
        Some(by::<_, Spread>(all(held, integer)?.into_iter()))
    }

    /// The rows of each group that hold the same in `column` as one, with the
    /// group that each is in, if all of them hold integers.
    pub(super) fn with_integers(&self, column: &Column) -> Option<(Self, Vec<u32>)> {
        let integers = match column {
            Column::Mixed(held) => Self::integers(held)?,
            _ => return None,
        };
        let pairs = self.groups.iter().zip(integers.groups);
        let both = by::<_, Spread>(pairs);
        let group = |row: &u32| self.groups.get(usize::try_from(*row).ok()?).copied();
        let groups = both.firsts.iter().filter_map(group).collect();
        Some((both, groups))
    }

    /// As [`Self::of`], of what the vertices of the rows have.
    fn beside(beside: &Beside, by_what: Likeness) -> Self {
        let Column::Nodes(nodes) = &*beside.nodes else {
            return Self::default();
        };
        let distinct = nodes.distinct();
        let each = Self::by_one(&beside.each, distinct.vertices.len(), by_what);
        let groups = distinct.spread(each.groups);
        let mut firsts = vec![u32::MAX; each.firsts.len()];
        for (row, group) in (0_u32..).zip(&groups) {
            let group = usize::try_from(*group).ok();
            if let Some(first) = group.and_then(|group| firsts.get_mut(group)) {
                *first = row.min(*first);
            }
        }
        Self { groups, firsts }
    }

    /// As [`Self::of`], of what the rows hold in one place.
    fn by_one(column: &Column, rows: usize, by_what: Likeness) -> Self {
        let held = match column {
            Column::Nodes(nodes) => return Self::nodes(nodes.each()),
            Column::Counts(counts) => return by::<_, Spread>(counts.iter().copied()),
            Column::Edges(edges) => return by::<_, Spread>(edges.iter()),
            Column::Beside(beside) => return Self::beside(beside, by_what),
            Column::Mixed(held) => held,
        };
        if let Some(alike) = Self::integers(held) {
            return alike;
        }
        if let Some(texts) = all(held, text) {
            return by::<_, Spread>(texts.into_iter());
        }
        let held = (0..rows).map(|place| column.held(place));
        match by_what {
            Likeness::Equal => {
                by::<_, RandomState>(held.map(|held| GroupKey::new(held.value().into_owned())))
            }
            Likeness::Same => by::<_, RandomState>(held.map(|held| Key::new(vec![held]))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use leaph_gql::Value;
    use oleaph_graph::GlobalVertexId;

    use super::{Alike, Likeness};
    use crate::row::Held;
    use crate::run::batch::column::{Beside, Column};

    fn column(values: impl IntoIterator<Item = Value>) -> Arc<Column> {
        Arc::new(Column::of(values.into_iter().map(Held::from).collect()))
    }

    fn of(columns: &[Arc<Column>], rows: usize, by_what: Likeness) -> (Vec<u32>, Vec<u32>) {
        let columns: Vec<_> = columns.iter().cloned().map(Some).collect();
        let alike = Alike::of(&columns, rows, by_what);
        (alike.groups, alike.firsts)
    }

    #[test]
    fn rows_are_alike_where_all_that_they_hold_is() {
        let numbers = column([1, 2, 1, 2].map(Value::Int64));
        let texts = column(["a", "b", "b", "b"].map(|text| Value::Text(text.into())));
        for by_what in [Likeness::Equal, Likeness::Same] {
            let by_number = of(&[Arc::clone(&numbers)], 4, by_what);
            assert_eq!(by_number, (vec![0, 1, 0, 1], vec![0, 1]));
            let by_text = of(&[Arc::clone(&texts)], 4, by_what);
            assert_eq!(by_text, (vec![0, 1, 1, 1], vec![0, 1]));
            let by_both = of(&[Arc::clone(&numbers), Arc::clone(&texts)], 4, by_what);
            assert_eq!(by_both, (vec![0, 1, 2, 1], vec![0, 1, 2]));
            assert_eq!(of(&[], 3, by_what), (vec![0; 3], vec![0]));
            assert_eq!(of(&[], 0, by_what), (vec![], vec![]));
        }
    }

    #[test]
    fn equal_numbers_of_two_types_are_alike_but_not_the_same() {
        let mixed = column([Value::Int64(5), Value::Int32(5), Value::Int64(5)]);
        let equal = of(&[Arc::clone(&mixed)], 3, Likeness::Equal);
        assert_eq!(equal, (vec![0, 0, 0], vec![0]));
        let same = of(&[mixed], 3, Likeness::Same);
        assert_eq!(same, (vec![0, 1, 0], vec![0, 1]));
    }

    #[test]
    fn rows_are_alike_by_what_their_vertices_have() {
        let vertex = |bits| GlobalVertexId::from_bits(bits).unwrap();
        let nodes = [9, 4, 6, 9].map(vertex).to_vec();
        // Of 4, 6 and 9.
        let beside = Column::Beside(Beside {
            nodes: Arc::new(Column::Nodes(nodes.into())),
            each: column([1, 2, 1].map(Value::Int64)),
        });
        let alike = of(&[Arc::new(beside)], 4, Likeness::Equal);
        assert_eq!(alike, (vec![0, 0, 1, 0], vec![0, 2]));
    }

    #[test]
    fn the_integers_of_each_group_are_told_apart_once() {
        let groups = Alike::of(
            &[Some(column([7, 7, 8, 7, 8].map(Value::Int64)))],
            5,
            Likeness::Equal,
        );
        let numbers = column([1, 2, 1, 1, 1].map(Value::Int64));
        let (alike, of) = groups.with_integers(&numbers).unwrap();
        assert_eq!(alike.groups, [0, 1, 2, 0, 2]);
        assert_eq!(alike.firsts, [0, 1, 2]);
        assert_eq!(of, [0, 0, 1]);
        let other = column([
            Value::Int64(1),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ]);
        assert!(groups.with_integers(&other).is_none());
    }
}
