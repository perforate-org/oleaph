//! What expressions are for the rows of a batch: what they have to know of the
//! graph is read for all rows together, and then they are made row by row.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use oleaph_data::PropertyId;

use super::Once;
use super::column::{Batch, Column};
use super::nodes::Nodes;
use crate::plan::Slot;
use crate::plan::early::reads;
use crate::plan::expr::{Expr, Labels};
use crate::row::{Held, Row};
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::fault::Fault;
use crate::run::graph::Graph;
use crate::run::{Broken, Run};

/// What was `made`, or nothing when it is for whoever takes rows one by one to
/// say why not. Only a graph that is not read stops both.
pub(super) fn or_apart<T, E>(made: Result<T, Broken<E>>) -> Result<Option<T>, E> {
    match made {
        Ok(made) => Ok(Some(made)),
        Err(Broken::Unread(error)) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Expressions, of which what they read of the graph lies in places of the
/// batch beside them.
pub(super) struct Told {
    batch: Batch,
    exprs: Vec<Expr>,
}

/// What of the graph expressions want to be read, by the place that it is of.
struct Wants {
    properties: BTreeMap<Slot, BTreeMap<PropertyId, Slot>>,
    labels: Vec<(Slot, Labels, Slot)>,
    /// The places that are nothing of the rows, but of part of an expression.
    inner: BTreeSet<Slot>,
    /// The next place that is free.
    free: Slot,
}

impl Wants {
    /// Has `expr`, for the rows of `batch`, read a place of its own where it
    /// reads the graph.
    fn take(&mut self, expr: &mut Expr, batch: &Batch) {
        if let Some(there) = self.place(expr, batch) {
            *expr = Expr::Bound(there);
            return;
        }
        for child in expr.children() {
            self.take(child, batch);
        }
    }

    /// The place for what `expr` reads of the graph, if it is just that.
    fn place(&mut self, expr: &Expr, batch: &Batch) -> Option<Slot> {
        let (Expr::Property(of, _) | Expr::Labeled(of, _)) = expr else {
            return None;
        };
        let Expr::Bound(of) = **of else {
            return None;
        };
        if self.inner.contains(&of) {
            return None;
        }
        let column = batch.column(of)?;
        match (expr, &**column) {
            (Expr::Property(_, property), Column::Nodes(_) | Column::Edges(_)) => {
                let number = property.number?;
                let next = self.free;
                let there = self.properties.entry(of).or_default();
                let there = *there.entry(number).or_insert(next);
                if there == next {
                    self.free = next.next();
                }
                Some(there)
            }
            (Expr::Labeled(_, labels), Column::Nodes(_)) => {
                let next = self.free;
                self.labels.push((of, labels.clone(), next));
                self.free = next.next();
                Some(next)
            }
            _ => None,
        }
    }
}

/// The places that parts of `expr` name for parts of themselves.
fn inner(expr: &mut Expr, places: &mut BTreeSet<Slot>) {
    if let Expr::Let(slot, _) | Expr::Each(_, slot, _) = expr {
        let _new = places.insert(*slot);
    }
    for child in expr.children() {
        inner(child, places);
    }
}

impl Told {
    /// `exprs` for the rows of `batch`, with all that they read of the graph
    /// itself; `None` when part of it is not to be read so.
    pub(super) async fn of<G: Graph>(
        known: &mut Known<'_, G>,
        batch: &Batch,
        exprs: impl IntoIterator<Item = &Expr>,
    ) -> Result<Option<Self>, G::Error> {
        let mut exprs: Vec<_> = exprs.into_iter().cloned().collect();
        let mut inside = BTreeSet::new();
        let mut places: BTreeSet<_> = batch.filled().map(|(slot, _)| slot).collect();
        for expr in &mut exprs {
            inner(expr, &mut inside);
            reads(expr, &mut places);
        }
        let last = places.last().max(inside.last());
        let mut wants = Wants {
            properties: BTreeMap::new(),
            labels: Vec::new(),
            free: last.map_or(Slot::FIRST, |last| last.next()),
            inner: inside,
        };
        for expr in &mut exprs {
            wants.take(expr, batch);
        }
        let mut told = Self {
            batch: batch.clone(),
            exprs,
        };
        for (of, properties) in &wants.properties {
            let Some(column) = batch.column(*of) else {
                return Ok(None);
            };
            let numbers: Vec<_> = properties.keys().copied().collect();
            let values = match &**column {
                Column::Nodes(nodes) => of_nodes(known, nodes, &numbers).await,
                Column::Edges(edges) => {
                    let (graph, facts) = known.parts();
                    facts.of_edges(graph, edges, &numbers).await
                }
                Column::Counts(_) | Column::Beside(_) | Column::Mixed(_) => return Ok(None),
            };
            let Some(values) = or_apart(values)? else {
                return Ok(None);
            };
            for (slot, values) in properties.values().zip(values) {
                told.batch.put(*slot, Column::of(values));
            }
        }
        for (of, labels, slot) in &wants.labels {
            let Some(are_so) = fits(known, batch, *of, labels).await? else {
                return Ok(None);
            };
            let are_so = are_so.into_iter();
            let are_so = are_so.map(|is_so| leaph_gql::Value::Bool(is_so).into());
            told.batch.put(*slot, Column::of(are_so.collect()));
        }
        Ok(Some(told))
    }

    /// What each of the expressions is for each of the rows, NULL for all where
    /// it is nothing; `None` when that is for whoever takes them one by one to
    /// say.
    pub(super) fn columns(&self, facts: &Facts) -> Option<Vec<Option<Arc<Column>>>> {
        let columns = self.exprs.iter().map(|expr| self.column(facts, expr));
        columns.collect()
    }

    fn column(&self, facts: &Facts, expr: &Expr) -> Option<Option<Arc<Column>>> {
        if let Expr::Bound(slot) = expr {
            return Some(self.batch.column(*slot).cloned());
        }
        let value = |sight: &Sight<'_>, row: &Row| sight.eval(expr, row).map(Held::from);
        let values = self.each(facts, expr, value)?;
        Some(Some(Arc::new(Column::of(values))))
    }

    /// Whether each of the rows is such that the first of the expressions is
    /// true.
    pub(super) fn holds(&self, facts: &Facts) -> Option<Vec<bool>> {
        let condition = self.exprs.first()?;
        self.each(facts, condition, |sight, row| {
            Ok(sight.holds(condition, row)? == Some(true))
        })
    }

    /// What `made` makes of each row, of which it reads what `expr` does.
    fn each<T>(
        &self,
        facts: &Facts,
        expr: &Expr,
        made: impl Fn(&Sight<'_>, &Row) -> Result<T, Fault>,
    ) -> Option<Vec<T>> {
        let places = places_of([expr]);
        let read: Vec<_> = self
            .batch
            .filled()
            .filter(|(slot, _)| places.contains(slot))
            .collect();
        let sight = Sight::new(facts);
        let mut row = Row::default();
        let mut all = Vec::with_capacity(self.batch.len());
        for place in 0..self.batch.len() {
            for (slot, column) in &read {
                row.put(*slot, column.held(place));
            }
            all.push(made(&sight, &row).ok()?);
        }
        sight.into_missing().is_empty().then_some(all)
    }
}

/// The places that `exprs` read.
pub(super) fn places_of<'e>(exprs: impl IntoIterator<Item = &'e Expr>) -> BTreeSet<Slot> {
    let mut places = BTreeSet::new();
    for expr in exprs {
        reads(&mut expr.clone(), &mut places);
    }
    places
}

/// What each of `nodes` has under each of `properties`.
async fn of_nodes<G: Graph>(
    known: &mut Known<'_, G>,
    nodes: &Nodes,
    properties: &[PropertyId],
) -> Result<Vec<Vec<Held>>, Broken<G::Error>> {
    let distinct = nodes.distinct();
    let (graph, facts) = known.parts_mut();
    let values = facts.of_vertices(graph, &distinct.vertices, properties);
    let values = values.await?.into_iter();
    Ok(values.map(|values| distinct.spread(values)).collect())
}

/// Whether the vertex that each row of `batch` has in the place `of` fits
/// `labels`; `None` when that is not to be told so.
pub(super) async fn fits<G: Graph>(
    known: &Known<'_, G>,
    batch: &Batch,
    of: Slot,
    labels: &Labels,
) -> Result<Option<Vec<bool>>, G::Error> {
    let Some(Column::Nodes(nodes)) = batch.column(of).map(|column| &**column) else {
        return Ok(None);
    };
    let Labels::Is(label, _) = labels else {
        return Ok(None);
    };
    let Some(label) = label else {
        return Ok(Some(vec![false; batch.len()]));
    };
    let distinct = nodes.distinct();
    let (graph, _) = known.parts();
    let carry = graph.labeled(&distinct.vertices, *label).await?;
    Ok(carry.map(|carry| distinct.spread(carry)))
}

impl<G: Graph> Run<'_, G> {
    /// What each of `exprs` is for the rows of `batch`, as
    /// [`Told::columns`] says.
    pub(super) async fn columns(
        &mut self,
        batch: &Batch,
        exprs: impl IntoIterator<Item = &Expr>,
    ) -> Result<Option<Vec<Option<Arc<Column>>>>, G::Error> {
        let exprs: Vec<_> = exprs.into_iter().collect();
        let mut columns = vec![None; exprs.len()];
        // By what they are of: what is of one vertex is worked out once for
        // each that there is.
        let mut apart: Vec<(Option<&Arc<Column>>, Vec<usize>)> = Vec::new();
        for (nth, (expr, column)) in exprs.iter().zip(&mut columns).enumerate() {
            if let Expr::Bound(slot) = expr {
                *column = batch.column(*slot).cloned();
                continue;
            }
            let base = batch.base(&places_of([*expr]));
            let is_same = |(other, _): &&mut (Option<&Arc<Column>>, _)| match (*other, base) {
                (Some(one), Some(other)) => Arc::ptr_eq(one, other),
                (None, None) => true,
                _ => false,
            };
            if let Some((_, alike)) = apart.iter_mut().find(is_same) {
                alike.push(nth);
            } else {
                apart.push((base, vec![nth]));
            }
        }
        for (base, alike) in apart {
            let once = base.and_then(|base| Once::of(batch, base));
            let few = once.as_ref().map_or(batch, |once| &once.rows);
            let asked = alike.iter().filter_map(|nth| exprs.get(*nth).copied());
            let told = Told::of(&mut self.known, few, asked).await?;
            let Some(made) = told.and_then(|told| told.columns(self.known.facts())) else {
                return Ok(None);
            };
            for (nth, made) in alike.into_iter().zip(made) {
                let made = made.map(|made| match &once {
                    Some(once) => once.beside(made),
                    None => made,
                });
                if let Some(column) = columns.get_mut(nth) {
                    *column = made;
                }
            }
        }
        Ok(Some(columns))
    }
}
