//! What a query has read of the graph so far, all as of one moment, so that
//! nothing is read twice.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::future::try_join;
use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_data::{Record, Value as _};
use oleaph_graph::{Ends, GlobalVertexId, Incident, Neighbors, NodeLabels};

use super::Broken;
use super::changed::{Changed, Changes, is_new};
use super::fault::Fault;
use crate::plan::{Along, Taken};
use crate::row::element::Edge;
use crate::run::graph::Graph;

/// Something to know of a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Want {
    /// Its labels.
    Labels(GlobalVertexId),
    /// What lies beside it.
    Record(GlobalVertexId),
}

/// What is known of the graph: of the vertices what was read or written, and
/// how the rest differs from what a read finds.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    labels: BTreeMap<GlobalVertexId, Vec<NodeLabel>>,
    records: BTreeMap<GlobalVertexId, Record>,
    changed: Changed,
}

impl Facts {
    /// Another vertex, which carries `labels`, ascending, and keeps `record`
    /// beside it; `None` when there are too many.
    pub(super) fn add_vertex(
        &mut self,
        labels: Vec<NodeLabel>,
        record: Record,
    ) -> Option<GlobalVertexId> {
        let vertex = self.changed.add_vertex()?;
        let _before = (
            self.labels.insert(vertex, labels),
            self.records.insert(vertex, record),
        );
        Some(vertex)
    }

    /// Another edge `ends`.
    pub(super) fn add_edge(&mut self, ends: Ends) -> Edge {
        self.changed.add_edge(ends)
    }

    /// `vertex`, whose labels are known, carries `labels` instead.
    pub(super) fn relabel(&mut self, vertex: GlobalVertexId, labels: Vec<NodeLabel>) {
        if let Some(before) = self.labels.insert(vertex, labels) {
            self.changed.relabeled(vertex, before);
        }
    }

    /// `vertex` keeps `record` beside it instead of what is known.
    pub(super) fn rewrite(&mut self, vertex: GlobalVertexId, record: Record) {
        if let Some(before) = self.records.insert(vertex, record) {
            self.changed.rewritten(vertex, before);
        }
    }

    /// `vertex` is gone.
    pub(super) fn remove_vertex(&mut self, vertex: GlobalVertexId) {
        self.changed.remove_vertex(vertex);
    }

    /// `edge` is gone.
    pub(super) fn remove_edge(&mut self, edge: Edge) {
        self.changed.remove_edge(edge);
    }

    /// Nothing, unless `vertex` is gone.
    pub(super) fn is_there(&self, vertex: GlobalVertexId) -> Result<(), Fault> {
        if self.changed.is_gone(vertex) {
            Err(Fault::Gone)
        } else {
            Ok(())
        }
    }

    /// Nothing, unless `edge` is gone.
    pub(super) fn is_linked(&self, edge: Edge) -> Result<(), Fault> {
        if self.changed.is_unlinked(edge) {
            Err(Fault::Gone)
        } else {
            Ok(())
        }
    }

    /// All that was changed.
    pub(super) fn changes(&self) -> Changes {
        self.changed
            .all(|vertex| self.labels(vertex), |vertex| self.record(vertex))
    }

    /// The vertices that carry `label`, or all of them without one, where
    /// the graph lists `listed`.
    pub(super) fn vertices(
        &self,
        label: Option<NodeLabel>,
        listed: Vec<GlobalVertexId>,
    ) -> Vec<GlobalVertexId> {
        let carries = |vertex: &GlobalVertexId| {
            label.is_none_or(|label| {
                let labels = self.labels(*vertex).unwrap_or_default();
                labels.contains(&label)
            })
        };
        let written = self.changed.relabeled_vertices();
        let written = written.chain(self.changed.new_vertices()).filter(carries);
        let mut vertices = listed;
        vertices.retain(|vertex| !self.changed.is_outdated(*vertex));
        vertices.extend(written);
        vertices.sort_unstable();
        vertices
    }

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
        let (found, held) = try_join(graph.read(&asks), graph.records(&records))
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

    /// The edges that a hop `along` takes, of those `taken`, from each of
    /// `vertices`.
    pub(super) async fn edges<G: Graph>(
        &self,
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
        let old: Vec<_> = vertices
            .iter()
            .copied()
            .filter(|vertex| !is_new(*vertex))
            .collect();
        let mut edges = read(graph, &old, ways, taken).await?;
        for found in edges.values_mut() {
            found.retain(|edge| !self.changed.is_unlinked(*edge));
        }
        for vertex in vertices {
            let linked = self.changed.linked(*vertex);
            let linked = linked.filter(|edge| is_taken(edge.ends(), *vertex, ways, taken));
            edges.entry(*vertex).or_default().extend(linked);
        }
        Ok(edges)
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

/// Whether a hop takes an edge `ends` from `vertex` in one of `ways`, if it
/// takes those `taken`.
fn is_taken(ends: Ends, vertex: GlobalVertexId, ways: &[Way], taken: &Taken) -> bool {
    let fits = match taken {
        Taken::Of(label) => ends.label() == *label,
        Taken::Fitting(labels) => labels.fit_edge(ends.label()),
        Taken::None => false,
    };
    let leads = |way: &Way| match way {
        Way::In | Way::Back => ends.to() == vertex,
        Way::Out => ends.from() == vertex,
    };
    fits && ways.iter().any(leads)
}

/// The edges of `graph` that a hop takes from each of `vertices` in `ways`,
/// of those `taken`.
async fn read<G: Graph>(
    graph: &G,
    vertices: &[GlobalVertexId],
    ways: &[Way],
    taken: &Taken,
) -> Result<Edges, Broken<G::Error>> {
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
        Taken::Fitting(_) => {
            let asks: Vec<_> = vertices
                .iter()
                .map(|vertex| Incident::new(*vertex, u32::MAX))
                .collect();
            for (vertex, all) in vertices
                .iter()
                .zip(graph.read(&asks).await.map_err(Broken::Unread)?)
            {
                let fits = |ends: &Ends| is_taken(*ends, *vertex, ways, taken);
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
        let nth = alike.entry((vertex, first)).or_insert(0_u64);
        edges.entry(vertex).or_default().push(Edge::new(ends, *nth));
        *nth = nth.saturating_add(1);
    }
    edges
}
