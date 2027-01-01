//! Making one vertex of several.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;
use oleaph_data::Record;
use oleaph_graph::{EdgeValue, Ends, GlobalVertexId};

use super::reckon::Reckoner;
use super::{Doomed, Outcome, Rewriting, Triggers, of_edge, recorded};
use crate::plan::expr::Labels;
use crate::plan::{Along, Slot, Taken};
use crate::row::Row;
use crate::row::element::{Edge, Element, Owner};
use crate::run::Broken;
use crate::run::eval::Sight;
use crate::run::eval::known::Known;
use crate::run::facts::Facts;
use crate::run::facts::deeds::Deed;
use crate::run::fault::Fault;
use crate::run::graph::Graph;

/// Has the first vertex of each of `pairs` be the second one too, which is
/// gone then: its edges are the first one's, and so are its labels, and those
/// of its properties that the first one lacks, also those that only a program
/// knows of.
///
/// Pairs that share a vertex make one of all that they have between them. An
/// edge between two of them would lead from the one that is left to itself: it
/// goes with them.
pub(super) async fn join<G: Graph>(
    known: &mut Known<'_, G>,
    pairs: impl Iterator<Item = [GlobalVertexId; 2]>,
) -> Result<(), Broken<G::Error>> {
    let into = into(known.facts(), pairs)?;
    if into.is_empty() {
        return Ok(());
    }
    let gone: BTreeSet<_> = into.keys().copied().collect();
    let (graph, facts) = known.parts();
    let every = Taken::Fitting(Labels::Any);
    let beside = facts.edges(graph, &gone, Along::Either, &every).await?;
    let (edges, _lease) = beside.all();
    let edges: BTreeSet<_> = edges.collect();
    let values = facts.values(graph, &edges).await?;
    let moved = Moved::of(&edges, &into, &values);
    known.hand_down(&into).await?;
    let (outcomes, records) = known
        .settle(|sight| Ok((outcomes(sight, &into)?, moved.records(sight)?)))
        .await?;
    let mut noted = Vec::new();
    for mut outcome in outcomes {
        noted.extend(outcome.asked.take().map(|asked| (outcome.owner, asked)));
        outcome.write(known.facts_mut());
    }
    known.facts_mut().note(|| Deed::Rewrite(noted));
    moved.add(known.facts_mut(), records);
    let doomed = Doomed::these(gone, edges);
    done(&doomed.delete(known, Triggers::Fire).await?)
}

/// Moves the edge in place `edge` of each of `rows` as [`join`] does, and
/// nothing else yet: for vertices with more edges than can be moved at once.
pub(super) async fn carry<G: Graph>(
    known: &mut Known<'_, G>,
    places: [Slot; 2],
    edge: Slot,
    rows: &[Row],
) -> Result<(), Broken<G::Error>> {
    let into = into(
        known.facts(),
        pairs(known.facts(), places, rows)?.into_iter(),
    )?;
    let mut edges = BTreeSet::new();
    for row in rows {
        let Some(Element::Edge(edge)) = Element::of(&row.held(edge).value()).cloned() else {
            return Err(Fault::NotJoined.into());
        };
        known.facts().is_linked(edge)?;
        if [edge.from(), edge.to()]
            .iter()
            .any(|end| into.contains_key(end))
        {
            let _new = edges.insert(edge);
        }
    }
    let (graph, facts) = known.parts();
    let values = facts.values(graph, &edges).await?;
    let moved = Moved::of(&edges, &into, &values);
    let records = known.settle(|sight| moved.records(sight)).await?;
    moved.add(known.facts_mut(), records);
    let doomed = Doomed::these(BTreeSet::new(), edges);
    done(&doomed.delete(known, Triggers::Fire).await?)
}

/// Nothing, unless something was `left` that was to go.
fn done<E>(left: &BTreeSet<Owner>) -> Result<(), Broken<E>> {
    if left.is_empty() {
        Ok(())
    } else {
        Err(Fault::NotJoined.into())
    }
}

/// Edges with the ends that they are to have, and what they carry for the
/// program that numbered their label.
struct Moved(Vec<(Edge, Ends, Option<EdgeValue>)>);

impl Moved {
    /// `edges`, when each vertex goes `into` the one beside it, but for those
    /// that this leaves nothing between.
    fn of(
        edges: &BTreeSet<Edge>,
        into: &BTreeMap<GlobalVertexId, GlobalVertexId>,
        values: &BTreeMap<Edge, EdgeValue>,
    ) -> Self {
        let end = |vertex| into.get(&vertex).copied().unwrap_or(vertex);
        let moved = edges.iter().filter_map(|edge| {
            let (from, to) = (end(edge.from()), end(edge.to()));
            // One that led from a vertex to itself does so still.
            let is_between = from == to && edge.from() != edge.to();
            let ends = Ends::new(from, edge.label(), to);
            (!is_between).then(|| (*edge, ends, values.get(edge).copied()))
        });
        Self(moved.collect())
    }

    /// What each has, for the one in its place to have.
    fn records(&self, sight: &Sight<'_>) -> Result<Vec<Record>, Fault> {
        let records = self.0.iter().map(|(edge, ..)| {
            let held = sight.properties(Owner::Edge(*edge))?;
            let held = held.map(|(property, value)| (property, Some(value.to_vec())));
            of_edge(edge.label(), recorded(held.collect())?)
        });
        records.collect()
    }

    /// Adds one in the place of each, with the one of `records` beside it.
    fn add(&self, facts: &mut Facts, records: Vec<Record>) {
        for ((_, ends, value), record) in self.0.iter().zip(records) {
            let to_note = facts.noted(|| record.clone());
            let edge = facts.add_edge(*ends, record, *value);
            if let Some(noted) = to_note {
                facts.note(|| Deed::Edge {
                    edge,
                    record: noted,
                    presets: BTreeSet::new(),
                    value: *value,
                });
            }
        }
    }
}

/// Each vertex that goes, with the one that it goes into. In each group of
/// those that `pairs` tell of together, that is the one that none has go.
fn into(
    facts: &Facts,
    pairs: impl Iterator<Item = [GlobalVertexId; 2]>,
) -> Result<BTreeMap<GlobalVertexId, GlobalVertexId>, Fault> {
    let mut beside: BTreeMap<GlobalVertexId, BTreeSet<GlobalVertexId>> = BTreeMap::new();
    let mut leaving = BTreeSet::new();
    for [keep, other] in pairs {
        facts.is_there(keep)?;
        facts.is_there(other)?;
        if keep != other {
            let _is_new = beside.entry(keep).or_default().insert(other);
            let _was_new = beside.entry(other).or_default().insert(keep);
            let _is_first = leaving.insert(other);
        }
    }
    let mut into = BTreeMap::new();
    for keep in beside.keys().filter(|vertex| !leaving.contains(vertex)) {
        for other in group(&beside, *keep) {
            if into.insert(other, *keep).is_some() {
                return Err(Fault::ManyKept);
            }
        }
    }
    // Those of a group of which none is kept were not come to.
    if into.len() < leaving.len() {
        return Err(Fault::NoneKept);
    }
    Ok(into)
}

/// All that one comes to from `keep` by what is `beside` each, but for `keep`.
fn group(
    beside: &BTreeMap<GlobalVertexId, BTreeSet<GlobalVertexId>>,
    keep: GlobalVertexId,
) -> BTreeSet<GlobalVertexId> {
    let mut group = BTreeSet::from([keep]);
    let mut ahead = vec![keep];
    while let Some(next) = ahead.pop() {
        let others = beside.get(&next).into_iter().flatten();
        ahead.extend(others.copied().filter(|other| group.insert(*other)));
    }
    let _kept = group.remove(&keep);
    group
}

/// The vertices that each of `rows` has in `places`, but for one with a NULL.
pub(super) fn pairs(
    facts: &Facts,
    [keep, other]: [Slot; 2],
    rows: &[Row],
) -> Result<Vec<[GlobalVertexId; 2]>, Fault> {
    let pairs = rows.iter().map(|row| {
        let keep = vertex(facts, row, keep)?;
        let other = vertex(facts, row, other)?;
        Ok(keep.zip(other).map(<[_; 2]>::from))
    });
    pairs.filter_map(Result::transpose).collect()
}

/// The vertex that `row` has in `place`; `None` for NULL.
fn vertex(facts: &Facts, row: &Row, place: Slot) -> Result<Option<GlobalVertexId>, Fault> {
    let value = row.held(place).value();
    match (&*value, Element::of(&value)) {
        (Value::Null, _) => Ok(None),
        (_, Some(Element::Node(vertex))) => facts.is_there(*vertex).map(|()| Some(*vertex)),
        _ => Err(Fault::NotJoined),
    }
}

/// What each vertex that others go `into` is to be.
fn outcomes(
    sight: &Sight<'_>,
    into: &BTreeMap<GlobalVertexId, GlobalVertexId>,
) -> Result<Vec<Outcome>, Fault> {
    let mut all: BTreeMap<GlobalVertexId, Vec<GlobalVertexId>> = BTreeMap::new();
    for (other, keep) in into {
        all.entry(*keep).or_default().push(*other);
    }
    let reckoner = Reckoner::default();
    let outcomes = all.iter().map(|(keep, others)| {
        let rewriting = Rewriting::inheriting(sight, *keep, others)?;
        let outcome = rewriting.outcome((sight, &reckoner), Owner::Node(*keep))?;
        outcome.ok_or(Fault::NotJoined)
    });
    outcomes.collect()
}
