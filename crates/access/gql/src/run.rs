//! Carrying out a plan: its rows go through its steps, all of them through
//! one before any goes through the next.
//!
//! The caller reads the graph itself, a read or more for each hop.
//! It is the plainest way to a right answer, and so what a faster one is
//! held against.

mod branch;
pub(crate) mod eval;
mod facts;
pub(crate) mod fault;
mod function;
mod group;
mod walk;

use std::collections::BTreeSet;

use futures_util::future::BoxFuture;
use leaph_gql::Value;

use self::branch::Marked;
use self::eval::Sight;
use self::facts::Facts;
use self::fault::Fault;
use crate::element::Element;
use crate::graph::Graph;
use crate::plan::expr::{Expr, Order};
use crate::plan::{Branch, Listed, Repeats, Slot, Step, Unmatched};
use crate::run::group::Groups;

/// The most rows a query may have at once.
const MOST_ROWS: usize = 1 << 20;

/// Why a query could not be carried out.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Broken<E> {
    /// Why the graph could not be read.
    #[error(transparent)]
    Unread(E),
    /// Why the graph read nothing of a vertex.
    #[error("the graph refused: {0}")]
    Graph(#[from] oleaph_graph::Refusal),
    /// What something was computed of does not have it.
    #[error(transparent)]
    Fault(#[from] Fault),
    /// What a node keeps beside it is no record.
    #[error("a record does not decode: {0}")]
    Record(#[from] oleaph_data::Malformed),
    /// It came to more rows than one query may hold.
    #[error("more than {MOST_ROWS} rows at once")]
    TooMany,
    /// What it read is still not known, so it would read it for good.
    #[error("what was read of the graph was lost")]
    Lost,
}

/// What each variable is in one row, by its place; NULL where it is
/// nothing yet.
#[derive(Debug, Clone, Default)]
pub(crate) struct Row(Vec<Value>);

impl Row {
    /// A row of `values` and nothing else.
    fn of(values: impl IntoIterator<Item = (Slot, Value)>) -> Self {
        let mut row = Self::default();
        for (slot, value) in values {
            row.put(slot, value);
        }
        row
    }

    /// What `slot` holds.
    pub(crate) fn get(&self, slot: Slot) -> &Value {
        self.0.get(slot.get()).unwrap_or(&Value::Null)
    }

    /// Puts `value` in `slot`.
    fn put(&mut self, slot: Slot, value: Value) {
        let length = self.0.len().max(slot.next().get());
        // There are many rows, and few of them grow again.
        self.0.reserve_exact(length.saturating_sub(self.0.len()));
        self.0.resize(length, Value::Null);
        if let Some(held) = self.0.get_mut(slot.get()) {
            *held = value;
        }
    }

    /// The row and `value` in `slot`.
    fn with(&self, slot: Slot, value: Value) -> Self {
        let mut row = self.clone();
        row.put(slot, value);
        row
    }

    /// The row and what `other` holds in `slots`.
    fn filled(&self, slots: &[Slot], other: &Self) -> Self {
        let mut row = self.clone();
        for slot in slots {
            row.put(*slot, other.get(*slot).clone());
        }
        row
    }
}

/// `rows`, or what is to become them, unless they are too many.
fn within_bounds<T, E>(rows: Vec<T>) -> Result<Vec<T>, Broken<E>> {
    if rows.len() > MOST_ROWS {
        Err(Broken::TooMany)
    } else {
        Ok(rows)
    }
}

/// One query as it runs: the graph as of its moment, and what it has read
/// of it.
#[derive(Debug)]
pub(crate) struct Run<'run, G> {
    graph: &'run G,
    facts: Facts,
}

impl<'run, G: Graph> Run<'run, G> {
    /// A query of `graph` that has read nothing.
    pub(crate) fn new(graph: &'run G) -> Self {
        Self {
            graph,
            facts: Facts::default(),
        }
    }

    /// What `rows` come to after `steps`.
    pub(crate) fn steps<'a>(
        &'a mut self,
        steps: &'a [Step],
        began: Vec<Row>,
    ) -> BoxFuture<'a, Result<Vec<Row>, Broken<G::Error>>> {
        Box::pin(async move {
            let mut rows = began.clone();
            for step in steps {
                rows = within_bounds(self.step(step, rows, &began).await?)?;
            }
            Ok(rows)
        })
    }

    /// What `rows` come to after `step`, one of several that began with
    /// the rows `began`.
    async fn step(
        &mut self,
        step: &Step,
        rows: Vec<Row>,
        began: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        match step {
            Step::Scan(slot, listed) => self.scan(*slot, *listed, &rows).await,
            Step::Hop(hop) => walk::hop(self.graph, hop, &rows).await,
            Step::Filter(conditions) => self.filter(conditions, rows).await,
            Step::Let(slot, value) => {
                let mut rows = rows;
                let values = self.each_value(value, &rows).await?;
                for (row, held) in rows.iter_mut().zip(values) {
                    row.put(*slot, held);
                }
                Ok(rows)
            }
            Step::Unnest {
                entry,
                list,
                number,
            } => {
                let lists = self.each_value(list, &rows).await?;
                unnest(*entry, *number, &rows, &lists)
            }
            Step::DistinctEdges(slots) => Ok(rows
                .into_iter()
                .filter(|row| is_trail(row, slots))
                .collect()),
            Step::Optional(branch) => Ok(self.branch(branch, &rows).await?.or_unmatched(rows)),
            Step::Pair { left, right, fills } => {
                let left = self.branch(left, &rows).await?;
                let right = self.branch(right, &rows).await?;
                left.pair(&right, fills)
            }
            Step::Each {
                steps,
                fills,
                unmatched,
            } => self.each(steps, fills, *unmatched, rows).await,
            Step::Fold { by, folds } => {
                self.settle(|sight| group::fold(sight, by, folds, &rows))
                    .await
            }
            Step::Project(columns, repeats) => self.project(columns, *repeats, &rows).await,
            Step::Sort(keys) => self.sort(keys, rows).await,
            Step::Slice { skip, most } => {
                let skip = self.number(skip.as_ref()).await?.unwrap_or(0);
                let most = self.number(most.as_ref()).await?.unwrap_or(usize::MAX);
                Ok(rows.into_iter().skip(skip).take(most).collect())
            }
            Step::Combine { how, with, columns } => {
                let others = self.steps(with, began.to_vec()).await?;
                let others = others.iter().map(|other| {
                    let columns = columns.iter();
                    Row::of(columns.map(|(here, there)| (*here, other.get(*there).clone())))
                });
                let slots: Vec<_> = columns.iter().map(|(here, _)| *here).collect();
                Ok(group::combine(*how, &slots, rows, others.collect()))
            }
        }
    }

    /// What `branch` finds for `rows`.
    async fn branch(&mut self, branch: &Branch, rows: &[Row]) -> Result<Marked, Broken<G::Error>> {
        let marked = branch::mark(branch.mark, rows);
        let found = self.steps(&branch.steps, marked).await?;
        Ok(Marked::new(branch.mark, found))
    }

    /// Each of `rows` and what `steps` finds for it alone, in `fills`.
    async fn each(
        &mut self,
        steps: &[Step],
        fills: &[Slot],
        unmatched: Unmatched,
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let mut out = Vec::new();
        for row in rows {
            let found = self.steps(steps, vec![row.clone()]).await?;
            if found.is_empty() && unmatched == Unmatched::Kept {
                out.push(row);
            } else {
                out.extend(found.iter().map(|other| row.filled(fills, other)));
            }
            out = within_bounds(out)?;
        }
        Ok(out)
    }

    /// What `work` makes of what is known, once all it looks at is: it is
    /// done again after each time that something had to be read for it.
    pub(crate) async fn settle<T: Send>(
        &mut self,
        work: impl Fn(&Sight<'_>) -> Result<T, Fault> + Send + Sync,
    ) -> Result<T, Broken<G::Error>> {
        let mut asked = BTreeSet::new();
        loop {
            let (done, missing) = {
                let sight = Sight::new(&self.facts);
                let done = work(&sight);
                (done, sight.into_missing())
            };
            if missing.is_empty() {
                return Ok(done?);
            }
            // What it made without them is nothing to go by, a fault too.
            drop(done);
            if asked.is_superset(&missing) {
                return Err(Broken::Lost);
            }
            asked.extend(missing.iter().copied());
            self.facts.read(self.graph, missing).await?;
        }
    }

    /// What `expr` is for each of `rows`.
    async fn each_value(
        &mut self,
        expr: &Expr,
        rows: &[Row],
    ) -> Result<Vec<Value>, Broken<G::Error>> {
        self.settle(|sight| rows.iter().map(|row| sight.eval(expr, row)).collect())
            .await
    }

    /// A row for each vertex `listed`, for each of `rows`.
    async fn scan(
        &self,
        slot: Slot,
        listed: Listed,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let label = match listed {
            Listed::Every => None,
            Listed::With(label) => Some(label),
            Listed::None => return Ok(Vec::new()),
        };
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let vertices = self.graph.vertices(label).await.map_err(Broken::Unread)?;
        let mut found = Vec::new();
        for row in rows {
            let vertices = vertices.iter();
            found
                .extend(vertices.map(|vertex| row.with(slot, Element::Node(*vertex).into_value())));
            found = within_bounds(found)?;
        }
        Ok(found)
    }

    /// Those of `rows` for which each of `conditions` is true.
    async fn filter(
        &mut self,
        conditions: &[Expr],
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let kept = self
            .settle(|sight| {
                rows.iter()
                    .map(|row| sight.all(conditions, row))
                    .collect::<Result<Vec<_>, _>>()
            })
            .await?;
        let rows = rows.into_iter().zip(kept);
        Ok(rows
            .filter_map(|(row, is_kept)| is_kept.then_some(row))
            .collect())
    }

    /// Rows of `columns` alone, for `rows`.
    async fn project(
        &mut self,
        columns: &[(Slot, Expr)],
        repeats: Repeats,
        rows: &[Row],
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let projected = self
            .settle(|sight| {
                let project = |row: &Row| {
                    let columns = columns.iter();
                    let values = columns.map(|(slot, value)| Ok((*slot, sight.eval(value, row)?)));
                    Ok(Row::of(values.collect::<Result<Vec<_>, Fault>>()?))
                };
                rows.iter().map(project).collect::<Result<Vec<_>, Fault>>()
            })
            .await?;
        Ok(match repeats {
            Repeats::Kept => projected,
            Repeats::Dropped => {
                let slots: Vec<_> = columns.iter().map(|(slot, _)| *slot).collect();
                Groups::of(&slots, projected).firsts()
            }
        })
    }

    /// `rows` in the order of `keys`, those alike as they were.
    async fn sort(
        &mut self,
        keys: &[(Expr, Order)],
        rows: Vec<Row>,
    ) -> Result<Vec<Row>, Broken<G::Error>> {
        let values = self
            .settle(|sight| {
                let of = |row| keys.iter().map(|(key, _)| sight.eval(key, row)).collect();
                rows.iter().map(of).collect::<Result<Vec<Vec<_>>, _>>()
            })
            .await?;
        let orders: Vec<_> = keys.iter().map(|(_, order)| *order).collect();
        let sorted = leaph_gql_eval::sort_order::try_sort_by(
            values.into_iter().zip(rows).collect(),
            |(left, _), (right, _)| {
                leaph_gql_eval::sort_order::compare_sort_keys(left, right, &orders)
            },
        );
        let sorted = sorted.map_err(Fault::from)?;
        Ok(sorted.into_iter().map(|(_, row)| row).collect())
    }

    /// The number of rows that `expr` is, if it is there.
    async fn number(&mut self, expr: Option<&Expr>) -> Result<Option<usize>, Broken<G::Error>> {
        let Some(expr) = expr else {
            return Ok(None);
        };
        let nothing = Row::default();
        let value = self.settle(|sight| sight.eval(expr, &nothing)).await?;
        let number = value.as_i128().and_then(|rows| usize::try_from(rows).ok());
        Ok(Some(number.ok_or(Fault::NotACount)?))
    }
}

/// The entries of `value`, if it is a list.
const fn entries(value: &Value) -> Option<&[Value]> {
    if let Value::List(entries) = value {
        Some(entries.as_slice())
    } else {
        None
    }
}

/// A row for each entry of the list of each of `rows`.
fn unnest<E>(
    entry: Slot,
    number: Option<(Slot, i64)>,
    rows: &[Row],
    lists: &[Value],
) -> Result<Vec<Row>, Broken<E>> {
    let mut out = Vec::new();
    for (row, list) in rows.iter().zip(lists) {
        let entries = match entries(list) {
            Some(entries) => entries,
            None if *list == Value::Null => &[],
            None => return Err(Fault::NotAList.into()),
        };
        for (at, value) in (0_i64..).zip(entries) {
            let mut unnested = row.with(entry, value.clone());
            if let Some((slot, first)) = number {
                unnested.put(slot, Value::Int64(at.saturating_add(first)));
            }
            out.push(unnested);
        }
    }
    Ok(out)
}

/// Whether no edge comes twice among those that `row` has in `slots`.
fn is_trail(row: &Row, slots: &[Slot]) -> bool {
    let mut taken = BTreeSet::new();
    let edges = slots.iter().flat_map(|slot| {
        let held = row.get(*slot);
        entries(held).unwrap_or_else(|| std::slice::from_ref(held))
    });
    edges.filter_map(Element::of).all(|edge| taken.insert(edge))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::{Broken, MOST_ROWS, within_bounds};

    #[test]
    fn a_query_holds_so_many_rows_and_no_more() {
        let mut rows = within_bounds::<_, Infallible>(vec![(); MOST_ROWS]).unwrap();
        rows.push(());
        let bounded = within_bounds::<_, Infallible>(rows);
        assert!(matches!(bounded, Err(Broken::TooMany)));
    }
}
