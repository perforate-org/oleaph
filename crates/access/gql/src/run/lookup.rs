//! Vertices and edges found by what an index tells of them, or by a look at
//! all that there are.

mod closing;
pub(super) mod near;
pub(super) mod paged;
pub(super) mod scored;
pub(super) mod walk;
mod walks;
mod wanted;
pub(super) mod worded;

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use lara_graph::NodeLabel;
use oleaph_graph::GlobalVertexId;

pub(super) use self::closing::MOST_FOR_EACH;
use self::walk::by_edge;
use self::wanted::Wanted;
pub(super) use self::wanted::values;
use super::eval::known::Known;
use super::facts::Facts;
use super::graph::Graph;
use super::{Broken, within_bounds};
use crate::catalog::index::entry::{Shelf, Stretch};
use crate::plan::looking::Lookup;
use crate::plan::{Hop, Listed, Slot, Taken, Untold};
use crate::row::Row;
use crate::row::element::Element;

/// An entry of an index.
type Entry = (Vec<u8>, Vec<u8>);

/// Those in one stretch.
type Entries = [Entry];

/// Where what a row wants is looked for.
enum Where {
    /// Nowhere: nothing compares with a NULL.
    Nowhere,
    /// Among the entries of an index in some stretches, ascending and apart.
    There(Vec<Stretch>),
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
        let stretches = Stretch::apart(each.concat());
        if stretches.is_empty() {
            Self::Nowhere
        } else {
            Self::There(stretches)
        }
    }
}

/// The entries in `stretches`, of those that are `held`.
fn within<'e>(stretches: &[Stretch], held: &BTreeMap<&Stretch, &'e Entries>) -> Vec<&'e Entries> {
    let entries = stretches.iter().filter_map(|one| held.get(one));
    entries.copied().collect()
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
            let ways = ways.map(|way| Wanted::of(way, |expr| sight.eval(expr, row)));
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
    /// What there is in the stretches of a row.
    found: BTreeMap<Vec<Stretch>, Vec<T>>,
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
        let all = wanted.iter().filter_map(|wanted| match wanted {
            Where::There(stretches) => Some(stretches),
            Where::Nowhere | Where::Everywhere => None,
        });
        let all: BTreeSet<_> = all.cloned().collect();
        let stretches: BTreeSet<_> = all.iter().flatten().cloned().collect();
        let stretches: Vec<_> = stretches.into_iter().collect();
        let mut found = BTreeMap::new();
        if !stretches.is_empty() {
            let (graph, _) = known.parts();
            let listing = graph.listing(&stretches).await.map_err(Broken::Unread)?;
            if known.facts_mut().trusts(&lookup.index, listing.mark) {
                let entries = listing.entries.iter().map(Vec::as_slice);
                let held = stretches.iter().zip(entries).collect();
                let its = |some: &Vec<_>| read(known.facts(), &within(some, &held));
                found.extend(all.into_iter().map(|some| (some.clone(), its(&some))));
            } else {
                // The graph says that it is not to go by, or no more.
                wanted.fill_with(|| Where::Everywhere);
            }
        }
        Ok(Self { wanted, found })
    }

    /// Where each row's is, and what there is; `None` for one that is to look
    /// everywhere.
    fn each(&self) -> impl Iterator<Item = Option<&[T]>> {
        self.wanted.iter().map(|wanted| match wanted {
            Where::Nowhere => Some(&[][..]),
            Where::Everywhere => None,
            Where::There(stretches) => {
                let found = self.found.get(stretches);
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
    let mut found = Vec::new();
    for (row, some) in rows.iter().zip(told.each()) {
        if untold == Untold::Later && some.is_none_or(|some| some.len() > 1) {
            found.push(row.clone());
            continue;
        }
        let some = some.unwrap_or(&all).iter();
        found.extend(some.map(|vertex| row.with([(slot, Element::Node(*vertex))])));
        found = within_bounds(found)?;
    }
    Ok(found)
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
    let (mut found, mut others) = (Vec::new(), Vec::new());
    for (row, some) in rows.iter().zip(told.each()) {
        let Some(edges) = some else {
            others.push(row.clone());
            continue;
        };
        found.extend(edges.iter().flat_map(|edge| by_edge(hop, row, *edge)));
        found = within_bounds(found)?;
    }
    Ok((found, others))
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
    let (graph, facts) = known.parts();
    if facts.mark().is_none() {
        let both = try_join(graph.vertices(label), graph.listing(&[])).await;
        let (listed, listing) = both.map_err(Broken::Unread)?;
        return Ok(known.facts_mut().listed(label, listed, &listing));
    }
    let listed = graph.vertices(label).await.map_err(Broken::Unread)?;
    Ok(known.facts().vertices(label, listed))
}
