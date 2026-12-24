//! Changing the graph, as far as the query that does so can see.
//!
//! A step works out all of what it changes from the graph before it, for
//! every row, and only then changes anything, so the order of the rows
//! does not matter.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{Ends, GlobalVertexId};

use super::Broken;
use super::eval::Sight;
use super::facts::Facts;
use super::fault::Fault;
use super::graph::Graph;
use super::known::Known;
use crate::plan::change::{Change, Leaving, Rewrite};
use crate::plan::expr::{Expr, Labels};
use crate::plan::{Along, Slot, Taken};
use crate::row::Row;
use crate::row::element::{Edge, Element};

/// What properties are to be: the bytes of a value, or nothing.
type Assigned = BTreeMap<PropertyId, Option<Vec<u8>>>;

/// What is to be written of one vertex, by all rows together.
#[derive(Debug, Default)]
struct Rewriting {
    /// All of its properties, if they are written as a whole.
    whole: Option<Assigned>,
    /// Some of them.
    properties: Assigned,
    given: BTreeSet<NodeLabel>,
    taken: BTreeSet<NodeLabel>,
}

/// What a vertex is to be, where that is written.
#[derive(Debug)]
struct Outcome {
    vertex: GlobalVertexId,
    labels: Option<Vec<NodeLabel>>,
    record: Option<Record>,
}

/// What `rows` come to after `change` of the graph `known`.
pub(super) async fn change<G: Graph>(
    known: &mut Known<'_, G>,
    change: &Change,
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    match change {
        Change::Node {
            slot,
            labels,
            properties,
        } => add_nodes(known, *slot, (labels, properties), rows).await,
        Change::Edge {
            slot,
            from,
            label,
            to,
        } => Ok(add_edges(
            known.facts_mut(),
            *slot,
            (*from, *label, *to),
            rows,
        )?),
        Change::Rewrite(all) => {
            let outcomes = known.settle(|sight| outcomes(sight, all, &rows)).await?;
            for outcome in outcomes {
                outcome.write(known.facts_mut());
            }
            Ok(rows)
        }
        Change::Delete(all) => {
            let doomed = Doomed::of(known.facts(), all, &rows)?;
            doomed.delete(known).await?;
            Ok(rows)
        }
    }
}

/// A new vertex in `slot` of each of `rows`, of these labels and properties.
async fn add_nodes<G: Graph>(
    known: &mut Known<'_, G>,
    slot: Slot,
    (labels, properties): (&[NodeLabel], &[(PropertyId, Expr)]),
    mut rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let labels: BTreeSet<_> = labels.iter().copied().collect();
    let records = known
        .settle(|sight| {
            let record = |row| recorded(assigned(sight, properties, row)?);
            rows.iter().map(record).collect::<Result<Vec<_>, _>>()
        })
        .await?;
    for (row, record) in rows.iter_mut().zip(records) {
        let labels = labels.iter().copied().collect();
        let vertex = known.facts_mut().add_vertex(labels, record);
        let vertex = vertex.ok_or(Broken::TooMany)?;
        row.put(slot, Element::Node(vertex).into_value());
    }
    Ok(rows)
}

/// A new edge in `slot` of each of `rows`, between the vertices it has in
/// two places.
fn add_edges(
    facts: &mut Facts,
    slot: Slot,
    (from, label, to): (Slot, EdgeLabel, Slot),
    mut rows: Vec<Row>,
) -> Result<Vec<Row>, Fault> {
    for row in &mut rows {
        let end = |place| {
            let vertex = Element::node(row.get(place)).ok_or(Fault::NoEnd)?;
            facts.is_there(vertex).map(|()| vertex)
        };
        let ends = Ends::new(end(from)?, label, end(to)?);
        let edge = facts.add_edge(ends);
        row.put(slot, Element::Edge(edge).into_value());
    }
    Ok(rows)
}

/// What a step deletes: nothing that is gone already.
#[derive(Debug, Default)]
struct Doomed {
    /// Vertices that take their edges with them.
    detached: BTreeSet<GlobalVertexId>,
    /// Vertices that may have no edges by then.
    bare: BTreeSet<GlobalVertexId>,
    edges: BTreeSet<Edge>,
}

impl Doomed {
    /// What `rows` have in the places of `all`.
    fn of(facts: &Facts, all: &[(Slot, Leaving)], rows: &[Row]) -> Result<Self, Fault> {
        let mut doomed = Self::default();
        for (slot, leaving) in all {
            for row in rows {
                doomed.add(row.get(*slot), *leaving)?;
            }
        }
        let is_there = |vertex: &GlobalVertexId| facts.is_there(*vertex).is_ok();
        doomed.detached.retain(is_there);
        doomed.bare.retain(is_there);
        Ok(doomed)
    }

    fn add(&mut self, value: &Value, leaving: Leaving) -> Result<(), Fault> {
        let _new = match (value, Element::of(value)) {
            (Value::Null, _) => return Ok(()),
            (_, Some(Element::Node(vertex))) => match leaving {
                Leaving::WithEdges => self.detached.insert(*vertex),
                Leaving::Bare => self.bare.insert(*vertex),
            },
            (_, Some(Element::Edge(edge))) => self.edges.insert(*edge),
            _ => return Err(Fault::NotDeleted),
        };
        Ok(())
    }

    /// Deletes it all, unless a vertex would leave an edge behind.
    async fn delete<G: Graph>(self, known: &mut Known<'_, G>) -> Result<(), Broken<G::Error>> {
        let Self {
            detached,
            bare,
            mut edges,
        } = self;
        let every = Taken::Fitting(Labels::Any);
        let vertices = detached.union(&bare).copied().collect();
        let (graph, facts) = known.parts();
        let beside = facts.edges(graph, &vertices, Along::Either, &every).await?;
        let of = |vertex| beside.get(vertex).into_iter().flatten().copied();
        edges.extend(detached.iter().flat_map(of));
        if !bare.iter().flat_map(of).all(|edge| edges.contains(&edge)) {
            return Err(Fault::HasEdges.into());
        }
        for edge in edges {
            known.facts_mut().remove_edge(edge);
        }
        for vertex in vertices {
            known.facts_mut().remove_vertex(vertex);
        }
        Ok(())
    }
}

impl Outcome {
    fn write(self, facts: &mut Facts) {
        if let Some(labels) = self.labels {
            facts.relabel(self.vertex, labels);
        }
        if let Some(record) = self.record {
            facts.rewrite(self.vertex, record);
        }
    }
}

/// What the vertices that `all` writes something of are to be, for `rows`.
fn outcomes(
    sight: &Sight<'_>,
    all: &[(Slot, Rewrite)],
    rows: &[Row],
) -> Result<Vec<Outcome>, Fault> {
    let mut written: BTreeMap<GlobalVertexId, Rewriting> = BTreeMap::new();
    for row in rows {
        for (slot, rewrite) in all {
            if let Some(vertex) = target(row.get(*slot), rewrite)? {
                let rewriting = written.entry(vertex).or_default();
                rewriting.add(sight, rewrite, row)?;
            }
        }
    }
    let written = written.into_iter();
    written
        .map(|(vertex, rewriting)| rewriting.outcome(sight, vertex))
        .collect()
}

/// The vertex that `rewrite` writes something of where `value` is what it
/// is written of; `None` for NULL, of which nothing is written.
fn target(value: &Value, rewrite: &Rewrite) -> Result<Option<GlobalVertexId>, Fault> {
    let is_label = matches!(rewrite, Rewrite::Label(_) | Rewrite::Unlabel(_));
    match (value, Element::of(value)) {
        (Value::Null, _) => Ok(None),
        (_, Some(Element::Node(vertex))) => Ok(Some(*vertex)),
        (_, Some(Element::Edge(_))) if is_label => Err(Fault::EdgeLabels),
        (_, Some(Element::Edge(_))) => Err(Fault::EdgeProperties),
        _ if is_label => Err(Fault::NoLabels),
        _ => Err(Fault::NoProperties),
    }
}

impl Rewriting {
    /// Adds what `rewrite` writes for `row`.
    fn add(&mut self, sight: &Sight<'_>, rewrite: &Rewrite, row: &Row) -> Result<(), Fault> {
        match rewrite {
            Rewrite::Property(property, value) => {
                let value = kept(&sight.eval(value, row)?)?;
                assign(&mut self.properties, *property, value)?;
            }
            Rewrite::Properties(all) => {
                let whole = assigned(sight, all, row)?;
                if self.whole.get_or_insert_with(|| whole.clone()) != &whole {
                    return Err(Fault::Clash);
                }
            }
            Rewrite::Label(label) => {
                let _new = self.given.insert(*label);
            }
            Rewrite::Unlabel(label) => {
                let _new = self.taken.insert(*label);
            }
        }
        Ok(())
    }

    /// What `vertex` is to be.
    fn outcome(self, sight: &Sight<'_>, vertex: GlobalVertexId) -> Result<Outcome, Fault> {
        let is_labeled = !(self.given.is_empty() && self.taken.is_empty());
        let labels = is_labeled.then(|| -> Result<Vec<_>, Fault> {
            let labels = sight.labels(vertex)?.iter().copied();
            let labels: BTreeSet<_> = labels.chain(self.given).collect();
            Ok(labels.difference(&self.taken).copied().collect())
        });
        let is_kept = self.whole.is_some() || !self.properties.is_empty();
        let record = is_kept.then(|| -> Result<_, Fault> {
            // What it kept is wanted even if none of it stays: a change says
            // what it changes from.
            let before = sight.properties(vertex)?;
            let before = before.map(|(id, value)| (id, Some(value.to_vec())));
            let before: Assigned = before.collect();
            let Some(mut whole) = self.whole else {
                return recorded(before.into_iter().chain(self.properties).collect());
            };
            for (property, value) in self.properties {
                assign(&mut whole, property, value)?;
            }
            recorded(whole)
        });
        Ok(Outcome {
            vertex,
            labels: labels.transpose()?,
            record: record.transpose()?,
        })
    }
}

/// What `properties` are for `row`.
fn assigned(
    sight: &Sight<'_>,
    properties: &[(PropertyId, Expr)],
    row: &Row,
) -> Result<Assigned, Fault> {
    let mut all = Assigned::new();
    for (property, value) in properties {
        assign(&mut all, *property, kept(&sight.eval(value, row)?)?)?;
    }
    Ok(all)
}

/// Has `property` be `value`, unless it is to be something else already.
fn assign(all: &mut Assigned, property: PropertyId, value: Option<Vec<u8>>) -> Result<(), Fault> {
    match all.entry(property) {
        Entry::Occupied(held) if *held.get() != value => return Err(Fault::Clash),
        Entry::Occupied(_) => {}
        Entry::Vacant(free) => {
            let _held = free.insert(value);
        }
    }
    Ok(())
}

/// The bytes that keep `value`; none for NULL, which is kept nowhere.
fn kept(value: &Value) -> Result<Option<Vec<u8>>, Fault> {
    if *value == Value::Null {
        return Ok(None);
    }
    if holds_graph(value) {
        return Err(Fault::NotKept);
    }
    let bytes = value.to_binary_bytes().map_err(|_| Fault::NotKept)?;
    Ok(Some(bytes))
}

/// Whether a part of the graph is in `value`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the other values hold no more values"
)]
fn holds_graph(value: &Value) -> bool {
    match value {
        Value::List(entries) => entries.iter().any(holds_graph),
        Value::Record(fields) => fields.iter().any(|(_, field)| holds_graph(field)),
        other => Element::of(other).is_some(),
    }
}

/// The record that keeps `all`.
fn recorded(all: Assigned) -> Result<Record, Fault> {
    let kept = all.into_iter();
    let kept = kept.filter_map(|(property, value)| Some((property, value?)));
    Record::of(kept).map_err(|_| Fault::NotKept)
}
