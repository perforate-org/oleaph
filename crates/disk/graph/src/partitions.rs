//! The partitions a shard holds, and how a change and a read reach them.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use lara_graph::memory::{HeapMemory, Memory};
use lara_graph::{Direction, EdgeLabel, Graph, NodeId, NodeLabel, Property};

use crate::change::{Change, Ends};
use crate::id::{GlobalVertexId, Vgp};

/// The label of a ghost: a node that stands in its partition for a vertex
/// of another partition, so that an edge between the two is an edge
/// inside each. Vertices never carry it.
pub const GHOST: NodeLabel = NodeLabel::new(u16::MAX);

/// What a ghost stands for: the vertex, as [`GlobalVertexId::to_bits`].
/// Only ghosts have it.
const STANDS_FOR: Property<u64> = Property::new(0);

/// The partitions a shard holds, each its own graph on memory `M`.
///
/// An edge between vertices of two partitions is a ghost and an edge in
/// each: from the vertex to the ghost of the other end where it leaves,
/// and from the ghost of the first end to the vertex where it enters.
/// Each partition keeps, beside its graph, which node is the ghost of
/// which vertex; it is read back from the graph when the partition is
/// taken ([`Self::take`]), so a partition's bytes are all it is.
///
/// A change that fails may have made part of itself: as with the
/// key-value state, a replica whose apply failed is not applied to again.
#[derive(Debug)]
pub struct Partitions<M: Memory = HeapMemory> {
    held: BTreeMap<Vgp, Partition<M>>,
}

/// One partition: its graph and its ghosts.
#[derive(Debug)]
struct Partition<M: Memory> {
    graph: Graph<M>,
    ghosts: BTreeMap<GlobalVertexId, NodeId>,
}

/// What applying a change did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    /// The vertex it added.
    Added(GlobalVertexId),
    /// It added an edge.
    Linked,
    /// Whether it removed an edge.
    Unlinked(Removed),
}

/// Whether a removal found what it removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Removed {
    /// It was there, and is gone.
    Gone,
    /// It was not there.
    Absent,
}

/// Why a change or a read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The partition is not held here.
    #[error("{0} is not held here")]
    Unheld(Vgp),
    /// The partition is already held here.
    #[error("{0} is already held here")]
    Held(Vgp),
    /// A vertex was given the label ghosts carry.
    #[error("the ghost label is reserved")]
    ReservedLabel,
    /// The node is a ghost, not a vertex.
    #[error("{0} is a ghost, not a vertex")]
    Ghost(GlobalVertexId),
    /// The partition's graph refused.
    #[error("{vgp}: {source}")]
    Graph {
        /// The partition.
        vgp: Vgp,
        /// What its graph said.
        source: lara_graph::Error,
    },
}

impl Partitions<HeapMemory> {
    /// Holds `vgp`, empty, in memory.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when it is already held.
    pub fn hold_new(&mut self, vgp: Vgp) -> Result<(), Error> {
        self.take(vgp, Graph::new())
    }
}

impl<M: Memory> Default for Partitions<M> {
    fn default() -> Self {
        Self {
            held: BTreeMap::new(),
        }
    }
}

impl<M: Memory> Partitions<M> {
    /// Holds `vgp`, whose graph is `graph`.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when it is already held, [`Error::Graph`] when a
    /// ghost's vertex cannot be read back.
    pub fn take(&mut self, vgp: Vgp, graph: Graph<M>) -> Result<(), Error> {
        let Entry::Vacant(place) = self.held.entry(vgp) else {
            return Err(Error::Held(vgp));
        };
        let mut ghosts = BTreeMap::new();
        for node in graph.nodes_with_label(GHOST) {
            let bits = graph
                .property(node, STANDS_FOR)
                .map_err(|source| Error::Graph { vgp, source })?;
            if let Some(vertex) = bits.and_then(GlobalVertexId::from_bits) {
                let _: Option<NodeId> = ghosts.insert(vertex, node);
            }
        }
        let _: &mut Partition<M> = place.insert(Partition { graph, ghosts });
        Ok(())
    }

    /// Lets go of `vgp`, handing back its graph; `None` when it is not
    /// held.
    pub fn release(&mut self, vgp: Vgp) -> Option<Graph<M>> {
        self.held.remove(&vgp).map(|partition| partition.graph)
    }

    /// The partitions held, ascending.
    pub fn held(&self) -> impl Iterator<Item = Vgp> + '_ {
        self.held.keys().copied()
    }

    /// `vgp`'s graph, to read; `None` when it is not held.
    #[must_use]
    pub fn graph(&self, vgp: Vgp) -> Option<&Graph<M>> {
        self.held.get(&vgp).map(|partition| &partition.graph)
    }

    /// Applies `change`.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] when it names a partition not held here,
    /// [`Error::ReservedLabel`] for a vertex given [`GHOST`],
    /// [`Error::Ghost`] for an edge at a ghost, and [`Error::Graph`] when a
    /// partition's graph refuses, as for an end that is not a live node.
    pub fn apply(&mut self, change: &Change) -> Result<Applied, Error> {
        match change {
            Change::AddNode { vgp, labels } => self.add_node(*vgp, labels).map(Applied::Added),
            Change::AddEdge(ends) => self.add_edge(*ends).map(|()| Applied::Linked),
            Change::RemoveEdge(ends) => self.remove_edge(*ends).map(Applied::Unlinked),
        }
    }

    /// The vertices at the other end of `vertex`'s edges of `label` in
    /// `direction`, once for each edge, in its graph's order.
    ///
    /// # Errors
    ///
    /// [`Error::Unheld`] when `vertex`'s partition is not held here,
    /// [`Error::Ghost`] when it names a ghost, and [`Error::Graph`] when
    /// it is not a node.
    pub fn neighbors(
        &self,
        vertex: GlobalVertexId,
        label: EdgeLabel,
        direction: Direction,
    ) -> Result<Vec<GlobalVertexId>, Error> {
        let vgp = vertex.vgp();
        let partition = self.held.get(&vgp).ok_or(Error::Unheld(vgp))?;
        partition.vertex(vertex)?;
        partition
            .graph
            .neighbors_directed(vertex.node(), label, direction)
            .iter()
            .map(|node| partition.resolve(vgp, node))
            .collect()
    }

    fn add_node(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<GlobalVertexId, Error> {
        if labels.contains(&GHOST) {
            return Err(Error::ReservedLabel);
        }
        let partition = self.partition(vgp)?;
        let graph = |source| Error::Graph { vgp, source };
        let node = partition.graph.add_node().map_err(graph)?;
        for &label in labels {
            let _: bool = partition.graph.add_node_label(node, label).map_err(graph)?;
        }
        Ok(GlobalVertexId::new(vgp, node))
    }

    fn add_edge(&mut self, ends: Ends) -> Result<(), Error> {
        let (from, to) = (ends.from(), ends.to());
        if from.vgp() == to.vgp() {
            let partition = self.partition(from.vgp())?;
            partition.vertex(from)?;
            partition.vertex(to)?;
            return partition
                .graph
                .add_edge(from.node(), to.node(), ends.label())
                .map_err(|source| Error::Graph {
                    vgp: from.vgp(),
                    source,
                });
        }
        // Both ends are checked before either half is made, so that a
        // refused edge leaves no ghost behind.
        self.partition(from.vgp())?.vertex(from)?;
        self.partition(to.vgp())?.vertex(to)?;
        let leaving = self.partition(from.vgp())?;
        let ghost_to = leaving.ghost(from.vgp(), to)?;
        leaving.link(from.vgp(), from.node(), ghost_to, ends.label())?;
        let entering = self.partition(to.vgp())?;
        let ghost_from = entering.ghost(to.vgp(), from)?;
        entering.link(to.vgp(), ghost_from, to.node(), ends.label())
    }

    fn remove_edge(&mut self, ends: Ends) -> Result<Removed, Error> {
        let (from, to) = (ends.from(), ends.to());
        if from.vgp() == to.vgp() {
            let partition = self.partition(from.vgp())?;
            partition.vertex(from)?;
            partition.vertex(to)?;
            let gone = partition
                .graph
                .remove_edge(from.node(), to.node(), ends.label());
            return Ok(if gone { Removed::Gone } else { Removed::Absent });
        }
        self.partition(from.vgp())?.vertex(from)?;
        self.partition(to.vgp())?.vertex(to)?;
        let leaving = self.partition(from.vgp())?;
        let Some(&ghost_to) = leaving.ghosts.get(&to) else {
            return Ok(Removed::Absent);
        };
        if !leaving
            .graph
            .remove_edge(from.node(), ghost_to, ends.label())
        {
            return Ok(Removed::Absent);
        }
        leaving.forget_if_bare(from.vgp(), to, ghost_to)?;
        // The entering half exists whenever the leaving half did: both are
        // made, and taken away, by the same change.
        let entering = self.partition(to.vgp())?;
        if let Some(&ghost_from) = entering.ghosts.get(&from) {
            let _: bool = entering
                .graph
                .remove_edge(ghost_from, to.node(), ends.label());
            entering.forget_if_bare(to.vgp(), from, ghost_from)?;
        }
        Ok(Removed::Gone)
    }

    fn partition(&mut self, vgp: Vgp) -> Result<&mut Partition<M>, Error> {
        self.held.get_mut(&vgp).ok_or(Error::Unheld(vgp))
    }
}

impl<M: Memory> Partition<M> {
    /// Checks that `vertex` is a vertex of this partition, not a ghost.
    fn vertex(&self, vertex: GlobalVertexId) -> Result<(), Error> {
        let has = self
            .graph
            .has_node_label(vertex.node(), GHOST)
            .map_err(|source| Error::Graph {
                vgp: vertex.vgp(),
                source,
            })?;
        if has {
            Err(Error::Ghost(vertex))
        } else {
            Ok(())
        }
    }

    /// The vertex `node` of this partition, `vgp`, is or stands for.
    fn resolve(&self, vgp: Vgp, node: NodeId) -> Result<GlobalVertexId, Error> {
        let bits = self
            .graph
            .property(node, STANDS_FOR)
            .map_err(|source| Error::Graph { vgp, source })?;
        Ok(bits
            .and_then(GlobalVertexId::from_bits)
            .unwrap_or_else(|| GlobalVertexId::new(vgp, node)))
    }

    /// The ghost of `vertex` in this partition, `vgp`, made if it has none.
    fn ghost(&mut self, vgp: Vgp, vertex: GlobalVertexId) -> Result<NodeId, Error> {
        if let Some(&node) = self.ghosts.get(&vertex) {
            return Ok(node);
        }
        let graph = |source| Error::Graph { vgp, source };
        let node = self.graph.add_node().map_err(graph)?;
        let _: bool = self.graph.add_node_label(node, GHOST).map_err(graph)?;
        self.graph
            .set_property(node, STANDS_FOR, vertex.to_bits())
            .map_err(graph)?;
        let _: Option<NodeId> = self.ghosts.insert(vertex, node);
        Ok(node)
    }

    fn link(&mut self, vgp: Vgp, from: NodeId, to: NodeId, label: EdgeLabel) -> Result<(), Error> {
        self.graph
            .add_edge(from, to, label)
            .map_err(|source| Error::Graph { vgp, source })
    }

    /// Takes away `ghost`, which stands for `vertex`, once it has no edges.
    fn forget_if_bare(
        &mut self,
        vgp: Vgp,
        vertex: GlobalVertexId,
        ghost: NodeId,
    ) -> Result<(), Error> {
        let bare = [Direction::Outgoing, Direction::Incoming]
            .into_iter()
            .all(|direction| self.graph.edge_labels(ghost, direction).is_empty());
        if bare {
            self.graph
                .remove_node(ghost)
                .map_err(|source| Error::Graph { vgp, source })?;
            let _: Option<NodeId> = self.ghosts.remove(&vertex);
        }
        Ok(())
    }
}
