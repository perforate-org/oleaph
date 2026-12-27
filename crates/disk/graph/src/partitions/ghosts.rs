//! Which node of a partition stands for which vertex of another.
//!
//! The graph itself says so, under a property of each ghost
//! ([`STANDS_FOR`](crate::partitions::STANDS_FOR)), and that is all a client has to go
//! by. A replica asks it once, when it takes the partition, and keeps the
//! answers: a list of neighbors names the vertex behind every node on it,
//! and a look into the graph for each costs more than the list does.

use std::collections::BTreeMap;
use std::sync::Arc;

use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeId};

use crate::id::{GlobalVertexId, Vgp};
use crate::partitions::{Error, STANDS_FOR};

/// How many nodes a block of [`Ghosts`] tells of.
const BLOCK: usize = 256;

/// What the nodes of a block stand for, those that do.
type Block = [Option<GlobalVertexId>; BLOCK];

/// The ghosts of a partition, by the vertex and by the node.
///
/// By the node they are in blocks that copies share until one of them
/// changes one, as the graph's pages are, and nodes with no ghost near them
/// take none.
#[derive(Debug, Clone, Default)]
pub(super) struct Ghosts {
    nodes: BTreeMap<GlobalVertexId, NodeId>,
    blocks: Vec<Option<Arc<Block>>>,
}

impl Ghosts {
    /// The node that stands for `vertex`.
    pub(super) fn node(&self, vertex: GlobalVertexId) -> Option<NodeId> {
        self.nodes.get(&vertex).copied()
    }

    /// The vertex `node` stands for.
    fn vertex(&self, node: NodeId) -> Option<GlobalVertexId> {
        let (block, within) = place(node);
        *self.blocks.get(block)?.as_deref()?.get(within)?
    }

    /// Has `node` stand for `vertex`, which no node did.
    pub(super) fn insert(&mut self, vertex: GlobalVertexId, node: NodeId) {
        let _: Option<NodeId> = self.nodes.insert(vertex, node);
        let (block, _) = place(node);
        if self.blocks.len() <= block {
            self.blocks.resize(block.saturating_add(1), None);
        }
        if let Some(block) = self.blocks.get_mut(block) {
            let _: &mut Arc<Block> = block.get_or_insert_with(|| Arc::new([None; BLOCK]));
        }
        self.set(node, Some(vertex));
    }

    /// Has no node stand for `vertex`.
    pub(super) fn remove(&mut self, vertex: GlobalVertexId) {
        if let Some(node) = self.nodes.remove(&vertex) {
            self.set(node, None);
        }
    }

    fn set(&mut self, node: NodeId, vertex: Option<GlobalVertexId>) {
        let (block, within) = place(node);
        if let Some(Some(block)) = self.blocks.get_mut(block)
            && let Some(at) = Arc::make_mut(block).get_mut(within)
        {
            *at = vertex;
        }
    }
}

/// The block that tells of `node`, and where in it.
fn place(node: NodeId) -> (usize, usize) {
    let node = usize::try_from(crate::id::number(node)).unwrap_or(usize::MAX);
    (node.div_euclid(BLOCK), node.rem_euclid(BLOCK))
}

/// The graph of a partition, to read, and who says which vertex a node of
/// it stands for.
#[derive(Debug)]
pub(crate) struct View<'a, M: Memory> {
    graph: &'a Graph<M>,
    names: Names<'a>,
}

/// Who says which vertex a node stands for.
#[derive(Debug, Clone, Copy)]
enum Names<'a> {
    /// The replica that holds the partition.
    Kept(&'a Ghosts),
    /// The graph itself.
    Graph,
}

impl<M: Memory> Clone for View<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: Memory> Copy for View<'_, M> {}

impl<'a, M: Memory> View<'a, M> {
    /// `graph` alone.
    pub(crate) const fn alone(graph: &'a Graph<M>) -> Self {
        Self {
            graph,
            names: Names::Graph,
        }
    }

    /// `graph`, whose ghosts are `ghosts`.
    pub(super) const fn kept(graph: &'a Graph<M>, ghosts: &'a Ghosts) -> Self {
        Self {
            graph,
            names: Names::Kept(ghosts),
        }
    }

    pub(super) const fn graph(self) -> &'a Graph<M> {
        self.graph
    }

    /// The vertex that `node` of this graph, partition `vgp`'s, is or
    /// stands for.
    pub(super) fn vertex(self, vgp: Vgp, node: NodeId) -> Result<GlobalVertexId, Error> {
        let stands_for = match self.names {
            Names::Kept(ghosts) => ghosts.vertex(node),
            Names::Graph => stands_for(self.graph, vgp, node)?,
        };
        Ok(stands_for.unwrap_or_else(|| GlobalVertexId::new(vgp, node)))
    }

    /// The vertices that `nodes`, `count` of them, are or stand for, as
    /// [`Self::vertex`] says of each.
    pub(super) fn vertices(
        self,
        vgp: Vgp,
        count: usize,
        nodes: impl Iterator<Item = NodeId>,
    ) -> Result<Vec<GlobalVertexId>, Error> {
        let mut vertices = Vec::with_capacity(count);
        for node in nodes {
            vertices.push(self.vertex(vgp, node)?);
        }
        Ok(vertices)
    }
}

/// The vertex `node` of `graph`, partition `vgp`'s, stands for, as the graph
/// says.
pub(super) fn stands_for<M: Memory>(
    graph: &Graph<M>,
    vgp: Vgp,
    node: NodeId,
) -> Result<Option<GlobalVertexId>, Error> {
    let bits = graph
        .property(node, STANDS_FOR)
        .map_err(|source| Error::Graph { vgp, source })?;
    Ok(bits.and_then(GlobalVertexId::from_bits))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn far(node: u32) -> GlobalVertexId {
        GlobalVertexId::new(Vgp::new(7), NodeId::new(node))
    }

    #[test]
    fn it_tells_each_way_until_one_goes() {
        let mut ghosts = Ghosts::default();
        // Out of order, two in one block, and blocks between with none.
        for (vertex, node) in [(1, 900), (2, 0), (3, 255), (4, 256)] {
            ghosts.insert(far(vertex), NodeId::new(node));
        }
        let before = ghosts.clone();
        ghosts.remove(far(3));
        ghosts.remove(far(9));

        for (vertex, node) in [(1, 900), (2, 0), (4, 256)] {
            assert_eq!(ghosts.node(far(vertex)), Some(NodeId::new(node)));
            assert_eq!(ghosts.vertex(NodeId::new(node)), Some(far(vertex)));
        }
        assert_eq!(ghosts.node(far(3)), None);
        for none in [1, 255, 257, 512, 901, 5_000] {
            assert_eq!(ghosts.vertex(NodeId::new(none)), None, "{none}");
        }
        assert_eq!(before.vertex(NodeId::new(255)), Some(far(3)), "its copy");
        let blocks = ghosts.blocks.iter().map(Option::is_some);
        assert_eq!(blocks.collect::<Vec<_>>(), [true, true, false, true]);
    }
}
