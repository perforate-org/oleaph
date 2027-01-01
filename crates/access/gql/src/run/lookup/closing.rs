//! Which of the vertices that a hop leads to have the edges that hops after it
//! want of them.
//!
//! It is told from the other ends of those edges, of which few rows have
//! different ones: their neighbors are read once, not looked for at each of
//! the places that a row is led to. Those of a vertex that another part of the
//! graph has are known if that part told of them.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::EdgeLabel;
use oleaph_graph::GlobalVertexId;
use oleaph_shares::{Full, Lease};

use crate::plan::{Along, Closing, Hop, Taken};
use crate::row::Row;
use crate::row::element::Edge;
use crate::run::Broken;
use crate::run::facts::Facts;
use crate::run::facts::afar::{Afar, MOST_FOR_A_ROW, Side};
use crate::run::facts::changed::is_new;
use crate::run::graph::{Distance, Graph};

/// How many edges of a vertex are read at most for each place that is looked
/// for among them. To look for one at the graph, once there is a row for it,
/// costs about as much as to read a few dozen.
pub(in crate::run) const MOST_FOR_EACH: usize = 16;

/// How many neighbors are read at most in one go to be told of elsewhere.
const MOST_TOLD: usize = if cfg!(test) { 256 } else { 1 << 16 };

/// The neighbors of some vertices, ascending.
type Neighbors = BTreeMap<GlobalVertexId, Vec<GlobalVertexId>>;

/// Where rows may be led to.
#[derive(Debug)]
pub(super) struct Closed<'f> {
    /// What the hop wants, and the neighbors that the vertices in its place
    /// have, of those that are read here: it wants one of them.
    by: Vec<(Closing, Neighbors)>,
    /// What is known of the others.
    afar: &'f Afar,
    /// What these neighbors take, for as long as they are held.
    lease: Lease,
}

/// Where one row may be led to.
#[derive(Debug)]
pub(super) struct Ends<'c>(Vec<&'c [GlobalVertexId]>);

impl<'f> Closed<'f> {
    /// Where `hop` may lead `rows`, each here with the number of places it
    /// leads it to. Only what is worth its reading is known.
    pub(super) async fn of<G: Graph>(
        (graph, facts): (&G, &'f Facts),
        hop: &Hop,
        rows: impl Iterator<Item = (&Row, usize)> + Clone,
    ) -> Result<Self, Broken<G::Error>> {
        let afar = facts.afar();
        let (by, lease) = (Vec::new(), facts.lease());
        let mut closed = Self { by, afar, lease };
        // From afar, a look at how many edges there are costs a trip.
        if matches!(G::DISTANCE, Distance::Far) {
            return Ok(closed);
        }
        for closing in &hop.closing {
            let places = rows.clone().filter_map(|(row, places)| {
                let most = places.saturating_mul(MOST_FOR_EACH);
                Some((row.held(closing.with).vertex()?, most))
            });
            let taken = (closing.along, closing.label);
            let few = few(graph, taken, (places, usize::MAX)).await;
            let (near, taking) = neighbors((graph, facts), taken, &few).await?;
            closed.lease.add(taking.bytes())?;
            closed.by.push((*closing, near));
        }
        Ok(closed)
    }

    /// Where `row` may be led to.
    pub(super) fn from(&self, row: &Row) -> Ends<'_> {
        let ends = self.by.iter().filter_map(|(closing, neighbors)| {
            let vertex = row.held(closing.with).vertex()?;
            let read = neighbors.get(&vertex).map(Vec::as_slice);
            read.or_else(|| self.afar.ends(&Side::of(closing, vertex)))
        });
        Ends(ends.collect())
    }
}

/// As [`Run::ends`](crate::run::Run::ends).
pub(in crate::run) async fn ends<G: Graph>(
    (graph, facts): (&G, &Facts),
    sides: &BTreeMap<Side, usize>,
) -> Result<Vec<(Side, Vec<GlobalVertexId>)>, Broken<G::Error>> {
    let mut alike: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (side, rows) in sides {
        let most = rows.saturating_mul(MOST_FOR_A_ROW);
        let places = alike.entry((side.along, side.label)).or_default();
        places.push((side.vertex, most));
    }
    let mut found = Vec::new();
    let mut left = MOST_TOLD;
    for (taken, places) in alike {
        let few = few(graph, taken, (places.into_iter(), left)).await;
        let (neighbors, _lease) = neighbors((graph, facts), taken, &few).await?;
        let (along, label) = taken;
        for (vertex, ends) in neighbors {
            left = left.saturating_sub(ends.len());
            let side = Side {
                vertex,
                along,
                label,
            };
            found.push((side, ends));
        }
    }
    Ok(found)
}

/// The neighbors of `vertices` by the edges of a label, taken `along`, and what
/// counts them.
async fn neighbors<G: Graph>(
    (graph, facts): (&G, &Facts),
    (along, label): (Along, EdgeLabel),
    vertices: &BTreeSet<GlobalVertexId>,
) -> Result<(Neighbors, Lease), Broken<G::Error>> {
    let taken = Taken::Of(label);
    let edges = facts.edges(graph, vertices, along, &taken).await?;
    let mut lease = facts.lease();
    let neighbors = edges.iter().map(|(vertex, theirs)| {
        let others = others(*vertex, theirs);
        lease.add(size_of_val(others.as_slice()))?;
        Ok((*vertex, others))
    });
    let neighbors = neighbors.collect::<Result<_, Full>>()?;
    Ok((neighbors, lease))
}

impl Ends<'_> {
    /// Whether `end` may be one, as far as it is known.
    pub(super) fn have(&self, end: GlobalVertexId) -> bool {
        self.0.iter().all(|ends| ends.binary_search(&end).is_ok())
    }
}

/// The other ends of `edges`, those of `vertex`, ascending. That of a loop is
/// the vertex itself.
fn others(vertex: GlobalVertexId, edges: &[Edge]) -> Vec<GlobalVertexId> {
    let ends = edges.iter().map(|edge| {
        if edge.from() == vertex {
            edge.to()
        } else {
            edge.from()
        }
    });
    let mut others: Vec<_> = ends.collect();
    others.sort_unstable();
    others
}

/// Those of the vertices in `places` that have few edges of a label, taken
/// `along`: no more than what is beside it there, all of it together, and with
/// those before it no more than `all`.
async fn few<G: Graph>(
    graph: &G,
    (along, label): (Along, EdgeLabel),
    (places, mut all): (impl Iterator<Item = (GlobalVertexId, usize)>, usize),
) -> BTreeSet<GlobalVertexId> {
    let mut most: BTreeMap<_, usize> = BTreeMap::new();
    for (vertex, more) in places.filter(|(vertex, _)| is_read(graph, *vertex)) {
        let sum = most.entry(vertex).or_default();
        *sum = sum.saturating_add(more);
    }
    let vertices = most.keys().copied().collect();
    // The rows are right without it: the hop that wants the edges looks for
    // them itself, and says what is wrong, if it still is.
    let degrees = Facts::degrees(graph, &vertices, along, &Taken::Of(label)).await;
    let degrees = degrees.unwrap_or_default().into_iter();
    let few = degrees.filter(|(vertex, degree)| {
        let most = most.get(vertex).copied().unwrap_or_default();
        let fit = usize::try_from(*degree).ok().filter(|fit| *fit <= most);
        let left = fit.and_then(|fit| all.checked_sub(fit));
        all = left.unwrap_or(all);
        left.is_some()
    });
    few.map(|(vertex, _)| vertex).collect()
}

/// Whether the edges of `vertex` can be read from `graph`, as far as that is
/// told without a look.
fn is_read<G: Graph>(graph: &G, vertex: GlobalVertexId) -> bool {
    !is_new(vertex) && graph.has(vertex.vgp())
}
