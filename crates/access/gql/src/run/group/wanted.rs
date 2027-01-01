//! Which of some rows the steps after them have a use for.
//!
//! The first few rows by some order are the first few of the first few of
//! each part, so whoever has part of the rows can leave the others out.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use leaph_gql::Value;
use leaph_gql::ast::Ranking;
use leaph_gql_eval::first::{First, first_rows};
use leaph_gql_eval::sort_order::{Incomparable, compare_sort_keys, try_sort_by};

use super::{Groups, counted};
use crate::plan::access::ranked::{first_of, sliced};
use crate::plan::expr::{Expr, Order};
use crate::plan::{Repeats, Slot, Step};
use crate::row::Row;
use crate::run::eval::function::comparable;
use crate::run::facts::gathered::{Excess, Gathered, is_within_bounds};

/// So many rows are no more work than one.
const FEW: usize = 1 << 10;

/// The rows that the steps after them have a use for.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Wanted<'s> {
    /// All of them.
    All,
    /// So many, whichever they are.
    Any(usize),
    /// So many, the first by these.
    First(usize, &'s [(Expr, Order)]),
    /// One of those that hold the same in these places.
    Unlike(&'s [(Slot, Expr)]),
    /// One of those alike, with how many they are here.
    Counted(Slot),
}

impl<'s> Wanted<'s> {
    /// Those that `steps` have a use for.
    pub(crate) fn by(steps: &'s [Step]) -> Self {
        match steps {
            [Step::Project(columns, Repeats::Dropped), ..] => Self::Unlike(columns),
            [Step::Fold { times, .. }, ..] => Self::Counted(*times),
            [Step::Sort(keys), after @ ..] => {
                first_of(after).map_or(Self::All, |most| Self::First(most, keys))
            }
            [next, ..] => sliced(next).map_or(Self::All, Self::Any),
            [] => Self::All,
        }
    }

    /// Whether `rows` rows are all that is wanted, whichever they are.
    pub(crate) const fn is_met_by(self, rows: usize) -> bool {
        matches!(self, Self::Any(most) if rows >= most)
    }

    /// How many rows to go on with at first: some may be found in vain
    /// once there are as many as are wanted. Never none, which would lead
    /// nowhere.
    pub(crate) fn at_once(self) -> NonZeroUsize {
        let rows = if let Self::Any(most) = self {
            most.max(FEW)
        } else {
            usize::MAX
        };
        NonZeroUsize::new(rows).unwrap_or(NonZeroUsize::MIN)
    }

    /// Those of `rows` that are wanted.
    pub(crate) fn of(self, rows: Vec<Row>) -> Vec<Row> {
        match self {
            Self::All => rows,
            Self::Any(most) => rows.into_iter().take(most).collect(),
            Self::First(most, keys) => first(most, keys, rows),
            Self::Counted(times) => counted(times, &rows),
            Self::Unlike(columns) => {
                let slots: Option<Vec<_>> = columns.iter().map(|(_, value)| held(value)).collect();
                match slots {
                    Some(slots) => Groups::of(&slots, rows).firsts(),
                    None => rows,
                }
            }
        }
    }
}

/// Rows that come a few at a time, of which those that are wanted stay.
#[derive(Debug)]
pub(crate) struct Kept<'s> {
    wanted: Wanted<'s>,
    rows: Gathered<Row>,
    /// How many there may be before the others are left out again: twice as
    /// many as stayed, so that each row is looked at a few times at most.
    most: usize,
}

impl<'s> Kept<'s> {
    /// None yet of those that are `wanted`, to be put to `rows`.
    pub(crate) const fn new(wanted: Wanted<'s>, rows: Gathered<Row>) -> Self {
        Self {
            wanted,
            rows,
            most: FEW,
        }
    }

    /// Whether there are all that are wanted.
    pub(crate) const fn is_met(&self) -> bool {
        self.wanted.is_met_by(self.rows.len())
    }

    /// Adds `rows`, unless those that are wanted come to too many.
    pub(crate) fn add(&mut self, rows: Vec<Row>) -> Result<(), Excess> {
        let held = self.rows.len().saturating_add(rows.len());
        if held <= self.most && is_within_bounds(held) {
            return self.rows.add(rows);
        }
        let mut all = self.rows.take();
        all.extend(rows);
        self.rows.add(self.wanted.of(all))?;
        self.most = self.rows.len().saturating_mul(2).max(FEW);
        Ok(())
    }

    /// The rows.
    pub(crate) fn finish(self) -> Vec<Row> {
        self.wanted.of(self.rows.done())
    }
}

/// The place whose value `expr` is, if it is one.
const fn held(expr: &Expr) -> Option<Slot> {
    if let Expr::Bound(slot) = expr {
        Some(*slot)
    } else {
        None
    }
}

/// The first `most` of `rows` by `keys`: all of them if these are not in
/// the rows, or cannot be compared, for whoever has all rows to say.
fn first(most: usize, keys: &[(Expr, Order)], rows: Vec<Row>) -> Vec<Row> {
    let slots: Option<Vec<_>> = keys.iter().map(|(key, _)| held(key)).collect();
    let Some(slots) = slots else {
        return rows;
    };
    let orders: Vec<_> = keys.iter().map(|(_, order)| *order).collect();
    let key = |row: &Row| -> Vec<_> {
        slots
            .iter()
            .map(|slot| row.held(*slot).value().into_owned())
            .collect()
    };
    let keyed = (0_usize..).zip(rows.iter().map(key));
    let Ok(kept) = sorted(keyed, &orders, Some(most)) else {
        return rows;
    };
    let kept: BTreeSet<_> = kept.into_iter().collect();
    let rows = rows.into_iter().zip(0_usize..);
    rows.filter(|(_, at)| kept.contains(at))
        .map(|(row, _)| row)
        .collect()
}

/// `rows`, each with what it is ordered by, in the order of `orders`, those
/// alike as they came: the first `most` of them, or all.
pub(in crate::run) fn sorted<T>(
    rows: impl Iterator<Item = (T, Vec<Value>)>,
    orders: &[Order],
    most: Option<usize>,
) -> Result<Vec<T>, Incomparable> {
    let by = Ranking::RowNumber;
    let rows = rows.map(|(row, keys)| (row, keys.into_iter().map(comparable).collect()));
    first_rows(rows.map(Ok), orders, most.map(|most| First { by, most }))
}

/// What the last of `rows` by `keys` has for these, if they are `most`.
pub(crate) fn last(most: usize, keys: &[(Expr, Order)], rows: &[Row]) -> Option<Vec<Value>> {
    if rows.len() != most {
        return None;
    }
    let slots: Vec<_> = keys
        .iter()
        .map(|(key, _)| held(key))
        .collect::<Option<_>>()?;
    let orders: Vec<_> = keys.iter().map(|(_, order)| *order).collect();
    let key = |row: &Row| -> Vec<_> {
        slots
            .iter()
            .map(|slot| row.held(*slot).value().into_owned())
            .collect()
    };
    let sorted = try_sort_by(rows.iter().map(key).collect(), |left, right| {
        compare_sort_keys(left, right, &orders)
    });
    sorted.ok()?.pop()
}

#[cfg(test)]
mod tests {

    use leaph_gql::Value;

    use std::num::NonZeroUsize;

    use super::{Kept, Wanted};
    use crate::plan::expr::{Expr, Order};
    use crate::plan::{Repeats, Slot, Step};
    use crate::row::Row;
    use crate::run::facts::gathered::{Excess, Gathered};
    use oleaph_shares::Room;

    /// The most rows that a query may have at once.
    const MOST: usize = 1 << 20;
    const HELD: Expr = Expr::Bound(Slot::FIRST);

    fn sort() -> Step {
        Step::Sort(vec![(HELD, Order::default())])
    }

    fn slice(skip: Option<i64>, most: Option<i64>) -> Step {
        let [skip, most] = [skip, most].map(|n| n.map(|n| Expr::Constant(Value::Int64(n))));
        Step::Slice { skip, most }
    }

    /// What is wanted of rows that hold 3, 1, 2, 1 before `steps`.
    fn wanted(steps: &[Step]) -> Vec<i128> {
        let rows = [3, 1, 2, 1].map(|held| Row::of([(Slot::FIRST, Value::Int64(held))]));
        let rows = Wanted::by(steps).of(rows.to_vec());
        let held = rows
            .iter()
            .map(|row| row.held(Slot::FIRST).value().as_i128());
        held.collect::<Option<_>>().unwrap()
    }

    #[test]
    fn rows_that_no_step_looks_at_are_left_out() {
        let all = [3, 1, 2, 1];
        assert_eq!(wanted(&[]), all);
        assert_eq!(wanted(&[sort()]), all);
        assert_eq!(wanted(&[slice(None, Some(2))]), [3, 1]);
        assert_eq!(wanted(&[slice(Some(1), Some(2))]), [3, 1, 2]);
        assert_eq!(wanted(&[slice(Some(1), None)]), all);
        assert_eq!(wanted(&[slice(None, Some(-1))]), all);
        assert_eq!(wanted(&[sort(), slice(None, Some(3))]), [1, 2, 1]);
        assert_eq!(wanted(&[sort(), slice(Some(1), Some(1))]), [1, 1]);
        assert_eq!(wanted(&[sort(), sort(), slice(None, Some(1))]), all);
    }

    #[test]
    fn rows_are_sorted_and_counted_past_steps_that_make_one_of_each() {
        let as_is = || Step::Project(vec![(Slot::FIRST, HELD)], Repeats::Kept);
        assert_eq!(wanted(&[sort(), as_is(), slice(None, Some(2))]), [1, 1]);
        let without = Step::Filter(Vec::new());
        assert_eq!(
            wanted(&[sort(), without, slice(None, Some(2))]),
            [3, 1, 2, 1]
        );
    }

    #[test]
    fn of_rows_alike_one_is_wanted() {
        let distinct = |value| Step::Project(vec![(Slot::FIRST, value)], Repeats::Dropped);
        assert_eq!(wanted(&[distinct(HELD)]), [3, 1, 2]);
        let another = Expr::Constant(Value::Null);
        assert_eq!(wanted(&[distinct(another)]), [3, 1, 2, 1]);
    }

    #[test]
    fn rows_alike_are_folded_as_one_with_their_number() {
        let [held, times] = [Slot::FIRST, Slot::FIRST.next()];
        let fold = Step::Fold {
            by: Vec::new(),
            sets: None,
            folds: Vec::new(),
            times,
        };
        let row = |value| Row::of([(held, Value::Int64(value))]);
        let counted = |rows: Vec<Row>| Wanted::by(std::slice::from_ref(&fold)).of(rows);
        let many = |value, number| row(value).with([(times, Value::Uint64(number))]);
        let once = counted(vec![row(3), row(1), row(3)]);
        assert_eq!(once, [many(3, 2), many(1, 1)]);
        let twice = counted(once.into_iter().chain([row(1), many(3, 5)]).collect());
        assert_eq!(twice, [many(3, 7), many(1, 2)]);
    }

    #[test]
    fn rows_left_out_make_room_for_others() {
        let row = |value| Row::of([(Slot::FIRST, Value::Int64(value))]);
        let distinct = [Step::Project(vec![(Slot::FIRST, HELD)], Repeats::Dropped)];
        let mut kept = Kept::new(Wanted::by(&distinct), Gathered::of(Room::default().keep()));
        for value in [1, 2, 1] {
            kept.add(vec![row(value); MOST]).unwrap();
        }
        assert_eq!(kept.finish(), [row(1), row(2)]);
        let mut all = Kept::new(Wanted::All, Gathered::of(Room::default().keep()));
        all.add(vec![row(1); MOST]).unwrap();
        let more = all.add(vec![row(1)]);
        assert!(matches!(more, Err(Excess::TooMany)));
    }

    #[test]
    fn a_row_is_looked_at_again_only_past_many_new_ones() {
        let row = |value| Row::of([(Slot::FIRST, Value::Int64(value))]);
        let distinct = [Step::Project(vec![(Slot::FIRST, HELD)], Repeats::Dropped)];
        let mut kept = Kept::new(Wanted::by(&distinct), Gathered::of(Room::default().keep()));
        let mut add = |rows: Vec<Row>| {
            kept.add(rows).unwrap();
            kept.rows.len()
        };
        assert_eq!(add((0..1000).map(row).collect()), 1000);
        assert_eq!(add(vec![row(1); 24]), 1024);
        assert_eq!(add(vec![row(1)]), 1000);
        assert_eq!(add(vec![row(1); 1000]), 2000);
        assert_eq!(add(vec![row(1)]), 1000);
    }

    #[test]
    fn rows_are_enough_only_when_any_will_do() {
        let steps = [slice(None, Some(2))];
        let any = Wanted::by(&steps);
        assert_eq!(
            [1, 2, 3].map(|rows| any.is_met_by(rows)),
            [false, true, true]
        );
        assert_eq!(any.at_once().get(), 1024);
        assert_eq!(Wanted::Any(5000).at_once().get(), 5000);
        assert_eq!(Wanted::All.at_once(), NonZeroUsize::MAX);
        let first = [sort(), slice(None, Some(2))];
        assert!(!Wanted::by(&first).is_met_by(3));
    }
}
