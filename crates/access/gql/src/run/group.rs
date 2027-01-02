//! Rows that are alike: groups of them, sets, and what is made of a group.

pub(super) mod joined;
mod sets;
pub(crate) mod wanted;
pub(super) mod window;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::iter::successors;
use std::num::NonZeroU64;
use std::slice;

use leaph_gql::ast::{AggregateFunc, SetOp};
use leaph_gql::{GroupKey, Value, hash_value_for_join};
use leaph_gql_eval::aggregate::{Accumulator, Duplicates, Operands};

use super::eval::Sight;
use super::eval::function::{comparable, known};
use super::fault::Fault;
use crate::plan::expr::{Expr, Fold};
use crate::plan::{Repeats, Sets, Slot};
use crate::row::{Held, Part, Row};
use crate::run::facts::gathered::weight::Weigh;

/// The very values that a row holds, of which one row can stand for all with
/// the same: 5 and 5.0 are two, though they are in one group.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Key(Vec<Held>);

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for held in &self.0 {
            match held.part() {
                Part::Element(element) => element.hash(state),
                Part::Value(value) => hash_value_for_join(value, state),
            }
        }
    }
}

impl Key {
    /// That of a row that holds `held` where it matters.
    pub(super) const fn new(held: Vec<Held>) -> Self {
        Self(held)
    }

    /// What `row` holds in `slots`.
    fn of(slots: &[Slot], row: &Row) -> Self {
        Self(slots.iter().map(|slot| row.held(*slot).clone()).collect())
    }
}

/// What the rows of a group are alike in: numbers that are equal are, whatever
/// their types, and NULL is like NULL.
type Group = Vec<GroupKey>;

/// The group of `row` by what it holds in `slots`.
fn group_of(slots: &[Slot], row: &Row) -> Group {
    let values = slots
        .iter()
        .map(|slot| row.held(*slot).value().into_owned());
    values.map(GroupKey::new).collect()
}

/// The places of the groups that rows with these `keys` make, those with the
/// same in one, in the order that the first of each came.
pub(super) fn places(keys: Vec<Vec<Value>>) -> Vec<usize> {
    let mut known = HashMap::new();
    keys.into_iter()
        .map(|key| {
            let key: Group = key.into_iter().map(GroupKey::new).collect();
            let next = known.len();
            *known.entry(key).or_insert(next)
        })
        .collect()
}

/// The places of those of `rows`, each the values under some keys, that share
/// all values of no key with one before that is here too. NULL is shared by
/// none.
pub(super) fn unlike(rows: Vec<Vec<Vec<Value>>>) -> Vec<usize> {
    let mut known = HashSet::new();
    let rows = rows.into_iter().enumerate();
    let unlike = rows.filter_map(|(place, row)| {
        let held = row.into_iter().enumerate();
        let held = held.filter(|(_, values)| !values.contains(&Value::Null));
        let held: Vec<_> = held
            .map(|(key, values)| (key, Key(values.into_iter().map(Held::from).collect())))
            .collect();
        let is_unlike = !held.iter().any(|value| known.contains(value));
        if is_unlike {
            known.extend(held);
        }
        is_unlike.then_some(place)
    });
    unlike.collect()
}

/// Which rows there have been, by what they held in some places.
#[derive(Debug, Default)]
pub(super) struct Seen(HashSet<Group>);

impl Seen {
    /// Those of `rows` that hold in `slots` what none did before.
    pub(super) fn only_new(&mut self, slots: &[Slot], rows: Vec<Row>) -> Vec<Row> {
        let rows = rows.into_iter();
        rows.filter(|row| self.0.insert(group_of(slots, row)))
            .collect()
    }
}

/// Rows by a key, the groups in the order that the first of each came.
#[derive(Debug)]
pub(super) struct Groups<R> {
    places: HashMap<Group, usize>,
    groups: Vec<Vec<R>>,
}

impl<R> Default for Groups<R> {
    fn default() -> Self {
        Self {
            places: HashMap::new(),
            groups: Vec::new(),
        }
    }
}

impl<R> Groups<R> {
    /// Adds `row` to the group of `key`.
    fn add(&mut self, key: Group, row: R) {
        let next = self.groups.len();
        let place = *self.places.entry(key).or_insert(next);
        match self.groups.get_mut(place) {
            Some(group) => group.push(row),
            None => self.groups.push(vec![row]),
        }
    }
}

impl Groups<Row> {
    /// `rows` by what they hold in `slots`.
    pub(super) fn of(slots: &[Slot], rows: Vec<Row>) -> Self {
        let mut groups = Self::default();
        for row in rows {
            groups.add(group_of(slots, &row), row);
        }
        groups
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
        let place = self.places.get(&group_of(slots, row));
        let group = place.and_then(|place| self.groups.get(*place));
        group.map_or(&[], Vec::as_slice)
    }

    /// Takes one row like `row` out, if there is one.
    fn take(&mut self, slots: &[Slot], row: &Row) -> Option<Row> {
        let place = self.places.get(&group_of(slots, row))?;
        self.groups.get_mut(*place)?.pop()
    }
}

impl Weigh for Alike {
    fn weight(&self) -> usize {
        let keys = self.places.keys().map(|key| Weigh::weigh_all(&key.0));
        keys.fold(size_of_val(self.held.as_slice()), usize::saturating_add)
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
fn times(slot: Slot, row: &Row) -> NonZeroU64 {
    let times = if let Value::Uint64(times) = &*row.held(slot).value() {
        NonZeroU64::new(*times)
    } else {
        None
    };
    times.unwrap_or(NonZeroU64::MIN)
}

/// `rows`, each of which stands for so many times as many as before; none
/// where that is none.
pub(super) fn multiplied<'r>(slot: Slot, rows: impl Iterator<Item = (&'r Row, u64)>) -> Vec<Row> {
    let multiplied = rows.filter_map(|(row, count)| {
        let times = times(slot, row).saturating_mul(NonZeroU64::new(count)?);
        Some(row.with([(slot, Value::Uint64(times.get()))]))
    });
    multiplied.collect()
}

/// How many rows `folds` hold of `rows` to make something of, those that
/// one of these stands for each by itself. Each of several `sets` holds them.
pub(super) fn held(
    (folds, sets): (&[(Slot, Fold)], &Option<Sets>),
    slot: Slot,
    rows: &[Row],
) -> Result<usize, Fault> {
    for (_, fold) in folds {
        if accumulator(fold)?.holds_every_row() {
            let all = rows.iter().map(|row| times(slot, row).get());
            let all = all.fold(0, u64::saturating_add);
            let all = usize::try_from(all).unwrap_or(usize::MAX);
            let groupings = sets.as_ref().map_or(1, |sets| sets.each.len());
            return Ok(all.saturating_mul(groupings));
        }
    }
    Ok(rows.len())
}

/// What `fold` makes of no rows yet.
pub(super) fn accumulator(fold: &Fold) -> Result<Accumulator, Fault> {
    let duplicates = match fold.repeats {
        Repeats::Kept => Duplicates::Keep,
        Repeats::Dropped => Duplicates::Drop,
    };
    let order = fold.order.iter().map(|(_, order)| *order).collect();
    Ok(Accumulator::new(fold.function, duplicates, order)?)
}

/// Rows of a few places, those alike as one.
#[derive(Debug)]
pub(crate) struct Alike {
    of: Vec<Slot>,
    /// Where a row has how many it stands for; `None` when nobody asks.
    times: Option<Slot>,
    places: HashMap<Key, usize>,
    /// How many each stands for, by its place.
    held: Vec<NonZeroU64>,
}

impl Alike {
    /// None yet, of rows of what the places `of` hold.
    pub(crate) fn new(of: &[Slot], times: Option<Slot>) -> Self {
        Self {
            of: of.to_vec(),
            times,
            places: HashMap::new(),
            held: Vec::new(),
        }
    }

    /// `rows` of what the places `of` hold, those alike as one.
    pub(super) fn all(of: &[Slot], times: Option<Slot>, rows: &[Row]) -> Vec<Row> {
        let mut alike = Self::new(of, times);
        for row in rows {
            alike.add(row);
        }
        alike.into_rows()
    }

    /// How many rows there are.
    pub(crate) const fn len(&self) -> usize {
        self.held.len()
    }

    /// Adds what `row` holds in the places.
    pub(crate) fn add(&mut self, row: &Row) {
        let more = self.times.map_or(NonZeroU64::MIN, |slot| times(slot, row));
        let next = self.held.len();
        let place = *self.places.entry(Key::of(&self.of, row)).or_insert(next);
        match self.held.get_mut(place) {
            Some(held) => *held = held.saturating_add(more.get()),
            None => self.held.push(more),
        }
    }

    /// The rows, in the order that the first of each came.
    pub(crate) fn into_rows(self) -> Vec<Row> {
        let mut keys: Vec<_> = self.places.into_iter().collect();
        keys.sort_unstable_by_key(|(_, place)| *place);
        let rows = keys.into_iter().zip(self.held);
        rows.map(|((key, _), held)| {
            let times = self
                .times
                .map(|slot| (slot, Value::Uint64(held.get()).into()));
            Row::of(self.of.iter().copied().zip(key.0).chain(times))
        })
        .collect()
    }
}

/// One of those of `rows` that are alike, with how many they are in `slot`.
pub(super) fn counted(slot: Slot, rows: &[Row]) -> Vec<Row> {
    // Where none has anything, all are alike.
    let held = rows.iter().flat_map(|row| {
        let places = successors(Some(Slot::FIRST), |place| Some(place.next()));
        places.zip(row)
    });
    let held = held.filter(|(_, held)| **held != Held::NOTHING);
    let mut of: BTreeSet<_> = held.map(|(place, _)| place).collect();
    let _is_counted = of.remove(&slot);
    let of: Vec<_> = of.into_iter().collect();
    Alike::all(&of, Some(slot), rows)
}

/// The first of each group of `rows`, which `by` tells apart, and what
/// `folds` make of the group. A row counts as many times as it has in
/// `slot`. Of several groupings `sets`, those of each.
pub(super) fn fold(
    sight: &Sight<'_>,
    (by, sets): (&[Expr], &Option<Sets>),
    folds: &[(Slot, Fold)],
    slot: Slot,
    rows: &[Row],
) -> Result<Vec<Row>, Fault> {
    if let Some(sets) = sets {
        return sets::fold(sight, (by, sets), folds, slot, rows);
    }
    let mut groups = Groups::default();
    for row in rows {
        let key = by.iter().map(|key| {
            let key = sight.keeping(sight.eval(key, row)?)?;
            Ok::<_, Fault>(GroupKey::new(key))
        });
        groups.add(key.collect::<Result<_, _>>()?, row);
    }
    let mut groups = groups.groups;
    // All rows are one group where nothing tells them apart, even none.
    if by.is_empty() && groups.is_empty() {
        groups.push(Vec::new());
    }
    let folded = groups.into_iter().map(|group| {
        let mut out = group
            .first()
            .map_or_else(Row::default, |row| (*row).clone());
        for (place, fold) in folds {
            out.put(*place, fold_group(sight, fold, slot, &group)?);
        }
        out.put(slot, Value::Null);
        Ok(sight.keeping(out)?)
    });
    folded.collect()
}

/// What `fold` makes of `group`, whose rows have in `slot` how many they
/// are.
fn fold_group(sight: &Sight<'_>, fold: &Fold, slot: Slot, group: &[&Row]) -> Result<Value, Fault> {
    let mut folded = accumulator(fold)?;
    for row in group {
        add(sight, fold, (row, times(slot, row)), &mut folded)?;
    }
    Ok(folded.finish()?)
}

/// Adds `row`, which stands for so many, to what is `folded` of `fold`, if it
/// counts.
pub(super) fn add(
    sight: &Sight<'_>,
    fold: &Fold,
    (row, times): (&Row, NonZeroU64),
    folded: &mut Accumulator,
) -> Result<(), Fault> {
    if sight.all(fold.filter.as_slice(), row)? {
        let stays = folded.holds_every_row().then_some(times);
        let operand = Operand {
            sight,
            fold,
            row,
            stays,
        };
        folded.update_times(&operand, times)?;
    }
    Ok(())
}

/// What one row gives to a fold.
struct Operand<'a> {
    sight: &'a Sight<'a>,
    fold: &'a Fold,
    row: &'a Row,
    /// How many times what it gives stays with the fold, if it does.
    stays: Option<NonZeroU64>,
}

impl Operand<'_> {
    /// `value`, if there is room for it as often as it stays.
    fn staying(&self, value: Value) -> Result<Value, Fault> {
        if let Some(times) = self.stays {
            let times = usize::try_from(times.get()).unwrap_or(usize::MAX);
            self.sight.making(value.weight().saturating_mul(times))?;
        }
        Ok(value)
    }

    /// What `expr` is, NULL when it is not there.
    fn eval(&self, expr: Option<&Expr>) -> Result<Value, Fault> {
        expr.map_or(Ok(Value::Null), |expr| self.sight.eval(expr, self.row))
    }
}

impl Operands for Operand<'_> {
    type Error = Fault;

    fn value(&self) -> Result<Value, Fault> {
        let value = self.eval(self.fold.value.as_ref())?;
        if matches!(self.fold.function, AggregateFunc::Min | AggregateFunc::Max) {
            known(slice::from_ref(&value))?;
        }
        self.staying(value)
    }

    fn second(&self) -> Result<Value, Fault> {
        self.eval(self.fold.fraction.as_ref())
    }

    fn sort_keys(&self) -> Result<Vec<Value>, Fault> {
        let keys = self.fold.order.iter();
        keys.map(|(key, _)| self.staying(comparable(self.sight.eval(key, self.row)?)))
            .collect()
    }

    fn remember(&self, value: &Value) -> Result<(), Fault> {
        Ok(self.sight.making(value.weight())?)
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher as _, RandomState};

    use leaph_gql::Value;
    use oleaph_graph::GlobalVertexId;

    use super::{Alike, Groups, Key};
    use crate::plan::Slot;
    use crate::row::element::Element;
    use crate::row::{Held, Row};
    use crate::run::facts::gathered::weight::Weigh as _;

    #[test]
    fn keys_that_differ_are_told_apart_by_their_hash() {
        let state = RandomState::new();
        let hash = |held| state.hash_one(Key(vec![Value::Int64(1).into(), held]));
        let vertex = |bits| Held::from(Element::Node(GlobalVertexId::from_bits(bits).unwrap()));
        let number = |number| Held::from(Value::Int64(number));
        for [one, other] in [[number(2), number(3)], [vertex(2), vertex(3)]] {
            assert_eq!(hash(one.clone()), hash(one.clone()));
            assert_ne!(hash(one), hash(other));
        }
    }

    #[test]
    fn equal_numbers_are_one_group_and_yet_two_rows() {
        let rows = [Value::Int64(5), Value::Float64(5.0)];
        let rows = rows.map(|value| Row::of([(Slot::FIRST, value)]));
        assert_eq!(
            Groups::of(&[Slot::FIRST], rows.to_vec()).firsts(),
            rows.get(..1).unwrap()
        );
        assert_eq!(Alike::all(&[Slot::FIRST], None, &rows), rows);
    }

    #[test]
    fn rows_alike_count_as_the_one_that_is_held() {
        let mut alike = Alike::new(&[Slot::FIRST], None);
        let held = [1, 2, 1, 3].map(|value| {
            alike.add(&Row::of([(Slot::FIRST, Value::Int64(value))]));
            alike.len()
        });
        assert_eq!(held, [1, 2, 2, 3]);
        assert!(
            alike.weight() >= 3 * size_of::<Held>(),
            "{}",
            alike.weight()
        );
    }
}
