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
use self::reckon::{Added, Fate, Reckoner};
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
use crate::plan::change::{Apart, Change, Fresh, Leaving, Left, Made, Merge, Met, Rewrite};
use crate::plan::expr::{Expr, Labels};
use crate::plan::{Along, Slot, Taken};
use crate::row::element::{Edge, Element, Owner};
use crate::row::{Held, Row};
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
    /// The properties that it has by that, for the triggers that there are to know.
    written: BTreeSet<PropertyId>,
}

/// Whether the triggers of tables see what is done to their rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Triggers {
    /// They do.
    Fire,
    /// They do not: nobody does it to one row after another.
    Rest,
}

/// What `rows` come to after `change` of the graph `known`. What a trigger leaves out is not
/// done, and the row is `left` then.
pub(super) async fn change<G: Graph>(
    known: &mut Known<'_, G>,
    (change, left): (&Change, Left),
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    match change {
        Change::Mint(all) => mint(known, all, rows).await,
        Change::React(made) => reckon::react(known, made, rows).await,
        Change::Node {
            slot,
            labels,
            properties,
            made,
        } => {
            let new = (labels.as_slice(), properties, made.as_ref());
            add_nodes(known, (*slot, left), new, rows).await
        }
        Change::Edge {
            slot,
            from,
            label,
            to,
            ends,
            properties,
        } => {
            let between = (*from, *label, *to);
            add_edges(known, (*slot, left), (between, ends), properties, rows).await
        }
        Change::Rewrite(all) => {
            let stayed = rewrite(known, &[(all, &rows)]).await?;
            Ok(but_for((&stayed, left), all, rows))
        }
        Change::Delete(all) => {
            let doomed = Doomed::of(known.facts(), all, &rows)?;
            let stayed = doomed.delete(known, Triggers::Fire).await?;
            Ok(but_for((&stayed, left), all, rows))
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

/// `rows`, but for those to be `left` out: each that has something in a place of `all` which
/// `stayed` as it was.
fn but_for<T>(
    (stayed, left): (&BTreeSet<Owner>, Left),
    all: &[(Slot, T)],
    mut rows: Vec<Row>,
) -> Vec<Row> {
    if left == Left::Dropped && !stayed.is_empty() {
        rows.retain(|row| {
            let mut owners = all.iter().filter_map(|(slot, _)| {
                let value = row.held(*slot).value();
                Element::of(&value).and_then(Element::owner)
            });
            !owners.any(|owner| stayed.contains(&owner))
        });
    }
    rows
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
        firsts = change(known, (new, Left::Kept), firsts).await?;
        slots.push(*slot);
    }
    let created = unmatched.iter().zip(places);
    let created = created.filter_map(|(row, place)| Some(filled(row, &slots, firsts.get(place)?)));
    let created: Vec<_> = created.collect();
    let written: [Written<'_>; 2] = [(&merge.on_match, &matched), (&merge.on_create, &created)];
    let _stayed = rewrite(known, &written).await?;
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
        created = change(known, (new, Left::Dropped), created).await?;
    }
    let stayed = rewrite(known, &[(&merge.on_match, &matched)]).await?;
    let matched = but_for((&stayed, Left::Dropped), &merge.on_match, matched);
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

/// Writes what each of `all` writes for the rows beside it, all at once, and says what
/// triggers left as it was.
async fn rewrite<G: Graph>(
    known: &mut Known<'_, G>,
    all: &[Written<'_>],
) -> Result<BTreeSet<Owner>, Broken<G::Error>> {
    let mut noted = Vec::new();
    let mut left = BTreeSet::new();
    for (owner, outcome) in known.settle(|sight| outcomes(sight, all)).await? {
        let Some(mut outcome) = outcome else {
            let _new = left.insert(owner);
            continue;
        };
        noted.extend(outcome.asked.take().map(|asked| (owner, asked)));
        outcome.write(known.facts_mut());
    }
    known.facts_mut().note(|| Deed::Rewrite(noted));
    Ok(left)
}

/// The vertices that `row` holds, near which a new one of it is best.
fn beside(row: &Row) -> impl Iterator<Item = GlobalVertexId> {
    let elements = row.into_iter().flat_map(Held::elements);
    elements.filter_map(Element::vertex)
}

/// A new vertex in `slot` of each of `rows`, of these labels and properties, or as triggers
/// `made` it before.
async fn add_nodes<G: Graph>(
    known: &mut Known<'_, G>,
    (slot, left): (Slot, Left),
    (labels, properties, before): (&[NodeLabel], &Fresh, Option<&Made>),
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let labels: BTreeSet<_> = labels.iter().copied().collect();
    let carried: Vec<_> = labels.into_iter().collect();
    let records = known
        .settle(|sight| {
            let reckoner = Reckoner::default();
            let made = |row| {
                if let Some(before) = before {
                    return Added::before(before, row).map(Some);
                }
                let record = recorded(fresh(sight, properties, row)?)?;
                reckoner.added(sight, Seen::Node(&carried, &record))
            };
            rows.iter().map(made).collect::<Result<Vec<_>, _>>()
        })
        .await?;
    let presets = preset(properties);
    let facts = known.facts_mut();
    let mut made = Vec::with_capacity(rows.len());
    for (mut row, added) in rows.into_iter().zip(records) {
        let Some(Added { asked, kept }) = added else {
            if left == Left::Kept {
                row.put(slot, Value::Null);
                made.push(row);
            }
            continue;
        };
        let to_note = facts.noted(|| asked.clone());
        let record = kept.unwrap_or(asked);
        let vertex = facts.add_vertex(carried.clone(), record, beside(&row));
        let vertex = vertex.ok_or(Broken::TooMany)?;
        facts.witness(Owner::Node(vertex), BTreeMap::new(), &BTreeSet::new());
        if let Some(noted) = to_note {
            facts.note(|| Deed::Node {
                vertex,
                labels: carried.clone(),
                record: noted,
                presets: presets.clone(),
                near: beside(&row).collect(),
            });
        }
        row.put(slot, Element::Node(vertex));
        made.push(row);
    }
    Ok(made)
}

/// A new edge in `slot` of each of `rows`, between the vertices it has in
/// two places, of these properties.
async fn add_edges<G: Graph>(
    known: &mut Known<'_, G>,
    (slot, left): (Slot, Left),
    ((from, label, to), ends): ((Slot, EdgeLabel, Slot), &[Slot]),
    properties: &Fresh,
    rows: Vec<Row>,
) -> Result<Vec<Row>, Broken<G::Error>> {
    let records = known
        .settle(|sight| {
            let reckoner = Reckoner::default();
            let made = |row: &Row| {
                let is_left = |end: &Slot| *row.held(*end).value() == Value::Null;
                if ends.iter().any(is_left) {
                    return Ok(None);
                }
                let record = recorded(fresh(sight, properties, row)?)?;
                reckoner.added(sight, Seen::Edge(label, &record))
            };
            rows.iter().map(made).collect::<Result<Vec<_>, _>>()
        })
        .await?;
    let presets = preset(properties);
    let facts = known.facts_mut();
    let mut made = Vec::with_capacity(rows.len());
    for (mut row, added) in rows.into_iter().zip(records) {
        let Some(Added { asked, kept }) = added else {
            if left == Left::Kept {
                row.put(slot, Value::Null);
                made.push(row);
            }
            continue;
        };
        let end = |place| {
            let vertex = row.held(place).vertex().ok_or(Fault::NoEnd)?;
            facts.is_there(vertex).map(|()| vertex)
        };
        let between = Ends::new(end(from)?, label, end(to)?);
        let to_note = facts.noted(|| asked.clone());
        let record = of_edge(label, kept.unwrap_or(asked))?;
        let edge = facts.add_edge(between, record, None);
        facts.witness(Owner::Edge(edge), BTreeMap::new(), &BTreeSet::new());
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
        made.push(row);
    }
    Ok(made)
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

    /// Deletes it all, unless a vertex would leave an edge behind, and says what `triggers`
    /// had stay.
    pub(super) async fn delete<G: Graph>(
        self,
        known: &mut Known<'_, G>,
        triggers: Triggers,
    ) -> Result<BTreeSet<Owner>, Broken<G::Error>> {
        let Self {
            mut detached,
            mut bare,
            mut edges,
        } = self;
        let every = Taken::Fitting(Labels::Any);
        let nodes = detached.union(&bare).copied().map(Owner::Node);
        let mut left = staying(known, nodes.collect(), triggers).await?;
        let goes = |vertex: &GlobalVertexId| !left.contains(&Owner::Node(*vertex));
        detached.retain(goes);
        bare.retain(goes);
        let vertices: BTreeSet<_> = detached.union(&bare).copied().collect();
        let going = vertices.iter().copied().map(Owner::Node);
        let (graph, facts) = known.parts();
        let (beside, begun) = try_join(
            facts.edges(graph, &vertices, Along::Either, &every),
            facts.first(graph, facts.unindexed(going)),
        )
        .await?;
        known.facts_mut().go_on(graph, begun).await?;
        let of = |vertex| beside.get(vertex).iter().copied();
        edges.extend(detached.iter().flat_map(of));
        let goes_too = |edge: &Edge| known.facts().orphans(edge.label()) == Orphan::Goes;
        edges.extend(bare.iter().flat_map(of).filter(goes_too));
        if !bare.iter().flat_map(of).all(|edge| edges.contains(&edge)) {
            return Err(Fault::HasEdges.into());
        }
        let stay = staying(
            known,
            edges.iter().copied().map(Owner::Edge).collect(),
            triggers,
        );
        let stay = stay.await?;
        edges.retain(|edge| !stay.contains(&Owner::Edge(*edge)));
        if !vertices
            .iter()
            .flat_map(of)
            .all(|edge| edges.contains(&edge))
        {
            return Err(Fault::HasEdges.into());
        }
        left.extend(stay);
        know(known, edges.iter().copied().map(Owner::Edge)).await?;
        let gone = edges.iter().copied().map(Owner::Edge);
        for owner in gone.chain(vertices.iter().copied().map(Owner::Node)) {
            remove(known.facts_mut(), owner, triggers);
        }
        known.facts_mut().note(|| Deed::Delete { vertices, edges });
        Ok(left)
    }
}

/// Has `owner`, of which all is known, be gone, which `triggers` may hear of.
fn remove(facts: &mut Facts, owner: Owner, triggers: Triggers) {
    let before = match triggers {
        Triggers::Fire => facts.followed(owner),
        Triggers::Rest => BTreeMap::new(),
    };
    match owner {
        Owner::Node(vertex) => facts.remove_vertex(vertex),
        Owner::Edge(edge) => facts.remove_edge(edge),
    }
    facts.witness(owner, before, &BTreeSet::new());
}

/// Those of `owners`, which are to go, that `triggers` have stay.
async fn staying<G: Graph>(
    known: &mut Known<'_, G>,
    owners: BTreeSet<Owner>,
    triggers: Triggers,
) -> Result<BTreeSet<Owner>, Broken<G::Error>> {
    if triggers == Triggers::Rest || known.facts().reactions().is_empty() {
        return Ok(BTreeSet::new());
    }
    let staying = known.settle(|sight| {
        let reckoner = Reckoner::default();
        let stays = owners.iter().map(|owner| {
            let stays = reckoner.stays(sight, *owner)?;
            Ok(stays.then_some(*owner))
        });
        stays.filter_map(Result::transpose).collect()
    });
    staying.await
}

/// Has `known` know all of `owners` that is to be known when they are gone.
async fn know<G: Graph>(
    known: &mut Known<'_, G>,
    owners: impl IntoIterator<Item = Owner>,
) -> Result<(), Broken<G::Error>> {
    let (graph, facts) = known.parts();
    let wants = facts.unindexed(owners);
    known.facts_mut().find(graph, wants).await
}

impl Outcome {
    fn write(self, facts: &mut Facts) {
        let before = facts.followed(self.owner);
        if let (Owner::Node(vertex), Some(labels)) = (self.owner, self.labels) {
            facts.relabel(vertex, labels);
        }
        if let Some(record) = self.record {
            facts.rewrite(self.owner, record);
        }
        facts.witness(self.owner, before, &self.written);
    }
}

/// What the vertices and edges that `all` writes something of, each for the
/// rows beside it, are to be.
/// Nothing is beside one that a trigger leaves as it is.
fn outcomes(
    sight: &Sight<'_>,
    all: &[Written<'_>],
) -> Result<Vec<(Owner, Option<Outcome>)>, Fault> {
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
        .map(|(owner, rewriting)| Ok((owner, rewriting.outcome((sight, &reckoner), owner)?)))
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

/// Has `vertices` keep these values, as their tables would have them, and says whether all
/// do: a trigger may leave one as it is.
async fn assign_all<G: Graph>(
    known: &mut Known<'_, G>,
    vertices: &BTreeMap<GlobalVertexId, Assigned>,
) -> Result<bool, Broken<G::Error>> {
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
    let are_all = outcomes.iter().all(Option::is_some);
    for outcome in outcomes.into_iter().flatten() {
        outcome.write(known.facts_mut());
    }
    Ok(are_all)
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

    /// What `owner` is to be; `None` when a trigger leaves it as it is.
    fn outcome(
        self,
        (sight, reckoner): (&Sight<'_>, &Reckoner),
        owner: Owner,
    ) -> Result<Option<Outcome>, Fault> {
        sight.keep(owner)?;
        let said = self.said();
        let written = self.written(sight, owner)?;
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
        let to_be = (labels.as_deref(), record);
        let kept = match whole((sight, reckoner), owner, to_be, (&said, &written))? {
            Fate::Left => return Ok(None),
            Fate::Same => None,
            Fate::Other(kept) => Some(kept),
        };
        let kept = kept.map(|kept| match owner {
            Owner::Node(_) => Ok(kept),
            Owner::Edge(edge) => of_edge(edge.label(), kept),
        });
        Ok(Some(Outcome {
            owner,
            labels,
            record: kept.transpose()?,
            asked,
            written,
        }))
    }

    /// The properties that it writes of `owner`, for the triggers that there are to know.
    fn written(&self, sight: &Sight<'_>, owner: Owner) -> Result<BTreeSet<PropertyId>, Fault> {
        if sight.facts().reactions().is_empty() {
            return Ok(BTreeSet::new());
        }
        let all = self.whole.iter().flatten().chain(&self.properties);
        let mut written: BTreeSet<_> = all.map(|(property, _)| *property).collect();
        if self.whole.is_some() {
            written.extend(sight.properties(owner)?.map(|(property, _)| property));
        }
        Ok(written)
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
/// and this record, or what it has of them, and the triggers of those saw that these are
/// `written`. It may have `said` nothing of what is computed.
fn whole(
    (sight, reckoner): (&Sight<'_>, &Reckoner),
    owner: Owner,
    (labels, record): (Option<&[NodeLabel]>, Option<Record>),
    (said, written): (&BTreeSet<PropertyId>, &BTreeSet<PropertyId>),
) -> Result<Fate, Fault> {
    let facts = sight.facts();
    // What is not known yet is asked for, and this is done again.
    let Some((_, now)) = facts.shift(owner) else {
        return Ok(Fate::of(record));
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
    let other = match reckoner.changed(sight, (now, after), written)? {
        Fate::Left => return Ok(Fate::Left),
        Fate::Same => None,
        Fate::Other(other) => Some(other),
    };
    let after = other.as_ref().map_or(after, |other| after.keeping(other));
    let computed = facts.computed(after, reckoner)?;
    Ok(Fate::of(computed.or(other).or(typed).or(record)))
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
