//! The partitions a shard holds, and how a change and a read reach them.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use lara_graph::low_level::LowLevel;
use lara_graph::memory::Memory;
use lara_graph::{Direction, EdgeLabel, Graph, NodeId, NodeLabel, OpenError, Property};

pub(crate) mod chunks;
pub(crate) mod leaves;

use crate::change::{Change, Ends};
use crate::id::{GlobalVertexId, Vgp};
use crate::memory::SharedMemory;
use crate::partitions::chunks::Assembly;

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
/// A change that fails takes back what it made of itself, so it leaves
/// the partitions as they were; at most a ghost it made may stay behind,
/// bare, when taking it back fails too.
///
/// Two of them are equal when they hold the same partitions with the same
/// bytes: replicas that applied the same changes in the same order.
#[derive(Debug, Clone)]
pub struct Partitions<M: Memory = SharedMemory> {
    held: BTreeMap<Vgp, Partition<M>>,
    /// The partition part way in from its chunks, if any.
    incoming: Assembly,
}

/// One partition: its graph and its ghosts.
#[derive(Debug, Clone)]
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

impl<M: Memory + PartialEq> PartialEq for Partitions<M> {
    fn eq(&self, other: &Self) -> bool {
        // The ghosts are read from the graph, so the bytes are all there
        // is to compare.
        self.held.len() == other.held.len()
            && self
                .held
                .iter()
                .zip(&other.held)
                .all(|((a, mine), (b, theirs))| {
                    a == b
                        && LowLevel::new(&mine.graph).memory()
                            == LowLevel::new(&theirs.graph).memory()
                })
    }
}

impl<M: Memory + Eq> Eq for Partitions<M> {}

impl<M: Memory + Default> Partitions<M> {
    /// Holds `vgp`, empty.
    ///
    /// # Errors
    ///
    /// [`Error::Held`] when it is already held, [`Error::Graph`] when its
    /// memory cannot grow to hold an empty graph.
    pub fn hold_new(&mut self, vgp: Vgp) -> Result<(), Error> {
        if self.held.contains_key(&vgp) {
            return Err(Error::Held(vgp));
        }
        let graph = Graph::init(M::default()).map_err(|error| Error::Graph {
            vgp,
            source: match error {
                OpenError::Format(source) => source,
                // Empty memory is always formatted, never read.
                OpenError::NotAGraph
                | OpenError::Corrupt
                | OpenError::Damaged
                | OpenError::UnsupportedVersion(_)
                | _ => lara_graph::Error::Corrupt,
            },
        })?;
        self.take(vgp, graph)
    }

    /// Applies `change`, first holding, empty, each partition it names that
    /// is not held yet: the caller decides which partitions are its own.
    /// A change that fails leaves the partitions as they were, see
    /// [`Partitions`].
    ///
    /// # Errors
    ///
    /// [`Error::ReservedLabel`] for a vertex given [`GHOST`],
    /// [`Error::Ghost`] for an edge at a ghost, and [`Error::Graph`] when a
    /// partition's graph refuses, as for an end that is not a live node.
    pub fn apply(&mut self, change: &Change) -> Result<Applied, Error> {
        let fresh: Vec<Vgp> = change
            .vgps()
            .filter(|vgp| !self.held.contains_key(vgp))
            .collect();
        let applied = fresh
            .iter()
            .try_for_each(|&vgp| self.hold_new(vgp))
            .and_then(|()| match change {
                Change::AddNode { vgp, labels } => self.add_node(*vgp, labels).map(Applied::Added),
                Change::AddEdge(ends) => self.add_edge(*ends).map(|()| Applied::Linked),
                Change::RemoveEdge(ends) => self.remove_edge(*ends).map(Applied::Unlinked),
            });
        if applied.is_err() {
            for vgp in fresh {
                drop(self.release(vgp));
            }
        }
        applied
    }

    /// Splits off the partitions from `at` on, which the returned
    /// partitions hold; this keeps those before it.
    #[must_use]
    pub fn split_off(&mut self, at: Vgp) -> Self {
        Self {
            held: self.held.split_off(&at),
            incoming: Assembly::default(),
        }
    }
}

impl<M: Memory> Default for Partitions<M> {
    fn default() -> Self {
        Self {
            held: BTreeMap::new(),
            incoming: Assembly::default(),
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
        neighbors_in(&partition.graph, vertex, label, direction)
    }

    fn add_node(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<GlobalVertexId, Error> {
        if labels.contains(&GHOST) {
            return Err(Error::ReservedLabel);
        }
        let partition = self.partition(vgp)?;
        let graph = |source| Error::Graph { vgp, source };
        let node = partition.graph.add_node().map_err(graph)?;
        for &label in labels {
            if let Err(source) = partition.graph.add_node_label(node, label) {
                // A node with no edges is taken away at once.
                partition.graph.remove_node(node).unwrap_or_default();
                return Err(graph(source));
            }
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
        // A half that fails takes back what came before it.
        let leaving = self.partition(from.vgp())?;
        let ghost_to = leaving.ghost(from.vgp(), to)?;
        if let Err(error) = leaving.link(from.vgp(), from.node(), ghost_to, ends.label()) {
            leaving.forget_quietly(from.vgp(), to, ghost_to);
            return Err(error);
        }
        let entering = self.partition(to.vgp())?;
        let made = entering.ghost(to.vgp(), from).and_then(|ghost_from| {
            entering
                .link(to.vgp(), ghost_from, to.node(), ends.label())
                .inspect_err(|_| entering.forget_quietly(to.vgp(), from, ghost_from))
        });
        if made.is_err() {
            let undone = self.partition(from.vgp())?;
            let _: bool = undone
                .graph
                .remove_edge(from.node(), ghost_to, ends.label());
            undone.forget_quietly(from.vgp(), to, ghost_to);
        }
        made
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

/// The vertices at the other end of `vertex`'s edges of `label` in
/// `direction`, in `graph`, its partition's: what
/// [`Partitions::neighbors`] reads, from the graph alone.
pub(crate) fn neighbors_in<M: Memory>(
    graph: &Graph<M>,
    vertex: GlobalVertexId,
    label: EdgeLabel,
    direction: Direction,
) -> Result<Vec<GlobalVertexId>, Error> {
    is_vertex(graph, vertex)?;
    graph
        .neighbors_directed(vertex.node(), label, direction)
        .iter()
        .map(|node| resolve(graph, vertex.vgp(), node))
        .collect()
}

/// Checks that `vertex` is a vertex of `graph`, its partition's, not a
/// ghost.
fn is_vertex<M: Memory>(graph: &Graph<M>, vertex: GlobalVertexId) -> Result<(), Error> {
    let has = graph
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

/// The vertex `node` of `graph`, partition `vgp`'s, is or stands for.
fn resolve<M: Memory>(graph: &Graph<M>, vgp: Vgp, node: NodeId) -> Result<GlobalVertexId, Error> {
    let bits = graph
        .property(node, STANDS_FOR)
        .map_err(|source| Error::Graph { vgp, source })?;
    Ok(bits
        .and_then(GlobalVertexId::from_bits)
        .unwrap_or_else(|| GlobalVertexId::new(vgp, node)))
}

impl<M: Memory> Partition<M> {
    /// Checks that `vertex` is a vertex of this partition, not a ghost.
    fn vertex(&self, vertex: GlobalVertexId) -> Result<(), Error> {
        is_vertex(&self.graph, vertex)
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

    /// Takes back `ghost`, which stands for `vertex`, if a failed change
    /// left it with no edges; if that fails too, it stays, bare.
    fn forget_quietly(&mut self, vgp: Vgp, vertex: GlobalVertexId, ghost: NodeId) {
        self.forget_if_bare(vgp, vertex, ghost).unwrap_or_default();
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
