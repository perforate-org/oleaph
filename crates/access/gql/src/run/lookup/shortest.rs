//! The shortest walks between vertices of rows.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures_util::future::try_join;
use oleaph_graph::GlobalVertexId;
use oleaph_paths::{Kept, Ring, Shortest, Side, Taking as Taken};

use super::trail::{Taking, longer, walked, ways};
use crate::plan::{Along, Chosen, Hop, Landing, Repeats, Walks};
use crate::row::Row;
use crate::row::element::{Edge, Walk};
use crate::run::facts::Facts;
use crate::run::graph::Graph;
use crate::run::{Broken, MOST_ROWS, is_within_bounds, within_bounds};

/// The edges that lead on from each vertex, and where to.
type Lead = HashMap<GlobalVertexId, Vec<(Edge, GlobalVertexId)>>;

/// Where walks begin and end.
type Ends = (GlobalVertexId, GlobalVertexId);

/// A row for each of the `chosen` of the `walks` that `hop` takes from the
/// vertex beside one of `starts` to the one that the row wants, or to any.
pub(super) async fn shortest<G: Graph>(
    source: (&G, &Facts),
    (hop, walks, chosen): (&Hop, &Walks, Chosen),
    starts: &[(&Row, GlobalVertexId)],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let kept = match chosen {
        Chosen::One if walks.least <= 1 => Kept::One,
        Chosen::All if walks.least <= 1 => Kept::All,
        Chosen::One | Chosen::All | Chosen::First(_) | Chosen::Lengths(_) => {
            return listed(source, (hop, walks, chosen), starts).await;
        }
    };
    let aim = |(row, start): &(&Row, GlobalVertexId)| match hop.to {
        Landing::Meet(slot) => row.held(slot).vertex().map(|end| (*start, end)),
        Landing::Fill(_) => None,
    };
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
    let search = searched(source, hop, search).await?;
    let roots = starts.iter().filter(|start| {
        let end = aim(start).unwrap_or((start.1, start.1));
        is_ring(walks, end)
    });
    let roots: BTreeSet<_> = roots.map(|(_, root)| *root).collect();
    let mut rings = BTreeMap::new();
    for root in roots {
        let ring = ring(source, (hop, walks), (root, kept)).await?;
        let _none = rings.insert(root, ring);
    }
    let ways = |between: Ends| {
        let most = MOST_ROWS.saturating_add(1);
        let ring = rings.get(&between.0).filter(|_| is_ring(walks, between));
        ring.map_or_else(|| search.ways(between, most), |ring| ring.ways(most))
    };
    let mut found = Vec::new();
    for start in starts {
        let aims = match hop.to {
            Landing::Meet(_) => aim(start).into_iter().collect(),
            Landing::Fill(_) => {
                let reached = search.reached(start.1).into_iter();
                reached.map(|end| (start.1, end)).collect::<Vec<_>>()
            }
        };
        for ends in aims {
            let taken = ways(ends).into_iter();
            let taken = taken.map(|way| Walk::through(ends.0, way));
            found.extend(taken.filter_map(|walk| walked(hop, walks, start.0, &walk)));
            found = within_bounds(found)?;
        }
    }
    Ok(found)
}

/// Whether one of `walks` between `ends` comes back to where it began.
fn is_ring(walks: &Walks, (start, end): Ends) -> bool {
    start == end && walks.least > 0
}

/// `search` once it is over.
async fn searched<G: Graph>(
    source: (&G, &Facts),
    hop: &Hop,
    mut search: Shortest<GlobalVertexId, Edge>,
) -> Result<Shortest<GlobalVertexId, Edge>, Broken<G::Error>> {
    loop {
        if search.is_over() {
            return Ok(search);
        }
        let (begin, end) = (search.wanted(Side::Begin), search.wanted(Side::End));
        let (begin, end) = try_join(
            lead(source, (hop, hop.along), &begin),
            lead(source, (hop, hop.along.back()), &end),
        )
        .await?;
        search.found(&begin, &end);
        if !is_within_bounds(search.held()) {
            return Err(Broken::TooMany);
        }
    }
}

/// The shortest of `walks` that lead from `root` back to it.
async fn ring<G: Graph>(
    source: (&G, &Facts),
    (hop, walks): (&Hop, &Walks),
    (root, kept): (GlobalVertexId, Kept),
) -> Result<Ring<GlobalVertexId, Edge>, Broken<G::Error>> {
    let taken = match hop.along {
        Along::Out | Along::In | Along::Neither => Taken::OneWay,
        Along::Either => Taken::EitherWay,
    };
    let mut ring = Ring::new(root, taken, kept, walks.most);
    loop {
        let wanted: BTreeSet<_> = ring.wanted().collect();
        if wanted.is_empty() {
            return Ok(ring);
        }
        ring.found(&lead(source, (hop, hop.along), &wanted).await?);
        if !is_within_bounds(ring.held()) {
            return Err(Broken::TooMany);
        }
    }
}

/// The edges that a hop like `hop`, but `along` that way, takes from each of
/// `vertices`.
async fn lead<G: Graph>(
    (graph, facts): (&G, &Facts),
    (hop, along): (&Hop, Along),
    vertices: &BTreeSet<GlobalVertexId>,
) -> Result<Lead, Broken<G::Error>> {
    if vertices.is_empty() {
        return Ok(Lead::new());
    }
    let edges = facts.edges(graph, vertices, along, &hop.taken).await?;
    let lead = edges.into_iter().map(|(vertex, edges)| {
        let steps = edges.into_iter().filter_map(|edge| {
            let mut ways = ways(along, edge);
            let (_, far) = ways.find(|(near, _)| *near == vertex)?;
            Some((edge, far))
        });
        (vertex, steps.collect())
    });
    Ok(lead.collect())
}

/// How many walks to a vertex a row has.
#[derive(Debug, Default)]
struct Had {
    walks: usize,
    /// Of how many lengths they are, and the last of these.
    lengths: usize,
    length: Option<usize>,
}

impl Had {
    /// Whether one more of `length`, which is no less than the last, is among
    /// the `chosen`. It is then had too.
    const fn takes(&mut self, chosen: Chosen, length: usize) -> bool {
        let lengths = match self.length {
            Some(last) if last == length => self.lengths,
            _ => self.lengths.saturating_add(1),
        };
        let is_taken = match chosen {
            Chosen::One => self.walks < 1,
            Chosen::All => lengths <= 1,
            Chosen::First(most) => self.walks < most,
            Chosen::Lengths(most) => lengths <= most,
        };
        if is_taken {
            *self = Self {
                walks: self.walks.saturating_add(1),
                lengths,
                length: Some(length),
            };
        }
        is_taken
    }
}

/// As [`shortest`], of walks that are not simply the shortest: all are gone
/// through, the short before the long.
async fn listed<G: Graph>(
    source: (&G, &Facts),
    (hop, walks, chosen): (&Hop, &Walks, Chosen),
    starts: &[(&Row, GlobalVertexId)],
) -> Result<Vec<Row>, Broken<G::Error>> {
    let mut had: HashMap<(usize, GlobalVertexId), Had> = HashMap::new();
    let mut found = Vec::new();
    let mut ahead: Vec<_> = Taking::begun(starts).collect();
    for length in 0..=walks.most.unwrap_or_default() {
        if length > 0 {
            ahead = longer(source, hop, Repeats::Dropped, &ahead).await?;
        }
        if ahead.is_empty() {
            break;
        }
        if length >= walks.least {
            let taken = ahead.iter().filter_map(|taking| {
                let ((nth, row), walk) = taking.parts();
                let taken = walked(hop, walks, row, walk)?;
                let had = had.entry((nth, walk.end())).or_default();
                had.takes(chosen, length).then_some(taken)
            });
            found.extend(taken);
            found = within_bounds(found)?;
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{Chosen, Had};

    /// Which walks are taken of those of `lengths`.
    fn taken(chosen: Chosen, lengths: &[usize]) -> Vec<usize> {
        let mut had = Had::default();
        let taken = lengths.iter().filter(|length| had.takes(chosen, **length));
        taken.copied().collect()
    }

    #[test]
    fn as_many_walks_are_taken_as_are_chosen() {
        let lengths = [2, 2, 3, 3, 5];
        assert_eq!(taken(Chosen::One, &lengths), [2]);
        assert_eq!(taken(Chosen::All, &lengths), [2, 2]);
        assert_eq!(taken(Chosen::First(3), &lengths), [2, 2, 3]);
        assert_eq!(taken(Chosen::First(0), &lengths), [0; 0]);
        assert_eq!(taken(Chosen::Lengths(2), &lengths), [2, 2, 3, 3]);
        assert_eq!(taken(Chosen::Lengths(3), &lengths), lengths);
    }
}
