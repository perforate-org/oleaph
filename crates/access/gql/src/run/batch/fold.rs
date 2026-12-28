//! What is made of each group of the rows of a batch.

use std::collections::HashSet;
use std::num::NonZeroU64;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::AggregateFunc;
use leaph_gql_eval::aggregate::{Accumulator, Operands};

use super::alike::{Alike, Likeness, Spread};
use super::column::{Batch, Column};
use super::values::{Told, places_of};
use super::{Once, Times, counted};
use crate::plan::expr::{Expr, Fold};
use crate::plan::{Repeats, Slot};
use crate::row::Held;
use crate::run::Run;
use crate::run::eval::function;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::group::accumulator;

/// What one row gives to a fold of one operand.
struct Given(Value);

impl Operands for Given {
    type Error = Fault;

    fn value(&self) -> Result<Value, Fault> {
        Ok(self.0.clone())
    }

    fn second(&self) -> Result<Value, Fault> {
        Ok(Value::Null)
    }

    fn sort_keys(&self) -> Result<Vec<Value>, Fault> {
        Ok(Vec::new())
    }
}

/// The rows of a fold, by their groups.
struct Grouped<'a> {
    alike: &'a Alike,
    times: &'a Times,
    /// Which count; `None` when all do.
    counts: Option<Vec<bool>>,
}

impl Grouped<'_> {
    fn is_counted(&self, row: usize) -> bool {
        let counts = self.counts.as_ref();
        counts.is_none_or(|counts| counts.get(row).copied().unwrap_or_default())
    }

    /// The rows that count, each with the place of its group.
    fn each(&self) -> impl Iterator<Item = (usize, usize)> {
        let groups = self.alike.groups.iter().enumerate();
        let groups = groups.filter(|(row, _)| self.is_counted(*row));
        groups.filter_map(|(row, group)| Some((row, usize::try_from(*group).ok()?)))
    }

    /// What `fold`, whose operand is in `column`, makes of each group, of
    /// which there are `groups`.
    fn folded(
        &self,
        fold: &Fold,
        column: Option<&Column>,
        groups: usize,
    ) -> Result<Vec<Value>, Fault> {
        let is_there = |row| column.is_some_and(|column| !column.is_null(row));
        match (fold.function, fold.repeats) {
            (AggregateFunc::CountStar, Repeats::Kept) => {
                numbers(counted(self.alike, self.times, groups, |row| {
                    self.is_counted(row)
                }))
            }
            (AggregateFunc::Count, Repeats::Kept) => {
                numbers(counted(self.alike, self.times, groups, |row| {
                    self.is_counted(row) && is_there(row)
                }))
            }
            (AggregateFunc::Count, Repeats::Dropped) if let Some(Column::Nodes(nodes)) = column => {
                if groups == 1 && self.counts.is_none() {
                    let there = Alike::nodes(nodes.each()).firsts.len();
                    return numbers(vec![u64::try_from(there).unwrap_or(u64::MAX)]);
                }
                let mut seen = HashSet::<_, Spread>::default();
                let mut counts = vec![0_u64; groups];
                for (row, group) in self.each() {
                    let is_new = nodes
                        .each()
                        .get(row)
                        .is_some_and(|node| seen.insert((group, *node)));
                    if let Some(count) = counts.get_mut(group).filter(|_| is_new) {
                        *count = count.saturating_add(1);
                    }
                }
                numbers(counts)
            }
            _ => self.accumulated(fold, column, groups),
        }
    }

    /// As [`Self::folded`], a row at a time.
    fn accumulated(
        &self,
        fold: &Fold,
        column: Option<&Column>,
        groups: usize,
    ) -> Result<Vec<Value>, Fault> {
        let none = (0..groups).map(|_| accumulator(fold));
        let mut folded: Vec<Accumulator> = none.collect::<Result<_, _>>()?;
        // Integers alike are as good as one so many times.
        let alike = column.filter(|_| self.counts.is_none());
        if let Some((alike, of)) = alike.and_then(|column| self.alike.with_integers(column)) {
            let times = counted(&alike, self.times, of.len(), |_| true);
            let rows = alike.firsts.iter().zip(&of).zip(times);
            for ((row, group), times) in rows {
                let row = usize::try_from(*row).unwrap_or(usize::MAX);
                let value = column.map_or(Held::NOTHING, |column| column.held(row));
                let group = usize::try_from(*group).ok();
                if let Some(folded) = group.and_then(|group| folded.get_mut(group)) {
                    let times = NonZeroU64::new(times).unwrap_or(NonZeroU64::MIN);
                    folded.update_times(&Given(value.into_value()), times)?;
                }
            }
            let values = folded.into_iter().map(Accumulator::finish);
            return Ok(values.collect::<Result<_, _>>()?);
        }
        for (row, group) in self.each() {
            let value = column.map_or(Held::NOTHING, |column| column.held(row));
            let value = value.into_value();
            function::known(std::slice::from_ref(&value))?;
            let times = NonZeroU64::new(self.times.at(row)).unwrap_or(NonZeroU64::MIN);
            if let Some(folded) = folded.get_mut(group) {
                folded.update_times(&Given(value), times)?;
            }
        }
        let values = folded.into_iter().map(Accumulator::finish);
        Ok(values.collect::<Result<_, _>>()?)
    }
}

/// `counts` as aggregates say them.
fn numbers(counts: Vec<u64>) -> Result<Vec<Value>, Fault> {
    let number = |count| {
        let count = i64::try_from(count).map_err(|_| Fault::NotACount)?;
        Ok(Value::Int64(count))
    };
    counts.into_iter().map(number).collect()
}

/// Whether `fold` makes of each row what one value of it says.
fn is_plain(fold: &Fold) -> bool {
    let holds = accumulator(fold).map(|folded| folded.holds_every_row());
    fold.order.is_empty() && fold.fraction.is_none() && matches!(holds, Ok(false))
}

/// As [`Run::fold`], of rows in one grouping.
pub(super) async fn fold<G: Graph>(
    run: &mut Run<'_, G>,
    (by, folds, times): (&[Expr], &[(Slot, Fold)], Slot),
    rows: &Batch,
) -> Result<Option<Batch>, G::Error> {
    // What is made of none is for whoever knows what they began with.
    if rows.len() == 0 || !folds.iter().all(|(_, fold)| is_plain(fold)) {
        return Ok(None);
    }
    let filters = folds.iter().filter_map(|(_, fold)| fold.filter.as_ref());
    let operands = folds.iter().filter_map(|(_, fold)| fold.value.as_ref());
    let read = places_of(by.iter().chain(operands.clone()).chain(filters.clone()));
    // To count vertices is as much as to tell them apart.
    let is_bare = |expr: &Expr| matches!(expr, Expr::Bound(_));
    let is_counting = by.is_empty() && operands.clone().chain(filters).all(is_bare);
    let once = (!is_counting).then(|| Once::reading(rows, &read)).flatten();
    let once = once.map(|once| once.counted(&Times::of(rows, times), (times, rows.len())));
    let rows = once.as_ref().unwrap_or(rows);
    let Some(keys) = run.columns(rows, by).await? else {
        return Ok(None);
    };
    let alike = Alike::of(&keys, rows.len(), Likeness::Equal);
    let Some(operands) = run.columns(rows, operands).await? else {
        return Ok(None);
    };
    let mut operands = operands.into_iter();
    let stood = Times::of(rows, times);
    let mut made = rows.at(&alike.firsts);
    made.set(times, None);
    for (slot, fold) in folds {
        let counts = if let Some(filter) = &fold.filter {
            let told = Told::of(&mut run.known, rows, [filter]).await?;
            let Some(counts) = told.and_then(|told| told.holds(run.known.facts())) else {
                return Ok(None);
            };
            Some(counts)
        } else {
            None
        };
        let grouped = Grouped {
            alike: &alike,
            times: &stood,
            counts,
        };
        let operand = fold.value.as_ref().and_then(|_| operands.next()).flatten();
        let Ok(values) = grouped.folded(fold, operand.as_deref(), alike.firsts.len()) else {
            return Ok(None);
        };
        let values = values.into_iter().map(Held::from).collect();
        made.set(*slot, Some(Arc::new(Column::of(values))));
    }
    Ok(Some(made))
}
