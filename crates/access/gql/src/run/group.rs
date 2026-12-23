//! Rows that are alike: groups of them, sets, and what is made of a group.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use leaph_gql::Value;
use leaph_gql::ast::SetOp;
use leaph_gql::hash_value_for_join;
use leaph_gql_eval::aggregate::{Accumulator, Duplicates, Operands};

use super::eval::Sight;
use super::fault::Fault;
use crate::plan::expr::{Expr, Fold};
use crate::plan::{Repeats, Slot};
use crate::row::Row;

/// Values that rows are told apart by: NULL is like NULL.
#[derive(Debug, Clone, PartialEq)]
struct Key(Vec<Value>);

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for value in &self.0 {
            hash_value_for_join(value, state);
        }
    }
}

impl Key {
    /// What `row` holds in `slots`.
    fn of(slots: &[Slot], row: &Row) -> Self {
        Self(slots.iter().map(|slot| row.get(*slot).clone()).collect())
    }
}

/// Rows by a key, the groups in the order that the first of each came.
#[derive(Debug, Default)]
pub(super) struct Groups {
    places: HashMap<Key, usize>,
    groups: Vec<Vec<Row>>,
}

impl Groups {
    /// `rows` by what they hold in `slots`.
    pub(super) fn of(slots: &[Slot], rows: Vec<Row>) -> Self {
        let mut groups = Self::default();
        for row in rows {
            groups.add(Key::of(slots, &row), row);
        }
        groups
    }

    /// Adds `row` to the group of `key`.
    fn add(&mut self, key: Key, row: Row) {
        let next = self.groups.len();
        let place = *self.places.entry(key).or_insert(next);
        match self.groups.get_mut(place) {
            Some(group) => group.push(row),
            None => self.groups.push(vec![row]),
        }
    }

    /// The first row of each group.
    pub(super) fn firsts(self) -> Vec<Row> {
        let firsts = self.groups.into_iter();
        firsts
            .filter_map(|group| group.into_iter().next())
            .collect()
    }

    /// The rows that hold what `row` does in `slots`.
    fn like(&self, slots: &[Slot], row: &Row) -> &[Row] {
        let place = self.places.get(&Key::of(slots, row));
        let group = place.and_then(|place| self.groups.get(*place));
        group.map_or(&[], Vec::as_slice)
    }

    /// Takes one row like `row` out, if there is one.
    fn take(&mut self, slots: &[Slot], row: &Row) -> Option<Row> {
        let place = self.places.get(&Key::of(slots, row))?;
        self.groups.get_mut(*place)?.pop()
    }
}

/// `rows` and `others`, which hold the same `slots`, put together as `how`
/// says.
pub(super) fn combine(how: SetOp, slots: &[Slot], rows: Vec<Row>, others: Vec<Row>) -> Vec<Row> {
    let distinct = |all| Groups::of(slots, all).firsts();
    match how {
        SetOp::UnionAll => rows.into_iter().chain(others).collect(),
        SetOp::Union | SetOp::UnionDistinct => distinct(rows.into_iter().chain(others).collect()),
        SetOp::ExceptAll => {
            let mut others = Groups::of(slots, others);
            let is_left = |row: &Row| others.take(slots, row).is_none();
            rows.into_iter().filter(is_left).collect()
        }
        SetOp::IntersectAll => {
            let mut others = Groups::of(slots, others);
            let is_both = |row: &Row| others.take(slots, row).is_some();
            rows.into_iter().filter(is_both).collect()
        }
        SetOp::Except | SetOp::ExceptDistinct => {
            let others = Groups::of(slots, others);
            let rows = distinct(rows).into_iter();
            rows.filter(|row| others.like(slots, row).is_empty())
                .collect()
        }
        SetOp::Intersect | SetOp::IntersectDistinct => {
            let others = Groups::of(slots, others);
            let rows = distinct(rows).into_iter();
            rows.filter(|row| !others.like(slots, row).is_empty())
                .collect()
        }
        SetOp::Otherwise => {
            if rows.is_empty() {
                others
            } else {
                rows
            }
        }
    }
}

/// How many rows `row` stands for, as it has in `slot`: itself, if it says
/// nothing.
pub(super) fn times(slot: Slot, row: &Row) -> u64 {
    if let Value::Uint64(times) = row.get(slot) {
        *times
    } else {
        1
    }
}

/// One of those of `rows` that are alike, with how many they are in `slot`.
pub(super) fn counted(slot: Slot, rows: Vec<Row>) -> Vec<Row> {
    let mut places: HashMap<Key, usize> = HashMap::new();
    let mut counted: Vec<(Row, u64)> = Vec::new();
    for mut row in rows {
        let more = times(slot, &row);
        row.put(slot, Value::Null);
        let next = counted.len();
        let place = *places.entry(Key(row.clone().into_values())).or_insert(next);
        match counted.get_mut(place) {
            Some((_, held)) => *held = held.saturating_add(more),
            None => counted.push((row, more)),
        }
    }
    let counted = counted.into_iter();
    counted
        .map(|(row, held)| row.with(slot, Value::Uint64(held)))
        .collect()
}

/// The first of each group of `rows`, which `by` tells apart, and what
/// `folds` make of the group. A row counts as many times as it has in
/// `slot`.
pub(super) fn fold(
    sight: &Sight<'_>,
    by: &[Expr],
    folds: &[(Slot, Fold)],
    slot: Slot,
    rows: &[Row],
) -> Result<Vec<Row>, Fault> {
    let mut groups = Groups::default();
    for row in rows {
        let key = by.iter().map(|key| sight.eval(key, row));
        groups.add(Key(key.collect::<Result<_, _>>()?), row.clone());
    }
    let mut groups = groups.groups;
    // All rows are one group where nothing tells them apart, even none.
    if by.is_empty() && groups.is_empty() {
        groups.push(Vec::new());
    }
    let folded = groups.into_iter().map(|group| {
        let mut out = group.first().cloned().unwrap_or_default();
        for (place, fold) in folds {
            out.put(*place, fold_group(sight, fold, slot, &group)?);
        }
        out.put(slot, Value::Null);
        Ok(out)
    });
    folded.collect()
}

/// What `fold` makes of `group`, whose rows have in `slot` how many they
/// are.
fn fold_group(sight: &Sight<'_>, fold: &Fold, slot: Slot, group: &[Row]) -> Result<Value, Fault> {
    let duplicates = match fold.repeats {
        Repeats::Kept => Duplicates::Keep,
        Repeats::Dropped => Duplicates::Drop,
    };
    let mut folded = Accumulator::new(fold.function, duplicates, Vec::new())?;
    for row in group {
        if sight.all(fold.filter.as_slice(), row)? {
            for _ in 0..times(slot, row) {
                folded.update(&Operand { sight, fold, row })?;
            }
        }
    }
    Ok(folded.finish()?)
}

/// What one row gives to a fold.
struct Operand<'a> {
    sight: &'a Sight<'a>,
    fold: &'a Fold,
    row: &'a Row,
}

impl Operand<'_> {
    /// What `expr` is, NULL when it is not there.
    fn eval(&self, expr: Option<&Expr>) -> Result<Value, Fault> {
        expr.map_or(Ok(Value::Null), |expr| self.sight.eval(expr, self.row))
    }
}

impl Operands for Operand<'_> {
    type Error = Fault;

    fn value(&self) -> Result<Value, Fault> {
        self.eval(self.fold.value.as_ref())
    }

    fn fraction(&self) -> Result<Value, Fault> {
        self.eval(self.fold.fraction.as_ref())
    }

    fn sort_keys(&self) -> Result<Vec<Value>, Fault> {
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher as _, RandomState};

    use leaph_gql::Value;

    use super::Key;

    #[test]
    fn keys_that_differ_are_told_apart_by_their_hash() {
        let state = RandomState::new();
        let hash = |value| state.hash_one(Key(vec![Value::Int64(1), value]));
        assert_eq!(hash(Value::Int64(2)), hash(Value::Int64(2)));
        assert_ne!(hash(Value::Int64(2)), hash(Value::Int64(3)));
    }
}
