//! The shortest walks between vertices of rows.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures_util::future::try_join;
use leaph_gql_planner::plan::PathEnds;
use oleaph_graph::GlobalVertexId;
use oleaph_paths::{Held, Kept, Ring, Shortest, Side, Taking as Taken};
use oleaph_shares::{Full, Lease};

use super::walks::walked;
use crate::plan::{Along, Chosen, Hop, Landing, Once, Walks};
use crate::row::Row;
use crate::row::element::{Edge, Walk};
use crate::run::Broken;
use crate::run::facts::Facts;
use crate::run::facts::gathered::{Excess, MOST_ROWS, is_within_bounds};
use crate::run::graph::Graph;

/// The edges that lead on from each vertex, and where to.
pub(super) type Lead = HashMap<GlobalVertexId, Vec<Step>>;

/// An edge, and the vertex at one end of it.
type Step = (Edge, GlobalVertexId);

/// Where walks begin and end.
pub(super) type Ends = (GlobalVertexId, GlobalVertexId);

/// A row for each of `walks`, which are the shortest, that `hop` takes from the
/// vertex beside one of `starts` to the one that the row wants, or to any.
pub(super) async fn shortest<G: Graph>(
    source: (&G, &Facts),
    (hop, walks): (&Hop, &Walks),
    starts: &[(&Row, GlobalVertexId)],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let kept = kept(walks);
    let aim = |start: &(&Row, GlobalVertexId)| goal(hop, start);
    let search = match hop.to {
        Landing::Meet(_) => {
            let ends = starts.iter().filter_map(aim);
            Shortest::new(ends.filter(|ends| !is_ring(walks, *ends)), kept, walks.most)
        }
        Landing::Fill(_) => {
            let starts = starts.iter().map(|(_, start)| *start);
            Shortest::around(starts, kept, walks.most)
        }
    };
    let (search, _lease) = searched(source, hop, search).await?;
    let roots = starts.iter().filter(|start| {
        let end = aim(start).unwrap_or((start.1, start.1));
        is_ring(walks, end) && walks.once != Once::Vertices(PathEnds::Apart)
    });
    let roots: BTreeSet<_> = roots.map(|(_, root)| *root).collect();
    let (mut rings, mut leases) = (BTreeMap::new(), Vec::new());
    for root in roots {
        let (ring, lease) = ring(source, (hop, walks), (root, kept)).await?;
        let _none = rings.insert(root, ring);
        leases.push(lease);
    }
    let ways = |between: Ends, most| {
        if is_ring(walks, between) {
            let ring = rings.get(&between.0);
            ring.map(|ring| ring.ways(most)).unwrap_or_default()
        } else {
            search.ways(between, most)
        }
    };
    let reached = |start| search.reached(start);
    Ok(rows(source.1, (hop, walks), starts, (reached, ways))?)
}

/// How many of `walks` that are as good are wanted.
pub(super) const fn kept(walks: &Walks) -> Kept {
    match walks.chosen {
        Chosen::Paths(_) => Kept::One,
        Chosen::All | Chosen::Lengths(_) => Kept::All,
    }
}

/// Where `hop` is to lead one of its starts, if the row beside it says so.
pub(super) fn goal(hop: &Hop, (row, start): &(&Row, GlobalVertexId)) -> Option<Ends> {
    match hop.to {
        Landing::Meet(slot) => row.held(slot).vertex().map(|end| (*start, end)),
        Landing::Fill(_) => None,
    }
}

/// A row for each of `walks` that `hop` takes from one of `starts`, where a search tells which
/// vertices it `reached` from one and the `ways` between two, no more than a number.
pub(super) fn rows(
    facts: &Facts,
    (hop, walks): (&Hop, &Walks),
    starts: &[(&Row, GlobalVertexId)],
    (reached, ways): (
        impl Fn(GlobalVertexId) -> Vec<GlobalVertexId>,
        impl Fn(Ends, usize) -> Vec<Vec<Edge>>,
    ),
) -> Result<Vec<Row>, Excess> {
    let mut found = facts.gather();
    for start in starts {
        let aims = match hop.to {
            Landing::Meet(_) => goal(hop, start).into_iter().collect(),
            Landing::Fill(_) => {
                let reached = reached(start.1).into_iter();
                reached.map(|end| (start.1, end)).collect::<Vec<_>>()
            }
        };
        for ends in aims {
            let taken = ways(ends, MOST_ROWS.saturating_add(1)).into_iter();
            let begun = || Walk::at(ends.0);
            let taken = taken.filter_map(|way| way.into_iter().try_fold(begun(), Walk::then));
            found.add(taken.filter_map(|walk| walked(hop, walks, start.0, &walk)))?;
        }
    }
    Ok(found.done())
}

/// Whether one of `walks` between `ends` comes back to where it began.
pub(super) fn is_ring(walks: &Walks, (start, end): Ends) -> bool {
    start == end && walks.least > 0
}

/// Has `lease` count what a search holds, if it may hold so much.
pub(super) fn hold<E>(lease: &mut Lease, held: Held) -> Result<(), Broken<E>> {
    if !is_within_bounds(held.vertices()) {
        return Err(Broken::TooMany);
    }
    Ok(lease.hold(held.bytes())?)
}

/// `search` once it is over, and what counts it.
async fn searched<G: Graph>(
    source: (&G, &Facts),
    hop: &Hop,
    mut search: Shortest<GlobalVertexId, Edge>,
) -> Result<(Shortest<GlobalVertexId, Edge>, Lease), Broken<G::Error>> {
    let mut lease = source.1.lease();
    loop {
        if search.is_over() {
            return Ok((search, lease));
        }
        let (begin, end) = (search.wanted(Side::Begin), search.wanted(Side::End));
        let ((begin, _begin), (end, _end)) = try_join(
            lead(source, (hop, hop.along), &begin),
            lead(source, (hop, hop.along.back()), &end),
        )
        .await?;
        search.found(&begin, &end, |held| hold(&mut lease, held))?;
    }
}

/// Which edges one of `walks` that `hop` takes back to where it began may take.
pub(super) fn back(hop: &Hop, walks: &Walks) -> Taken {
    match hop.along {
        // The others may go back the way they came.
        Along::Either if walks.once == Once::Edges => Taken::EitherWay,
        Along::Out | Along::In | Along::Neither | Along::Either => Taken::OneWay,
    }
}

/// The shortest of `walks` that lead from `root` back to it, and what counts
/// them.
async fn ring<G: Graph>(
    source: (&G, &Facts),
    (hop, walks): (&Hop, &Walks),
    (root, kept): (GlobalVertexId, Kept),
) -> Result<(Ring<GlobalVertexId, Edge>, Lease), Broken<G::Error>> {
    let taken = back(hop, walks);
    let mut ring = Ring::new(root, taken, kept, walks.most);
    let mut lease = source.1.lease();
    loop {
        let wanted: BTreeSet<_> = ring.wanted().collect();
        if wanted.is_empty() {
            return Ok((ring, lease));
        }
        let (lead, _lead) = lead(source, (hop, hop.along), &wanted).await?;
        ring.found(&lead);
        hold(&mut lease, ring.held())?;
    }
}

/// The edges that a hop like `hop`, but `along` that way, takes from each of
/// `vertices`, and what counts them.
pub(super) async fn lead<G: Graph>(
    (graph, facts): (&G, &Facts),
    (hop, along): (&Hop, Along),
    vertices: &BTreeSet<GlobalVertexId>,
) -> Result<(Lead, Lease), Broken<G::Error>> {
    let mut lease = facts.lease();
    if vertices.is_empty() {
        return Ok((Lead::new(), lease));
    }
    let edges = facts.edges(graph, vertices, along, &hop.taken).await?;
    let (edges, _edges) = edges.by_each();
    let lead = edges.map(|(vertex, edges)| {
        let bytes = edges.len().saturating_mul(size_of::<Step>());
        lease.add(bytes.saturating_add(size_of::<(GlobalVertexId, Vec<Step>)>()))?;
        // Most have few, for which one that grows has too much room.
        let mut steps = Vec::with_capacity(edges.len());
        steps.extend(edges.into_iter().filter_map(|edge| {
            let mut ways = along.ways((edge.from(), edge.to()));
            let (_, far) = ways.find(|(near, _)| *near == vertex)?;
            Some((edge, far))
        }));
        Ok((vertex, steps))
    });
    let lead = lead.collect::<Result<_, Full>>()?;
    Ok((lead, lease))
}
