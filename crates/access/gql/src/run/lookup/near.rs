//! The edges of a vertex, found by the values that an index beside it has of
//! them.

use std::collections::BTreeMap;

use oleaph_codec::Order;
use oleaph_graph::GlobalVertexId;
use oleaph_shares::Lease;

use super::{Entries, Entry, Where, places};
use crate::catalog::index::entry::Stretch;
use crate::catalog::index::readable::Readable;
use crate::plan::looking::Lookup;
use crate::plan::{Along, Hop, Taken};
use crate::row::Row;
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::facts::changed::is_new;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::graph::{Graph, Page};
use crate::run::lookup::walk::{self, by_edge};

/// Entries of an index by where they were looked for, and how many of them.
pub(super) struct Held {
    read: BTreeMap<(Stretch, u32), Vec<Entry>>,
    /// What they take, for as long as they are held.
    _lease: Lease,
}

impl Held {
    /// Those in `stretch`, no more than `most`.
    pub(super) fn get(&self, stretch: &Stretch, most: u32) -> &Entries {
        let held = self.read.get(&(stretch.clone(), most));
        held.map_or(&[], Vec::as_slice)
    }
}

/// A row for each way that `hop` takes an edge from the vertex of one of
/// `rows` that an index beside it tells of as `lookup` says, and maybe others.
pub(in crate::run) async fn near<G: Graph>(
    known: &mut Known<'_, G>,
    hop: &Hop,
    lookup: &Lookup,
    rows: &[Row],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let Taken::Of(label) = hop.taken else {
        return Ok(Vec::new());
    };
    let index = &lookup.index;
    let shelf = |row: &Row| index.shelf(row.held(hop.from).vertex());
    let wanted = places(known, lookup, rows, shelf).await?;
    let mut looks = Vec::with_capacity(rows.len());
    let mut pages = Vec::new();
    for (row, place) in rows.iter().zip(wanted) {
        // A row whose vertex is NULL leads nowhere.
        let Some(vertex) = row.held(hop.from).vertex() else {
            continue;
        };
        // Nothing tells of the edges of a vertex that is not there yet.
        if let Where::There(stretches) = &place
            && !is_new(vertex)
        {
            let each = stretches.iter().cloned();
            pages.extend(each.map(|one| page(vertex, one, Order::Ascending, u32::MAX)));
        }
        looks.push((row, vertex, place));
    }
    let held = held(known, index, pages).await?;
    let (mut found, mut others) = (known.facts().gather(), Vec::new());
    for (row, vertex, place) in looks {
        let stretches = match place {
            Where::Nowhere => continue,
            Where::There(stretches) => stretches,
            // No index beside a vertex has contents.
            Where::Within(_) | Where::Everywhere => {
                others.push(row.clone());
                continue;
            }
        };
        let Some(held) = &held else {
            others.push(row.clone());
            continue;
        };
        let told = stretches.iter().map(|one| held.get(one, u32::MAX));
        let told = told.flat_map(|entries| index.edges(entries));
        let edges = known.facts().told_edges(label, told).into_iter();
        // One that was written may be another vertex's.
        let edges = edges.filter(|edge| takes(hop, *edge, vertex));
        found.add(edges.flat_map(|edge| by_edge(hop, row, edge)))?;
    }
    found.add(walk::hop(known, hop, &others).await?)?;
    Ok(found.done())
}

/// The page of `most` entries in `stretch`, which are of the edges of
/// `vertex`.
pub(super) const fn page(
    vertex: GlobalVertexId,
    stretch: Stretch,
    order: Order,
    most: u32,
) -> Page {
    Page {
        partition: vertex.vgp(),
        stretch,
        order,
        most,
    }
}

/// What there is in each of `pages`, which are of `index`; `None` when the
/// graph says that it is not to go by.
pub(super) async fn held<G: Graph>(
    known: &mut Known<'_, G>,
    index: &Readable,
    pages: Vec<Page>,
) -> Result<Option<Held>, Broken<G::Error>> {
    let pages: BTreeMap<_, _> = pages
        .into_iter()
        .map(|page| ((page.stretch.clone(), page.most), page))
        .collect();
    let (wanted, pages): (Vec<_>, Vec<_>) = pages.into_iter().unzip();
    if pages.is_empty() {
        return Ok(Some(Held {
            read: BTreeMap::new(),
            _lease: known.facts().lease(),
        }));
    }
    let (graph, _) = known.parts();
    let found = graph.paged(&pages).await.map_err(Broken::Unread)?;
    let facts = known.facts_mut();
    let mut is_whole = true;
    for page in &found {
        // Each has something to say of the graph.
        is_whole &= facts.trusts(index, page.mark);
    }
    if !is_whole {
        return Ok(None);
    }
    let bytes = found.iter().map(|page| Weigh::weigh_all(&page.entries));
    let lease = facts.take(bytes.fold(0, usize::saturating_add))?;
    let entries = found.into_iter().map(|page| page.entries);
    Ok(Some(Held {
        read: wanted.into_iter().zip(entries).collect(),
        _lease: lease,
    }))
}

/// Whether `hop` takes `edge` from `vertex`, one way.
fn takes(hop: &Hop, edge: Edge, vertex: GlobalVertexId) -> bool {
    match hop.along {
        Along::Out => edge.from() == vertex,
        Along::In => edge.to() == vertex,
        Along::Either | Along::Neither => false,
    }
}
