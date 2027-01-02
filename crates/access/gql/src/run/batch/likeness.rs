//! Which rows of a batch are alike by what they hold.

use std::hash::RandomState;
use std::sync::Arc;

use leaph_gql::{GroupKey, Value};

use super::alike::{Alike, Spread};
use super::column::{Beside, Column};
use crate::row::{Held, Part};
use crate::run::group::Key;

/// What makes two values one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Likeness {
    /// They are equal, whatever their types.
    Equal,
    /// They are the very same: 5 and 5.0 are two.
    Same,
}

/// What each of `held` is by `of`, if all are.
fn all<'h, T>(held: &'h [Held], of: impl Fn(&'h Value) -> Option<T>) -> Option<Vec<T>> {
    let is = |one: &'h Held| match one.part() {
        Part::Value(value) => of(value),
        Part::Element(_) => None,
    };
    let _is_one = is(held.first()?)?;
    held.iter().map(is).collect()
}

/// `value`, if it is an integer of eight bytes.
const fn long(value: &Value) -> Option<i64> {
    if let Value::Int64(number) = value {
        Some(*number)
    } else {
        None
    }
}

/// `value`, if it is an integer of four bytes.
const fn short(value: &Value) -> Option<i32> {
    if let Value::Int32(number) = value {
        Some(*number)
    } else {
        None
    }
}

impl Likeness {
    /// So many `rows`, which hold these in some places, by what makes them
    /// one.
    pub(super) fn alike(self, columns: &[Option<Arc<Column>>], rows: usize) -> Alike {
        let columns = columns.iter().flatten();
        let alike = columns.map(|column| self.by_one(column, rows));
        // Rows are alike in two places when they are in each.
        let both = |one: Alike, other: Alike| {
            Alike::by::<_, Spread>(one.groups.into_iter().zip(other.groups))
        };
        alike.reduce(both).unwrap_or_else(|| Alike {
            groups: vec![0; rows],
            firsts: (0..1).take(rows).collect(),
        })
    }

    /// As [`Self::alike`], of what the vertices of the rows have.
    fn beside(self, beside: &Beside) -> Alike {
        let Column::Nodes(nodes) = &*beside.nodes else {
            return Alike::default();
        };
        let distinct = nodes.distinct();
        let each = self.by_one(&beside.each, distinct.len());
        let groups = distinct.spread(each.groups);
        let mut firsts = vec![u32::MAX; each.firsts.len()];
        for (row, group) in (0_u32..).zip(&groups) {
            let there = usize::try_from(*group).ok();
            if let Some(first) = there.and_then(|there| firsts.get_mut(there)) {
                *first = row.min(*first);
            }
        }
        Alike { groups, firsts }
    }

    /// As [`Self::alike`], of what the rows hold in one place.
    fn by_one<'c>(self, column: &'c Column, rows: usize) -> Alike {
        let held = match column {
            Column::Nodes(nodes) => return nodes.alike(),
            Column::Counts(counts) => return Alike::by::<_, Spread>(counts.iter().copied()),
            Column::Edges(edges) => return Alike::by::<_, Spread>(edges.iter()),
            Column::Beside(beside) => return self.beside(beside),
            Column::Mixed(held) => held,
        };
        if let Some(alike) = integers(held) {
            return alike;
        }
        let text = |value: &'c Value| {
            if let Value::Text(text) = value {
                Some(text)
            } else {
                None
            }
        };
        if let Some(texts) = all(held, text) {
            return Alike::by::<_, Spread>(texts.into_iter());
        }
        let each = (0..rows).map(|place| column.held(place));
        match self {
            Self::Equal => {
                let keys = each.map(|one| GroupKey::new(one.into()));
                Alike::by::<_, RandomState>(keys)
            }
            Self::Same => Alike::by::<_, RandomState>(each.map(|one| Key::new(vec![one]))),
        }
    }
}

/// Rows that hold `held`, by these, if they are all integers of one type.
fn integers(held: &[Held]) -> Option<Alike> {
    if let Some(all) = all(held, long) {
        return Some(Alike::by::<_, Spread>(all.into_iter()));
    }
    Some(Alike::by::<_, Spread>(all(held, short)?.into_iter()))
}

/// The rows of each group of `alike` that hold the same in `column` as one,
/// with the group that each is in, if all of them hold integers of one type.
pub(super) fn with_integers(alike: &Alike, column: &Column) -> Option<(Alike, Vec<u32>)> {
    let Column::Mixed(held) = column else {
        return None;
    };
    let pairs = alike.groups.iter().zip(integers(held)?.groups);
    let both = Alike::by::<_, Spread>(pairs);
    let group = |row: &u32| alike.groups.get(usize::try_from(*row).ok()?).copied();
    let groups = both.firsts.iter().filter_map(group).collect();
    Some((both, groups))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use leaph_gql::Value;
    use oleaph_graph::GlobalVertexId;

    use super::{Likeness, with_integers};
    use crate::row::Held;
    use crate::run::batch::column::{Beside, Column};

    fn column(values: impl IntoIterator<Item = Value>) -> Arc<Column> {
        Arc::new(Column::of(values.into_iter().map(Held::from).collect()))
    }

    fn of(columns: &[Arc<Column>], rows: usize, by_what: Likeness) -> (Vec<u32>, Vec<u32>) {
        let columns: Vec<_> = columns.iter().cloned().map(Some).collect();
        let alike = by_what.alike(&columns, rows);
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
        let groups = Likeness::Equal.alike(&[Some(column([7, 7, 8, 7, 8].map(Value::Int64)))], 5);
        let numbers = [1, 2, 1, 1, 1];
        for held in [
            numbers.map(Value::Int32),
            numbers.map(|n| Value::Int64(n.into())),
        ] {
            let (alike, of) = with_integers(&groups, &column(held)).unwrap();
            assert_eq!(alike.groups, [0, 1, 2, 0, 2]);
            assert_eq!(alike.firsts, [0, 1, 2]);
            assert_eq!(of, [0, 0, 1]);
        }
        let other = column([
            Value::Int64(1),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ]);
        assert!(with_integers(&groups, &other).is_none());
    }
}
