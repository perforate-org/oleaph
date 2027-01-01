//! Changing the graph, as far as the query that does so can see.
//!
//! A step works out all of what it changes from the graph before it, for
//! every row, and only then changes anything, so the order of the rows
//! does not matter.

pub(crate) mod adapt;
pub(crate) mod clear;
pub(super) mod conform;
pub(super) mod draw;
pub(crate) mod fill;
mod join;
mod meet;
pub(crate) mod outline;
pub(crate) mod reckon;
pub(crate) mod refer;
pub(crate) mod replay;
mod seek;
pub(crate) mod settled;
pub(crate) mod within;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::{try_join, try_join_all};
use lara_graph::{EdgeLabel, NodeLabel};
use leaph_gql::Value;
use leaph_gql::ast::PropertyMapWrite;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{Ends, GlobalVertexId};

use self::draw::minted;
use self::reckon::Reckoner;
use super::branch::filled;
use super::eval::Sight;
use super::eval::known::Known;
use super::facts::Facts;
use super::facts::deeds::{Asked, Deed};
use super::fault::Fault;
use super::graph::Graph;
use super::{Broken, group};
use crate::catalog::Catalog;
use crate::catalog::index::entry::Seen;
use crate::catalog::name::Name;
use crate::catalog::numbers::Form;
use crate::catalog::table::Orphan;
use crate::catalog::table::preset::Mint;
use crate::plan::change::{Apart, Change, Fresh, Leaving, Merge, Met, Rewrite};
use crate::plan::expr::{Expr, Labels};
use crate::plan::{Along, Slot, Taken};
use crate::row::Row;
use crate::row::element::{Edge, Element, Owner};
use crate::run::facts::gathered::is_within_bounds;

/// What properties are to be: the bytes of a value, or nothing.
type Assigned = BTreeMap<PropertyId, Option<Vec<u8>>>;

/// What is written, and the rows it is written for.
type Written<'a> = (&'a [(Slot, Rewrite)], &'a [Row]);

/// What is to be written of one vertex or edge, by all rows together.
#[derive(Debug, Default)]
struct Rewriting {
    /// All of its properties, if they are written as a whole.
    whole: Option<Assigned>,
    /// Some of them.
    properties: Assigned,
    /// Which of these are defaults.
    presets: BTreeSet<PropertyId>,
    /// What it has where it would have nothing.
    fill: Assigned,
    given: BTreeSet<NodeLabel>,
    taken: BTreeSet<NodeLabel>,
}

/// What a vertex or an edge is to be, where that is written.
#[derive(Debug)]
struct Outcome {
    owner: Owner,
    /// Of a vertex.
    labels: Option<Vec<NodeLabel>>,
    record: Option<Record>,
    /// What was asked for, if that is noted.
    asked: Option<Asked>,
}

/// What `rows` come to after `change` of the graph `known`.
pub(super) async fn change<G: Graph>(
    known: &mut Known<'_, G>,
    change: &Change,
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    match change {
        Change::Mint(all) => mint(known, all, rows).await,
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
            properties,
        } => add_edges(known, *slot, (*from, *label, *to), properties, rows).await,
        Change::Rewrite(all) => {
            rewrite(known, &[(all, &rows)]).await?;
            Ok(rows)
        }
        Change::Delete(all) => {
            let doomed = Doomed::of(known.facts(), all, &rows)?;
            doomed.delete(known).await?;
            Ok(rows)
        }
        Change::Close(path) => {
            let is_closed = rows
                .iter()
                .any(|row| *row.held(*path).value() != Value::Null);
            if is_closed {
                return Err(Fault::Cycle.into());
            }
            Ok(rows)
        }
        Change::Join(places, None) => {
            let pairs = join::pairs(known.facts(), *places, &rows)?;
            join::join(known, pairs.into_iter()).await?;
            Ok(rows)
        }
        Change::Join(places, Some(edge)) => {
            join::carry(known, *places, *edge, &rows).await?;
            Ok(rows)
        }
    }
}

/// `rows`, each with something of its own in each place of `all`, as beside
/// it.
async fn mint<G: Graph>(
    known: &Known<'_, G>,
    all: &[(Slot, Mint)],
    mut rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    if rows.is_empty() {
        return Ok(rows);
    }
    let mut places: BTreeMap<Mint, Vec<Slot>> = BTreeMap::new();
    for (slot, mint) in all {
        places.entry(*mint).or_default().push(*slot);
    }
    let (graph, _) = known.parts();
    let made = places.iter().map(|(mint, slots)| {
        let count = rows.len().saturating_mul(slots.len());
        let is_bounded = is_within_bounds(count);
        async move {
            if !is_bounded {
                return Err(Broken::TooMany);
            }
            minted(graph, *mint, count).await
        }
    });
    let made = try_join_all(made).await?;
    for (slots, values) in places.values().zip(made) {
        let mut values = values.into_iter();
        for row in &mut rows {
            for (slot, value) in slots.iter().zip(values.by_ref().take(slots.len())) {
                row.put(*slot, value);
            }
        }
    }
    Ok(rows)
}

/// What `matched`, the rows of matches of `merge`, and `unmatched`, those
/// without one, come to after it.
pub(super) async fn merge<G: Graph>(
    known: &mut Known<'_, G>,
    merge: &Merge,
    matched: Vec<Row>,
    unmatched: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let (ends, with) = match &merge.apart {
        Apart::Whole { ends, with } => (ends, with),
        Apart::Keys(keys, met) => {
            return upsert(known, merge, (keys, met), (matched, unmatched)).await;
        }
    };
    let keys = known
        .settle(|sight| {
            let keys = unmatched.iter().map(|row| key(sight, (ends, with), row));
            keys.collect()
        })
        .await?;
    let places = group::places(keys);
    let mut firsts = Vec::new();
    for (row, place) in unmatched.iter().zip(&places) {
        if *place == firsts.len() {
            firsts.push(row.clone());
        }
    }
    let mut slots = Vec::new();
    for (slot, new) in &merge.new {
        firsts = change(known, new, firsts).await?;
        slots.push(*slot);
    }
    let created = unmatched.iter().zip(places);
    let created = created.filter_map(|(row, place)| Some(filled(row, &slots, firsts.get(place)?)));
    let created: Vec<_> = created.collect();
    rewrite(
        known,
        &[(&merge.on_match, &matched), (&merge.on_create, &created)],
    )
    .await?;
    Ok(matched.into_iter().chain(created).collect())
}

/// The same where what is made has these `keys`, and `met` says what becomes of
/// the rows that share one.
async fn upsert<G: Graph>(
    known: &mut Known<'_, G>,
    merge: &Merge,
    (keys, met): (&[Vec<Expr>], &Met),
    (matched, unmatched): (Vec<Row>, Vec<Row>),
) -> Result<Vec<Row>, Broken<G::Error>> {
    let held = known
        .settle(|sight| {
            let part = |part: &Expr, row: &Row| Ok(sight.keeping(sight.eval(part, row)?)?);
            let one = |key: &Vec<Expr>, row| key.iter().map(|one| part(one, row)).collect();
            let held = |row| keys.iter().map(|key| one(key, row)).collect();
            unmatched.iter().map(held).collect::<Result<Vec<_>, _>>()
        })
        .await?;
    let unlike = group::unlike(held);
    let mut met_again = unlike.len() < unmatched.len();
    let mut created: Vec<_> = unlike
        .into_iter()
        .filter_map(|place| unmatched.get(place).cloned())
        .collect();
    let matched = match met {
        Met::Dropped => {
            met_again = false;
            Vec::new()
        }
        Met::Written(slot, conditions) => {
            let matched = known.filter(conditions, matched.into()).await?;
            let nodes = matched
                .iter()
                .map(|row| vec![vec![row.held(*slot).value().into_owned()]]);
            met_again |= group::unlike(nodes.collect()).len() < matched.len();
            matched
        }
    };
    if met_again {
        return Err(Fault::Twice.into());
    }
    for (_, new) in &merge.new {
        created = change(known, new, created).await?;
    }
    rewrite(known, &[(&merge.on_match, &matched)]).await?;
    Ok(matched.into_iter().chain(created).collect())
}

/// What tells what is made for `row`, between `ends` and `with` these
/// properties, from what is for others.
fn key(
    sight: &Sight<'_>,
    (ends, with): (&[Slot], &[Expr]),
    row: &Row,
) -> Result<Vec<Value>, Fault> {
    let ends = ends
        .iter()
        .map(|end| Ok(row.held(*end).value().into_owned()));
    let with = with.iter().map(|value| {
        let value = sight.eval(value, row)?;
        if value == Value::Null {
            Err(Fault::NoMatch)
        } else {
            Ok(sight.keeping(value)?)
        }
    });
    ends.chain(with).collect()
}

/// Writes what each of `all` writes for the rows beside it, all at once.
async fn rewrite<G: Graph>(
    known: &mut Known<'_, G>,
    all: &[Written<'_>],
) -> Result<(), Broken<G::Error>> {
    let mut noted = Vec::new();
    for mut outcome in known.settle(|sight| outcomes(sight, all)).await? {
        noted.extend(outcome.asked.take().map(|asked| (outcome.owner, asked)));
        outcome.write(known.facts_mut());
    }
    known.facts_mut().note(|| Deed::Rewrite(noted));
    Ok(())
}

/// The vertices that `row` holds, near which a new one of it is best.
fn beside(row: &Row) -> impl Iterator<Item = GlobalVertexId> {
    let elements = row.filled().flat_map(|(_, held)| held.elements());
    elements.filter_map(Element::vertex)
}

/// A new vertex in `slot` of each of `rows`, of these labels and properties.
async fn add_nodes<G: Graph>(
    known: &mut Known<'_, G>,
    slot: Slot,
    (labels, properties): (&[NodeLabel], &Fresh),
    mut rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let labels: BTreeSet<_> = labels.iter().copied().collect();
    let carried: Vec<_> = labels.into_iter().collect();
    let records = known
        .settle(|sight| {
            let reckoner = Reckoner::default();
            let made = |row| {
                let record = recorded(fresh(sight, properties, row)?)?;
                let typed = sight.facts().typed(None, Seen::Node(&carried, &record));
                let record = typed?.unwrap_or(record);
                let seen = Seen::Node(&carried, &record);
                let computed = sight.facts().computed(seen, &reckoner)?;
                Ok((record, computed))
            };
            rows.iter().map(made).collect::<Result<Vec<_>, _>>()
        })
        .await?;
    let presets = preset(properties);
    let facts = known.facts_mut();
    for (row, (record, computed)) in rows.iter_mut().zip(records) {
        let to_note = facts.noted(|| record.clone());
        let record = computed.unwrap_or(record);
        let vertex = facts.add_vertex(carried.clone(), record, beside(row));
        let vertex = vertex.ok_or(Broken::TooMany)?;
        if let Some(noted) = to_note {
            facts.note(|| Deed::Node {
                vertex,
                labels: carried.clone(),
                record: noted,
                presets: presets.clone(),
                near: beside(row).collect(),
            });
        }
        row.put(slot, Element::Node(vertex));
    }
    Ok(rows)
}

/// A new edge in `slot` of each of `rows`, between the vertices it has in
/// two places, of these properties.
async fn add_edges<G: Graph>(
    known: &mut Known<'_, G>,
    slot: Slot,
    (from, label, to): (Slot, EdgeLabel, Slot),
    properties: &Fresh,
    mut rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let records = known
        .settle(|sight| {
            let reckoner = Reckoner::default();
            let made = |row| {
                let record = recorded(fresh(sight, properties, row)?)?;
                let typed = sight.facts().typed(None, Seen::Edge(label, &record));
                let record = of_edge(label, typed?.unwrap_or(record))?;
                let seen = Seen::Edge(label, &record);
                let computed = sight.facts().computed(seen, &reckoner)?;
                let computed = computed.map(|whole| of_edge(label, whole));
                Ok((record, computed.transpose()?))
            };
            rows.iter().map(made).collect::<Result<Vec<_>, _>>()
        })
        .await?;
    let presets = preset(properties);
    let facts = known.facts_mut();
    for (row, (record, computed)) in rows.iter_mut().zip(records) {
        let end = |place| {
            let vertex = row.held(place).vertex().ok_or(Fault::NoEnd)?;
            facts.is_there(vertex).map(|()| vertex)
        };
        let ends = Ends::new(end(from)?, label, end(to)?);
        let to_note = facts.noted(|| record.clone());
        let edge = facts.add_edge(ends, computed.unwrap_or(record), None);
        if let Some(noted) = to_note {
            let presets = presets.clone();
            facts.note(|| Deed::Edge {
                edge,
                record: noted,
                presets,
                value: None,
            });
        }
        row.put(slot, Element::Edge(edge));
    }
    Ok(rows)
}

/// What a step deletes: nothing that is gone already.
#[derive(Debug, Default)]
pub(super) struct Doomed {
    /// Vertices that take their edges with them.
    detached: BTreeSet<GlobalVertexId>,
    /// Vertices that may have no edges by then.
    bare: BTreeSet<GlobalVertexId>,
    edges: BTreeSet<Edge>,
}

impl Doomed {
    /// `vertices` with all of their edges, and `edges`.
    pub(super) const fn these(vertices: BTreeSet<GlobalVertexId>, edges: BTreeSet<Edge>) -> Self {
        Self {
            detached: vertices,
            bare: BTreeSet::new(),
            edges,
        }
    }

    /// `vertices`, none of which may have an edge by then.
    pub(super) const fn bare(vertices: BTreeSet<GlobalVertexId>) -> Self {
        Self {
            detached: BTreeSet::new(),
            bare: vertices,
            edges: BTreeSet::new(),
        }
    }

    /// `edges` and `vertices`, which go with their other edges or have none, as
    /// `leaving` says.
    pub(super) const fn of_tables(
        vertices: BTreeSet<GlobalVertexId>,
        edges: BTreeSet<Edge>,
        leaving: Leaving,
    ) -> Self {
        match leaving {
            Leaving::WithEdges => Self::these(vertices, edges),
            Leaving::Bare => Self {
                detached: BTreeSet::new(),
                bare: vertices,
                edges,
            },
        }
    }

    /// What `rows` have in the places of `all`.
    fn of(facts: &Facts, all: &[(Slot, Leaving)], rows: &[Row]) -> Result<Self, Fault> {
        let mut doomed = Self::default();
        for (slot, leaving) in all {
            for row in rows {
                doomed.add(&row.held(*slot).value(), *leaving)?;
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
    pub(super) async fn delete<G: Graph>(
        self,
        known: &mut Known<'_, G>,
    ) -> Result<(), Broken<G::Error>> {
        let Self {
            detached,
            bare,
            mut edges,
        } = self;
        let every = Taken::Fitting(Labels::Any);
        let vertices: BTreeSet<_> = detached.union(&bare).copied().collect();
        let nodes = vertices.iter().copied().map(Owner::Node);
        let (graph, facts) = known.parts();
        let (beside, read) = try_join(
            facts.edges(graph, &vertices, Along::Either, &every),
            facts.look(graph, facts.unindexed(nodes)),
        )
        .await?;
        known.facts_mut().learn(read)?;
        let of = |vertex| beside.get(vertex).into_iter().flatten().copied();
        edges.extend(detached.iter().flat_map(of));
        let goes = |edge: &Edge| known.facts().orphans(edge.label()) == Orphan::Goes;
        edges.extend(bare.iter().flat_map(of).filter(goes));
        if !bare.iter().flat_map(of).all(|edge| edges.contains(&edge)) {
            return Err(Fault::HasEdges.into());
        }
        know(known, edges.iter().copied().map(Owner::Edge)).await?;
        for edge in &edges {
            known.facts_mut().remove_edge(*edge);
        }
        for vertex in &vertices {
            known.facts_mut().remove_vertex(*vertex);
        }
        known.facts_mut().note(|| Deed::Delete { vertices, edges });
        Ok(())
    }
}

/// Has `known` know all of `owners` that is to be known when they are gone.
async fn know<G: Graph>(
    known: &mut Known<'_, G>,
    owners: impl IntoIterator<Item = Owner>,
) -> Result<(), Broken<G::Error>> {
    let (graph, facts) = known.parts();
    let read = facts.look(graph, facts.unindexed(owners)).await?;
    known.facts_mut().learn(read)
}

impl Outcome {
    fn write(self, facts: &mut Facts) {
        if let (Owner::Node(vertex), Some(labels)) = (self.owner, self.labels) {
            facts.relabel(vertex, labels);
        }
        if let Some(record) = self.record {
            facts.rewrite(self.owner, record);
        }
    }
}

/// What the vertices and edges that `all` writes something of, each for the
/// rows beside it, are to be.
fn outcomes(sight: &Sight<'_>, all: &[Written<'_>]) -> Result<Vec<Outcome>, Fault> {
    let mut written: BTreeMap<Owner, Rewriting> = BTreeMap::new();

    for (items, rows) in all {
        for (row, (slot, rewrite)) in rows
            .iter()
            .flat_map(|row| items.iter().map(move |item| (row, item)))
        {
            if let Some(owner) = target(&row.held(*slot).value(), rewrite)? {
                let rewriting = written.entry(owner).or_default();
                rewriting.add(sight, rewrite, row)?;
            }
        }
    }
    let written = written.into_iter();
    let reckoner = Reckoner::default();
    written
        .map(|(owner, rewriting)| rewriting.outcome((sight, &reckoner), owner))
        .collect()
}

/// The vertex or edge that `rewrite` writes something of where `value` is what it
/// is written of; `None` for NULL, of which nothing is written.
fn target(value: &Value, rewrite: &Rewrite) -> Result<Option<Owner>, Fault> {
    let is_label = matches!(
        rewrite,
        Rewrite::Label(_) | Rewrite::Enlist(_) | Rewrite::Unlabel(_)
    );
    match (value, Element::of(value).and_then(Element::owner)) {
        (Value::Null, _) if matches!(rewrite, Rewrite::Enlist(_)) => Err(Fault::NoRow),
        (Value::Null, _) => Ok(None),
        (_, Some(Owner::Edge(_))) if is_label => Err(Fault::EdgeLabels),
        (_, Some(owner)) => Ok(Some(owner)),
        _ if is_label => Err(Fault::NoLabels),
        _ => Err(Fault::NoProperties),
    }
}

/// Has `vertices` keep these values, as their tables would have them.
async fn assign_all<G: Graph>(
    known: &mut Known<'_, G>,
    vertices: &BTreeMap<GlobalVertexId, Assigned>,
) -> Result<(), Broken<G::Error>> {
    let outcomes = known
        .settle(|sight| {
            let outcomes = vertices.iter().map(|(vertex, properties)| {
                let rewriting = Rewriting {
                    properties: properties.clone(),
                    ..Rewriting::default()
                };
                rewriting.outcome((sight, &Reckoner::default()), Owner::Node(*vertex))
            });
            outcomes.collect::<Result<Vec<_>, _>>()
        })
        .await?;
    for outcome in outcomes {
        outcome.write(known.facts_mut());
    }
    Ok(())
}

impl Rewriting {
    /// Has `vertex` get the labels of `others`, and those of their properties
    /// that it lacks. Of several that have one, the first says what it is.
    fn inheriting(
        sight: &Sight<'_>,
        vertex: GlobalVertexId,
        others: &[GlobalVertexId],
    ) -> Result<Self, Fault> {
        let mut all = Self::default();
        for other in others {
            all.given.extend(sight.labels(*other)?);
            for (property, value) in sight.properties(Owner::Node(*other))? {
                let held = all.properties.entry(property);
                let _first = held.or_insert_with(|| Some(value.to_vec()));
            }
        }
        for (property, _) in sight.properties(Owner::Node(vertex))? {
            let _other = all.properties.remove(&property);
        }
        // What is computed is so of what the vertex comes to have.
        let labels = sight.labels(vertex)?.iter().chain(&all.given);
        let labels: BTreeSet<_> = labels.copied().collect();
        for property in sight.facts().computes(&labels) {
            let _of_another = all.properties.remove(&property);
        }
        Ok(all)
    }

    /// Adds what `rewrite` writes for `row`.
    fn add(&mut self, sight: &Sight<'_>, rewrite: &Rewrite, row: &Row) -> Result<(), Fault> {
        match rewrite {
            Rewrite::Property(property, value) | Rewrite::Preset(property, value) => {
                let value = wanted(sight, value, row)?;
                assign(&mut self.properties, *property, value)?;
                if matches!(rewrite, Rewrite::Preset(..)) {
                    let _new = self.presets.insert(*property);
                }
            }
            Rewrite::Properties(all) => {
                self.replace(assigned(sight, all, row)?)?;
            }
            Rewrite::Map(write, map, by) => {
                let fields = by_property(sight, (map, by), row)?;
                match write {
                    PropertyMapWrite::Replace => self.replace(fields)?,
                    PropertyMapWrite::Merge => self.merge(fields)?,
                }
            }
            Rewrite::Label(label) | Rewrite::Enlist(label) => {
                let _new = self.given.insert(*label);
            }
            Rewrite::Unlabel(label) => {
                let _new = self.taken.insert(*label);
            }
        }
        Ok(())
    }

    /// Has `whole` be all of the properties.
    fn replace(&mut self, whole: Assigned) -> Result<(), Fault> {
        if self.whole.as_ref().is_some_and(|other| *other != whole) {
            return Err(Fault::Clash);
        }
        self.whole = Some(whole);
        Ok(())
    }

    /// Has `some` be among the properties.
    fn merge(&mut self, some: Assigned) -> Result<(), Fault> {
        let mut some = some.into_iter();
        some.try_for_each(|(property, value)| assign(&mut self.properties, property, value))
    }

    /// What `owner` is to be.
    fn outcome(
        self,
        (sight, reckoner): (&Sight<'_>, &Reckoner),
        owner: Owner,
    ) -> Result<Outcome, Fault> {
        sight.keep(owner)?;
        let said = self.said();
        let asked = sight.facts().noted(|| self.asked(sight, owner));
        let asked = asked.transpose()?;
        let is_labeled = !(self.given.is_empty() && self.taken.is_empty());
        let labels = match owner {
            Owner::Node(vertex) if is_labeled => {
                let labels = sight.labels(vertex)?.iter().copied();
                let labels: BTreeSet<_> = labels.chain(self.given).collect();
                Some(labels.difference(&self.taken).copied().collect())
            }
            Owner::Node(_) | Owner::Edge(_) => None,
        };
        let is_kept = self.whole.is_some() || !(self.properties.is_empty() && self.fill.is_empty());
        let record = is_kept.then(|| -> Result<_, Fault> {
            // What it kept is wanted even if none of it stays: a change says
            // what it changes from.
            let before = sight.properties(owner)?;
            let before = before.map(|(id, value)| (id, Some(value.to_vec())));
            let before: Assigned = before.collect();
            let Some(mut whole) = self.whole else {
                let all = before.into_iter().chain(self.properties).collect();
                return recorded(completed(all, self.fill));
            };
            for (property, value) in self.properties {
                assign(&mut whole, property, value)?;
            }
            recorded(whole)
        });
        let record = record.transpose()?;
        let record = whole((sight, reckoner), owner, (labels.as_deref(), record), &said)?;
        let record = record.map(|record| match owner {
            Owner::Node(_) => Ok(record),
            Owner::Edge(edge) => of_edge(edge.label(), record),
        });
        Ok(Outcome {
            owner,
            labels,
            record: record.transpose()?,
            asked,
        })
    }

    /// The properties that a query says it is to have.
    fn said(&self) -> BTreeSet<PropertyId> {
        let whole = self.whole.iter().flatten();
        let all = whole.chain(&self.properties);
        let said = all.filter_map(|(property, value)| value.as_ref().map(|_| *property));
        let said = said.filter(|property| !self.presets.contains(property));
        said.collect()
    }

    /// What it asks for of `owner`.
    fn asked(&self, sight: &Sight<'_>, owner: Owner) -> Result<Asked, Fault> {
        let mut properties = Assigned::new();
        if let Some(whole) = &self.whole {
            let before = sight.properties(owner)?;
            properties.extend(before.map(|(property, _)| (property, None)));
            properties.extend(whole.clone());
        }
        properties.extend(self.properties.clone());
        // A label that it does not have here is none to take off it elsewhere.
        let had = match owner {
            Owner::Node(vertex) => sight.labels(vertex)?,
            Owner::Edge(_) => &[],
        };
        let taken = self.taken.iter().copied();
        let taken = taken.filter(|label| had.contains(label) || self.given.contains(label));
        let presets = self.presets.iter();
        let presets = presets.filter_map(|property| properties.remove_entry(property));
        Ok(Asked {
            presets: presets.collect(),
            given: self.given.clone(),
            taken: taken.collect(),
            properties,
        })
    }
}

/// What `owner` keeps once its values are of the types that its tables
/// declare, with those that they have computed, where it is to have these labels
/// and this record, or what it has of them; `None` when that is what it has. It
/// may have `said` nothing of what is computed.
fn whole(
    (sight, reckoner): (&Sight<'_>, &Reckoner),
    owner: Owner,
    (labels, record): (Option<&[NodeLabel]>, Option<Record>),
    said: &BTreeSet<PropertyId>,
) -> Result<Option<Record>, Fault> {
    let facts = sight.facts();
    // What is not known yet is asked for, and this is done again.
    let Some((_, now)) = facts.shift(owner) else {
        return Ok(record);
    };
    let after = match now {
        Seen::Node(carries, holds) => {
            let holds = record.as_ref().unwrap_or(holds);
            Seen::Node(labels.unwrap_or(carries), holds)
        }
        Seen::Edge(label, holds) => Seen::Edge(label, record.as_ref().unwrap_or(holds)),
    };
    facts.unsaid(after, said)?;
    let typed = facts.typed(Some(now), after)?;
    let after = typed.as_ref().map_or(after, |typed| after.keeping(typed));
    let computed = facts.computed(after, reckoner)?;
    Ok(computed.or(typed).or(record))
}

/// `all`, and what `fill` has where that has nothing.
fn completed(mut all: Assigned, fill: Assigned) -> Assigned {
    for (property, value) in fill {
        let held = all.entry(property).or_default();
        *held = held.take().or(value);
    }
    all
}

/// What `properties` of something new are for `row`.
fn fresh(sight: &Sight<'_>, properties: &Fresh, row: &Row) -> Result<Assigned, Fault> {
    let mut all = assigned(sight, &properties.said, row)?;
    all.extend(assigned(sight, &properties.presets, row)?);
    Ok(all)
}

/// Those of `properties` that it has by default.
fn preset(properties: &Fresh) -> BTreeSet<PropertyId> {
    let presets = properties.presets.iter();
    presets.map(|(property, _)| *property).collect()
}

/// What `properties` are for `row`.
fn assigned(
    sight: &Sight<'_>,
    properties: &[(PropertyId, Expr)],
    row: &Row,
) -> Result<Assigned, Fault> {
    let mut all = Assigned::new();
    for (property, value) in properties {
        assign(&mut all, *property, wanted(sight, value, row)?)?;
    }
    Ok(all)
}

/// What `map` has for `row`, by the properties that go by its names in `by`.
fn by_property(
    sight: &Sight<'_>,
    (map, by): (&Expr, &Catalog),
    row: &Row,
) -> Result<Assigned, Fault> {
    let Value::Record(fields) = sight.eval(map, row)? else {
        return Err(Fault::NoProperties);
    };
    let mut all = Assigned::new();
    for (name, value) in fields {
        let known = Name::new(&name).ok().and_then(|name| by.property(&name));
        let property = known.ok_or(Fault::Unheard(name))?;
        assign(&mut all, property, kept_for(sight, &value)?)?;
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

/// The bytes that keep what `value` comes to for `row`, as [`kept`] says, if there
/// is room for them.
fn wanted(sight: &Sight<'_>, value: &Expr, row: &Row) -> Result<Option<Vec<u8>>, Fault> {
    kept_for(sight, &sight.eval(value, row)?)
}

/// The bytes that keep `value`, if there is room for them.
fn kept_for(sight: &Sight<'_>, value: &Value) -> Result<Option<Vec<u8>>, Fault> {
    let bytes = kept(value)?;
    // They lie here, and in the record that is made of them.
    sight.making(bytes.as_ref().map_or(0, Vec::len).saturating_mul(2))?;
    Ok(bytes)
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

/// `record`, if an edge of `label` can keep it.
pub(super) fn of_edge(label: EdgeLabel, record: Record) -> Result<Record, Fault> {
    if record.is_empty() || Form::of(label).is_some() {
        Ok(record)
    } else {
        Err(Fault::EdgeProperties)
    }
}

/// The record that keeps `all`.
fn recorded(all: Assigned) -> Result<Record, Fault> {
    let kept = all.into_iter();
    let kept = kept.filter_map(|(property, value)| Some((property, value?)));
    Record::of(kept).map_err(|_| Fault::NotKept)
}
