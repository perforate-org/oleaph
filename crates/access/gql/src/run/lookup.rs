//! Vertices and edges found by what an index tells of them, or by a look at
//! all that there are.

pub(super) mod closest;
mod closing;
mod gathered;
pub(super) mod near;
pub(super) mod nearest;
pub(super) mod paged;
pub(super) mod parted;
pub(super) mod scored;
mod shortest;
pub(super) mod walk;
mod walks;
mod wanted;
pub(super) mod worded;

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use lara_graph::NodeLabel;
use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_data::PropertyId;
use oleaph_graph::{Bounds, GlobalVertexId};

pub(super) use self::closing::{MOST_FOR_EACH, ends};
use self::gathered::{Every, Gathered};
use self::walk::by_edge;
use self::wanted::Wanted;
pub(super) use self::wanted::values;
use super::Broken;
use super::eval::Sight;
use super::eval::known::Known;
use super::facts::Facts;
use super::graph::Graph;
use crate::catalog::index::entry::{Shelf, Stretch};
use crate::plan::access::compared_with_fixed;
use crate::plan::expr::Expr;
use crate::plan::looking::Lookup;
use crate::plan::{Hop, Listed, Slot, Taken, Untold};
use crate::row::Row;
use crate::row::element::Element;

/// How many times as many an index is asked for when more of the best are wanted.
const MORE: u32 = 4;

/// An entry of an index.
type Entry = (Vec<u8>, Vec<u8>);

/// Those in one stretch.
type Entries = [Entry];

/// Where what a row wants is looked for.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Where {
    /// Nowhere: nothing compares with a NULL.
    Nowhere,
    /// Among the entries of an index in some stretches, ascending and apart.
    There(Vec<Stretch>),
    /// Among those that are in every set of one of these.
    Within(Vec<Every>),
    /// Among all that there is.
    Everywhere,
}

impl Where {
    /// Where `shelf`, which is of its index, tells of what is `wanted` in one way
    /// or another.
    fn of(shelf: &Shelf, wanted: Vec<Wanted>) -> Self {
        let each = wanted.into_iter().map(|wanted| wanted.within(shelf));
        let Some(each) = each.collect::<Option<Vec<_>>>() else {
            return Self::Everywhere;
        };
        // Nothing is in a set of none.
        let each = each
            .into_iter()
            .filter(|every| !every.iter().any(Vec::is_empty));
        let (whole, every): (Vec<_>, Vec<_>) = each.partition(|every| every.len() == 1);
        let stretches = Stretch::apart(whole.into_iter().flatten().flatten().collect());
        if every.is_empty() && stretches.is_empty() {
            Self::Nowhere
        } else if every.is_empty() {
            Self::There(stretches)
        } else {
            let one = (!stretches.is_empty()).then(|| vec![stretches]);
            Self::Within(every.into_iter().chain(one).collect())
        }
    }

    /// The stretches of which all is read.
    fn whole(&self) -> &[Stretch] {
        match self {
            Self::There(stretches) => stretches,
            Self::Nowhere | Self::Within(_) | Self::Everywhere => &[],
        }
    }

    /// Those of which something is, that is in each of several sets.
    fn every(&self) -> &[Every] {
        match self {
            Self::Within(all) => all,
            Self::Nowhere | Self::There(_) | Self::Everywhere => &[],
        }
    }
}

/// Where the entries of `lookup` lie for each of `rows`, on the shelf that `shelf`
/// says it is to be.
async fn places<G: Graph>(
    known: &mut Known<'_, G>,
    lookup: &Lookup,
    rows: &[Row],
    shelf: impl Fn(&Row) -> Shelf,
) -> Result<Vec<Where>, Broken<G::Error>> {
    let wanted = known.settle(|sight| {
        let of = |row| {
            let ways = lookup.ways.iter();
            let ways =
                ways.map(|way| Wanted::of(way, |expr| Ok(sight.keeping(sight.eval(expr, row)?)?)));
            ways.collect::<Result<Vec<_>, _>>()
        };
        rows.iter().map(of).collect::<Result<Vec<_>, _>>()
    });
    let wanted = wanted.await?.into_iter().zip(rows);
    let places = wanted.map(|(wanted, row)| Where::of(&shelf(row), wanted));
    Ok(places.collect())
}

/// What an index told of for each of some rows.
struct Told<T> {
    /// Where each row's is.
    wanted: Vec<Where>,
    /// What there is where a row's is.
    found: BTreeMap<Where, Vec<T>>,
}

impl<T> Told<T> {
    /// What `lookup` finds for each of `rows`, where `read` makes it of the
    /// entries.
    async fn of<G: Graph>(
        known: &mut Known<'_, G>,
        lookup: &Lookup,
        rows: &[Row],
        read: impl Fn(&Facts, &[&Entries]) -> Vec<T>,
    ) -> Result<Self, Broken<G::Error>> {
        let mut wanted = places(known, lookup, rows, |_| lookup.index.shelf(None)).await?;
        let all: BTreeSet<_> = wanted.iter().cloned().collect();
        let lease = known.facts().lease();
        let (graph, _) = known.parts();
        let (mark, gathered) = {
            let whole = all.iter().flat_map(Where::whole).cloned();
            let every: Vec<_> = all.iter().flat_map(Where::every).collect();
            Gathered::of(graph, lease, whole.collect(), &every).await?
        };
        if mark.is_some_and(|mark| !known.facts_mut().trusts(&lookup.index, mark)) {
            // The graph says that it is not to go by, or no more.
            wanted.fill_with(|| Where::Everywhere);
            return Ok(Self {
                wanted,
                found: BTreeMap::new(),
            });
        }
        let facts = known.facts();
        let whom = |entry: &Entry| lookup.index.whom(entry).to_vec();
        let its = |at: &Where| {
            let read = |entries: &[&Entries]| read(facts, entries);
            gathered.at((at.whole(), at.every()), whom, read)
        };
        let found = all.iter().map(|place| (place.clone(), its(place)));
        let found = found.collect();
        Ok(Self { wanted, found })
    }

    /// Where each row's is, and what there is; `None` for one that is to look
    /// everywhere.
    fn each(&self) -> impl Iterator<Item = Option<&[T]>> {
        self.wanted.iter().map(|wanted| match wanted {
            Where::Nowhere => Some(&[][..]),
            Where::Everywhere => None,
            Where::There(_) | Where::Within(_) => {
                let found = self.found.get(wanted);
                Some(found.map_or(&[][..], Vec::as_slice))
            }
        })
    }
}

/// A row with a vertex in `slot` for each that `lookup` finds for one of
/// `rows`, and maybe others with `label`.
/// What becomes of a row that no index tells of is for `untold` to say.
pub(super) async fn lookup<G: Graph>(
    known: &mut Known<'_, G>,
    (slot, label): (Slot, NodeLabel),
    (lookup, untold): (&Lookup, Untold),
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let index = &lookup.index;
    let read = |facts: &Facts, entries: &[&Entries]| {
        let told = entries.iter().flat_map(|entries| index.vertices(entries));
        facts.told(label, told)
    };
    let told = Told::of(known, lookup, rows, read).await?;
    let all = if untold == Untold::Everywhere && told.each().any(|some| some.is_none()) {
        vertices(known, Some(label)).await?
    } else {
        Vec::new()
    };
    let mut found = known.facts().gather();
    for (row, some) in rows.iter().zip(told.each()) {
        if untold == Untold::Later && some.is_none_or(|some| some.len() > 1) {
            found.push(row.clone())?;
            continue;
        }
        let some = some.unwrap_or(&all).iter();
        found.add(some.map(|vertex| row.with([(slot, Element::Node(*vertex))])))?;
    }
    Ok(found.done())
}

/// A row for each way that `hop` takes an edge that `lookup` finds for one of
/// `rows`, and maybe others with its label; and those of `rows` that are to
/// look everywhere.
pub(super) async fn along<G: Graph>(
    known: &mut Known<'_, G>,
    hop: &Hop,
    lookup: &Lookup,
    rows: &[Row],
) -> Result<(Vec<Row>, Vec<Row>), Broken<G::Error>> {
    let Taken::Of(label) = hop.taken else {
        return Ok((Vec::new(), rows.to_vec()));
    };
    let index = &lookup.index;
    let read = |facts: &Facts, entries: &[&Entries]| {
        let told = entries.iter().flat_map(|entries| index.edges(entries));
        facts.told_edges(label, told)
    };
    let told = Told::of(known, lookup, rows, read).await?;
    let (mut found, mut others) = (known.facts().gather(), Vec::new());
    for (row, some) in rows.iter().zip(told.each()) {
        let Some(edges) = some else {
            others.push(row.clone());
            continue;
        };
        found.add(edges.iter().flat_map(|edge| by_edge(hop, row, *edge)))?;
    }
    Ok((found.done(), others))
}

/// How many vertices with `label` there are, or how many at all without one, in
/// a graph that nothing changes. It learns of indexes as [`vertices`] does.
pub(super) async fn count<G: Graph>(
    known: &mut Known<'_, G>,
    label: Option<NodeLabel>,
) -> Result<u64, Broken<G::Error>> {
    let (graph, facts) = known.parts();
    if facts.mark().is_some() {
        return graph.count(label).await.map_err(Broken::Unread);
    }
    let both = try_join(graph.count(label), graph.listing(&[])).await;
    let (count, listing) = both.map_err(Broken::Unread)?;
    known.meet(Some(listing.mark));
    Ok(count)
}

/// The vertices `listed`.
pub(super) async fn listed<G: Graph>(
    known: &mut Known<'_, G>,
    listed: Listed,
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    match listed {
        Listed::Every => vertices(known, None).await,
        Listed::With(label) => vertices(known, Some(label)).await,
        Listed::None => Ok(Vec::new()),
    }
}

/// The vertices with `label`, or all of them without one. It has the graph
/// say what indexes there are, for a query that knows of none.
pub(super) async fn vertices<G: Graph>(
    known: &mut Known<'_, G>,
    label: Option<NodeLabel>,
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    let (graph, _) = known.parts();
    told(known, label, graph.vertices(label)).await
}

/// Where the graph has what vertices have under properties that are to compare
/// as `conditions` say of what is in `slot`, as far as that is told by `facts`
/// and the same for every row.
pub(super) fn bounds<'e>(
    facts: &Facts,
    conditions: impl Iterator<Item = &'e Expr>,
    slot: Slot,
) -> Vec<Bounds> {
    let sight = Sight::new(facts);
    let mut compared: BTreeMap<PropertyId, Vec<(CmpOp, Value)>> = BTreeMap::new();
    for (property, op, with) in compared_with_fixed(conditions, slot) {
        if let Ok(value) = sight.eval(with, &Row::default()) {
            compared.entry(property).or_default().push((op, value));
        }
    }
    if !sight.into_missing().is_empty() {
        return Vec::new();
    }
    let bounds = compared.iter();
    let bounds = bounds.flat_map(|(property, all)| facts.bounds(*property, all));
    bounds.collect()
}

/// As [`vertices`] of `label`, but for some of those that have something that
/// one of `bounds` rules out.
pub(super) async fn sifted<G: Graph>(
    known: &mut Known<'_, G>,
    label: NodeLabel,
    bounds: &[Bounds],
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    let (graph, _) = known.parts();
    told(known, Some(label), graph.sifted(label, bounds)).await
}

/// The vertices with `label`, where the graph lists what `asked` comes to. It
/// has the graph say what indexes there are, for a query that knows of none.
async fn told<G: Graph>(
    known: &mut Known<'_, G>,
    label: Option<NodeLabel>,
    asked: impl Future<Output = Result<Vec<GlobalVertexId>, G::Error>>,
) -> Result<Vec<GlobalVertexId>, Broken<G::Error>> {
    let (graph, facts) = known.parts();
    if facts.mark().is_none() {
        let both = try_join(asked, graph.listing(&[])).await;
        let (listed, listing) = both.map_err(Broken::Unread)?;
        return Ok(known.facts_mut().listed(label, listed, &listing));
    }
    let listed = asked.await.map_err(Broken::Unread)?;
    Ok(known.facts().vertices(label, listed))
}
