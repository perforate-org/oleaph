//! Vertices and edges found by what an index tells of them, or by a look at
//! all that there are.

mod closing;
pub(super) mod near;
pub(super) mod paged;
pub(super) mod parted;
pub(super) mod scored;
mod shortest;
pub(super) mod walk;
mod walks;
pub(super) mod worded;

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use lara_graph::NodeLabel;
use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use oleaph_data::PropertyId;
use oleaph_graph::{Bounds, GlobalVertexId};

pub(super) use self::closing::{MOST_FOR_EACH, ends};
use self::walk::by_edge;
use super::eval::known::Known;
use super::eval::{Sight, function};
use super::facts::Facts;
use super::graph::Graph;
use super::{Broken, within_bounds};
use crate::catalog::index::entry::{Shelf, Sought, Stretch};
use crate::plan::access::compared_with_fixed;
use crate::plan::expr::Expr;
use crate::plan::{Hop, Listed, Lookup, Slot, Taken, Untold};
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
    /// Among the entries of an index in a stretch.
    There(Stretch),
    /// Among all that there is.
    Everywhere,
}

impl Where {
    /// Where `shelf`, which is of its index, tells of what compares with
    /// `values` as `lookup` says.
    fn of(shelf: Shelf, lookup: &Lookup, mut values: Vec<Value>) -> Self {
        if values.contains(&Value::Null) {
            return Self::Nowhere;
        }
        let others = values.split_off(lookup.alike.len().min(values.len()));
        let Some(shelf) = shelf.alike(&values) else {
            return Self::Everywhere;
        };
        let stretch = shelf.both(&sought(lookup, others));
        match stretch.or_else(|| shelf.all().filter(|_| !values.is_empty())) {
            Some(stretch) if stretch.is_empty() => Self::Nowhere,
            Some(stretch) => Self::There(stretch),
            None => Self::Everywhere,
        }
    }
}

/// What `lookup` looks for under the property after those that are alike, where
/// `values` are what that compares with.
fn sought(lookup: &Lookup, values: Vec<Value>) -> Vec<Sought> {
    let ops = lookup.by.iter().map(|(op, _)| *op);
    let sought = ops.zip(values);
    sought
        .map(|(op, value)| Sought::Compared(op, value))
        .collect()
}

/// What `lookup` compares with, for each of `rows`.
async fn compared<G: Graph>(
    known: &mut Known<'_, G>,
    lookup: &Lookup,
    rows: &[Row],
) -> Result<Vec<Vec<Value>>, Broken<G::Error>> {
    let values = known.settle(|sight| {
        let of = |row| {
            let by = lookup.by.iter().map(|(_, value)| value);
            let values = lookup.alike.iter().chain(by);
            let values = values.map(|value| sight.eval(value, row));
            let values: Vec<_> = values.collect::<Result<_, _>>()?;
            function::known(&values)?;
            Ok(values)
        };
        rows.iter().map(of).collect::<Result<Vec<_>, _>>()
    });
    values.await
}

/// What an index told of for each of some rows.
struct Told<T> {
    /// Where each row's is.
    wanted: Vec<Where>,
    /// The stretches, ascending.
    stretches: Vec<Stretch>,
    /// What there is in each.
    found: Vec<Vec<T>>,
}

impl<T> Told<T> {
    /// What `lookup` finds for each of `rows`, where `read` makes it of the
    /// entries.
    async fn of<G: Graph>(
        known: &mut Known<'_, G>,
        lookup: &Lookup,
        rows: &[Row],
        read: impl Fn(&Facts, &Entries) -> Vec<T>,
    ) -> Result<Self, Broken<G::Error>> {
        let values = compared(known, lookup, rows).await?.into_iter();
        let mut wanted: Vec<_> = values
            .map(|values| Where::of(lookup.index.shelf(None), lookup, values))
            .collect();
        let stretches: BTreeSet<_> = wanted
            .iter()
            .filter_map(|wanted| match wanted {
                Where::There(stretch) => Some(stretch.clone()),
                Where::Nowhere | Where::Everywhere => None,
            })
            .collect();
        let stretches: Vec<_> = stretches.into_iter().collect();
        let mut found = Vec::new();
        if !stretches.is_empty() {
            let (graph, _) = known.parts();
            let listing = graph.listing(&stretches).await.map_err(Broken::Unread)?;
            if known.facts_mut().trusts(&lookup.index, listing.mark) {
                let entries = listing.entries.iter();
                found.extend(entries.map(|entries| read(known.facts(), entries)));
            } else {
                // The graph says that it is not to go by, or no more.
                wanted.fill_with(|| Where::Everywhere);
            }
        }
        Ok(Self {
            wanted,
            stretches,
            found,
        })
    }

    /// Where each row's is, and what there is; `None` for one that is to look
    /// everywhere.
    fn each(&self) -> impl Iterator<Item = Option<&[T]>> {
        self.wanted.iter().map(|wanted| match wanted {
            Where::Nowhere => Some(&[][..]),
            Where::Everywhere => None,
            Where::There(stretch) => {
                let at = self.stretches.binary_search(stretch).ok();
                let found = at.and_then(|at| self.found.get(at));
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
    let read = |facts: &Facts, entries: &Entries| facts.told(label, index.vertices(entries));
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
    let read = |facts: &Facts, entries: &Entries| facts.told_edges(label, index.edges(entries));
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
