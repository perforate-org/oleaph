//! The edges of a vertex, found by the values that an index beside it has of
//! them.

use std::collections::BTreeMap;

use oleaph_codec::Order;
use oleaph_graph::GlobalVertexId;

use super::{Entries, Entry, Where, compared};
use crate::catalog::index::entry::Stretch;
use crate::catalog::index::readable::Readable;
use crate::plan::{Along, Hop, Lookup, Taken};
use crate::row::Row;
use crate::row::element::{Edge, Element};
use crate::run::facts::changed::is_new;
use crate::run::graph::{Graph, Page};
use crate::run::known::Known;
use crate::run::lookup::walk::{self, by_edge};
use crate::run::{Broken, within_bounds};

/// Entries of an index by where they were looked for, and how many of them.
pub(super) struct Held(BTreeMap<(Stretch, u32), Vec<Entry>>);

impl Held {
    /// Those in `stretch`, no more than `most`.
    pub(super) fn get(&self, stretch: &Stretch, most: u32) -> &Entries {
        let held = self.0.get(&(stretch.clone(), most));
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
    let wanted = compared(known, lookup, rows).await?;
    let mut looks = Vec::with_capacity(rows.len());
    let mut pages = Vec::new();
    for (row, values) in rows.iter().zip(wanted) {
        // A row whose vertex is NULL leads nowhere.
        let Some(vertex) = Element::node(row.get(hop.from)) else {
            continue;
        };
        let place = Where::of(index.shelf(Some(vertex)), lookup, values);
        // Nothing tells of the edges of a vertex that is not there yet.
        if let Where::There(stretch) = &place
            && !is_new(vertex)
        {
            pages.push(page(vertex, stretch.clone(), Order::Ascending, u32::MAX));
        }
        looks.push((row, vertex, place));
    }
    let held = held(known, index, pages).await?;
    let (mut found, mut others) = (Vec::new(), Vec::new());
    for (row, vertex, place) in looks {
        let stretch = match place {
            Where::Nowhere => continue,
            Where::There(stretch) => stretch,
            Where::Everywhere => {
                others.push(row.clone());
                continue;
            }
        };
        let Some(held) = &held else {
            others.push(row.clone());
            continue;
        };
        let told = index.edges(held.get(&stretch, u32::MAX));
        let edges = known.facts().told_edges(label, told).into_iter();
        // One that was written may be another vertex's.
        let edges = edges.filter(|edge| takes(hop, *edge, vertex));
        found.extend(edges.flat_map(|edge| by_edge(hop, row, edge)));
        found = within_bounds(found)?;
    }
    found.extend(walk::hop(known, hop, &others).await?);
    Ok(found)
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
        return Ok(Some(Held(BTreeMap::new())));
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
    let entries = found.into_iter().map(|page| page.entries);
    Ok(Some(Held(wanted.into_iter().zip(entries).collect())))
}

/// Whether `hop` takes `edge` from `vertex`, one way.
fn takes(hop: &Hop, edge: Edge, vertex: GlobalVertexId) -> bool {
    match hop.along {
        Along::Out => edge.from() == vertex,
        Along::In => edge.to() == vertex,
        Along::Either | Along::Neither => false,
    }
}
