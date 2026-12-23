//! What a query has read of the graph so far, all as of one moment, so that
//! nothing is read twice.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_data::{Beside, NodeId, Record, Value as _};
use oleaph_graph::{Ends, GlobalVertexId, Incident, Neighbors, NodeLabels};

use super::Broken;
use crate::element::Edge;
use crate::graph::Graph;
use crate::plan::{Along, Taken};

/// Something to know of a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Want {
    /// Its labels.
    Labels(GlobalVertexId),
    /// What lies beside it.
    Record(GlobalVertexId),
}

/// What is known of the vertices.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    labels: BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
    records: BTreeMap<GlobalVertexId, Record>,
}

/// The node that keys name as `vertex`.
const fn node(vertex: GlobalVertexId) -> NodeId {
    let [_, _, high, low, number @ ..] = vertex.to_bits().to_be_bytes();
    NodeId::new(u16::from_be_bytes([high, low]), u32::from_be_bytes(number))
}

impl Facts {
    /// The labels of `vertex`, if they are known.
    pub(super) fn labels(&self, vertex: GlobalVertexId) -> Option<&[NodeLabel]> {
        self.labels.get(&vertex).map(Vec::as_slice)
    }

    /// What lies beside `vertex`, if it is known.
    pub(super) fn record(&self, vertex: GlobalVertexId) -> Option<&Record> {
        self.records.get(&vertex)
    }

    /// Reads `missing` from `graph`, all at once.
    pub(super) async fn read<G: Graph>(
        &mut self,
        graph: &G,
        missing: BTreeSet<Want>,
    ) -> Result<(), Broken<G::Error>> {
        let (mut labels, mut records) = (Vec::new(), Vec::new());
        for want in missing {
            match want {
                Want::Labels(vertex) => labels.push(vertex),
                Want::Record(vertex) => records.push(vertex),
            }
        }
        let asks: Vec<_> = labels.iter().copied().map(NodeLabels::new).collect();
        let beside = Beside::records();
        let keys: Vec<_> = records
            .iter()
            .map(|vertex| beside.key(node(*vertex)))
            .collect();
        let (found, held) = try_join(graph.read(&asks), graph.values(keys))
            .await
            .map_err(Broken::Unread)?;
        for (vertex, carried) in labels.into_iter().zip(found) {
            let _none = self.labels.insert(vertex, carried?);
        }
        for (vertex, bytes) in records.into_iter().zip(held) {
            let record = bytes.map_or_else(|| Ok(Record::default()), Record::from_bytes);
            let _none = self.records.insert(vertex, record?);
        }
        Ok(())
    }
}

/// One way to take an edge.
#[derive(Debug, Clone, Copy)]
enum Way {
    Out,
    In,
    /// In, but for a loop: it is taken the other way already.
    Back,
}

impl Way {
    /// It, as the graph says it.
    const fn direction(self) -> Direction {
        match self {
            Self::Out => Direction::Outgoing,
            Self::In | Self::Back => Direction::Incoming,
        }
    }

    /// The edge it takes from `vertex` to `other`, of `label`.
    fn edge(self, vertex: GlobalVertexId, label: EdgeLabel, other: GlobalVertexId) -> Option<Ends> {
        match self {
            Self::Out => Some(Ends::new(vertex, label, other)),
            Self::In => Some(Ends::new(other, label, vertex)),
            Self::Back => (other != vertex).then(|| Ends::new(other, label, vertex)),
        }
    }
}

/// The edges a hop takes from each vertex.
pub(super) type Edges = BTreeMap<GlobalVertexId, Vec<Edge>>;

/// The edges that a hop `along` takes, of those `taken`, from each of
/// `vertices`.
pub(super) async fn edges<G: Graph>(
    graph: &G,
    vertices: &BTreeSet<GlobalVertexId>,
    along: Along,
    taken: &Taken,
) -> Result<Edges, Broken<G::Error>> {
    let ways: &[Way] = match along {
        Along::Out => &[Way::Out],
        Along::In => &[Way::In],
        Along::Either => &[Way::Out, Way::Back],
        Along::Neither => &[],
    };
    let mut found = Vec::new();
    match taken {
        Taken::None => {}
        Taken::Of(label) => {
            let sides = vertices
                .iter()
                .flat_map(|vertex| ways.iter().map(move |way| (*vertex, *way)));
            let sides: Vec<_> = sides.collect();
            let asks: Vec<_> = sides
                .iter()
                .map(|(vertex, way)| Neighbors::new(*vertex, *label, way.direction()))
                .collect();
            for ((vertex, way), others) in sides
                .into_iter()
                .zip(graph.read(&asks).await.map_err(Broken::Unread)?)
            {
                let others = others?.into_iter();
                found.extend(
                    others.filter_map(|other| Some((vertex, way.edge(vertex, *label, other)?))),
                );
            }
        }
        Taken::Fitting(labels) => {
            let asks: Vec<_> = vertices
                .iter()
                .map(|vertex| Incident::new(*vertex, u32::MAX))
                .collect();
            for (vertex, all) in vertices
                .iter()
                .zip(graph.read(&asks).await.map_err(Broken::Unread)?)
            {
                let fits = |ends: &Ends| {
                    let is_taken = |way: &Way| match way {
                        Way::In | Way::Back => ends.to() == *vertex,
                        Way::Out => ends.from() == *vertex,
                    };
                    labels.fit_edge(ends.label()) && ways.iter().any(is_taken)
                };
                found.extend(all?.into_iter().filter(fits).map(|ends| (*vertex, ends)));
            }
        }
    }
    Ok(numbered(found))
}

/// `found` by the vertex that each was taken from, and those alike told
/// apart by a number.
fn numbered(found: Vec<(GlobalVertexId, Ends)>) -> Edges {
    let mut alike = BTreeMap::new();
    let mut edges = Edges::new();
    for (vertex, ends) in found {
        let first = Edge::new(ends, 0);
        let nth = alike.entry((vertex, first)).or_insert(0_usize);
        edges.entry(vertex).or_default().push(Edge::new(ends, *nth));
        *nth = nth.saturating_add(1);
    }
    edges
}
