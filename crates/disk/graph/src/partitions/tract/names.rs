//! Which node of a graph is which vertex, or stands for which of another
//! graph, its ghost.
//!
//! The graph itself says so, under a property of each node
//! ([`STANDS_FOR`]), and that is all a client has to go by. A replica asks it
//! once, when it takes the graph, and keeps the answers: a list of neighbors
//! names the vertex behind every node on it, and a look into the graph for
//! each costs more than the list does.
//!
//! A ghost stands for a vertex of another graph. A node that has the label of
//! ghosts but stands for one that would live here is no vertex either: it is
//! kept for one of a part of a transaction that is not decided yet, or, the
//! last of its partition, the marker, says which number the next vertex there
//! has.

use std::ops::{ControlFlow, RangeInclusive};

use lara_graph::low_level::{LowLevel, NodeState};
use lara_graph::memory::Memory;
use lara_graph::{Graph, NodeId};
use oleaph_cow::{Id, Sharing};

use crate::id::{GlobalVertexId, Tract, Vgp, number};
use crate::partitions::tract::dense::Dense;
use crate::partitions::tract::own::Own;
use crate::partitions::tract::table::Table;
use crate::partitions::{Error, GHOST, STANDS_FOR};

impl Id for GlobalVertexId {
    fn key(&self) -> impl AsRef<[u8]> {
        self.to_bits().to_be_bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        let bits = <[u8; 8]>::try_from(key).ok()?;
        Self::from_bits(u64::from_be_bytes(bits))
    }
}

/// The vertices and the ghosts of a graph, by the vertex and by the node.
///
/// Copies share them until one of them changes one, as they do the graph's
/// pages: a copy costs about the same however many there are.
#[derive(Debug, Clone)]
pub(crate) struct Names {
    /// The partitions whose vertices live here.
    tract: Tract,
    /// The vertices of each partition, and, of a graph that two tracts go on
    /// with, those of the other too.
    own: Table<Own>,
    standing: Sharing<GlobalVertexId, NodeId>,
    /// The vertex each node is or stands for.
    vertices: Dense<GlobalVertexId>,
}

impl Names {
    /// None, for the vertices of `tract`.
    fn new(tract: Tract) -> Self {
        Self {
            tract,
            own: Table::default(),
            standing: Sharing::default(),
            vertices: Dense::default(),
        }
    }

    /// Those of `graph`, where the vertices of `tract` live, as it says
    /// itself.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when a node does not say what it is, or two say the
    /// same.
    pub(super) fn of<M: Memory>(tract: Tract, graph: &Graph<M>) -> Result<Self, Error> {
        let refused = |source| Error::Graph {
            vgp: tract.first(),
            source,
        };
        let corrupt = || refused(lara_graph::Error::Corrupt);
        let mut names = Self::new(tract);
        let all = LowLevel::new(graph);
        let mut nodes = Vec::new();
        if all.column_width(STANDS_FOR).is_some() {
            let _all = all.visit_node_values(STANDS_FOR, None, |node, _| {
                nodes.push(node);
                ControlFlow::<()>::Continue(())
            });
        }
        if nodes.len() != graph.live_node_count() {
            return Err(corrupt());
        }
        for node in nodes {
            let vertex = stands_for(graph, tract, node)?.ok_or_else(corrupt)?;
            if names.node(vertex).is_some() {
                return Err(corrupt());
            }
            if !graph.has_node_label(node, GHOST).map_err(refused)? {
                names.settle(vertex, node);
                names.meet(vertex, degree(graph, node));
            } else if names.is_own(vertex) {
                names.bare(vertex, node);
            } else {
                names.insert(vertex, node);
            }
        }
        let mut own = names.own.range(&tract.vgps());
        let is_whole = own.all(|(_, own)| own.is_numbered());
        drop(own);
        if is_whole { Ok(names) } else { Err(corrupt()) }
    }

    /// Has `node` be for `vertex`, which is not there: the last of its
    /// partition's says which it adds next, and those before are kept.
    fn bare(&mut self, vertex: GlobalVertexId, node: NodeId) {
        self.vertices.insert(number(node), vertex);
        if let Some(own) = self.own(vertex) {
            own.bare(number(vertex.node()), node);
        }
    }

    /// The partitions whose vertices live here.
    pub(super) const fn tract(&self) -> Tract {
        self.tract
    }

    /// Whether `vertex` lives here, if it does anywhere.
    pub(super) const fn is_own(&self, vertex: GlobalVertexId) -> bool {
        self.tract.contains(vertex.vgp())
    }

    /// Has only the vertices of `tract` live here from now on, a part of what
    /// it was: the others stay, each a node that stands for it.
    pub(super) fn narrow(&mut self, tract: Tract) {
        self.tract = tract;
        let others = self.own.iter().map(|(vgp, _)| vgp);
        let others: Vec<Vgp> = others.filter(|vgp| !tract.contains(*vgp)).collect();
        for vgp in others {
            let Some(mut own) = self.own.remove(vgp) else {
                continue;
            };
            for (number, node) in own.unmark() {
                self.insert(GlobalVertexId::new(vgp, NodeId::new(number)), node);
            }
            if !own.is_empty() {
                self.own.insert(vgp, own);
            }
        }
    }

    /// Whether it has vertices that live elsewhere, as they went with another
    /// tract.
    pub(in crate::partitions) fn is_apart(&self) -> bool {
        self.own.len() > self.own.range(&self.tract.vgps()).count()
    }

    /// The nodes that are vertices that went with another tract.
    pub(in crate::partitions) fn away(&self) -> impl Iterator<Item = NodeId> + '_ {
        let away = self
            .own
            .iter()
            .filter(|(vgp, _)| !self.tract.contains(*vgp));
        away.flat_map(|(_, own)| own.vertices_in(0..=u32::MAX).map(|(_, node)| node))
    }

    /// The node that is `vertex`, or is kept for it: one that went with
    /// another tract too.
    pub(super) fn seek(&self, vertex: GlobalVertexId) -> Option<NodeId> {
        self.own.get(vertex.vgp())?.node(number(vertex.node()))
    }

    /// The node that stands for `vertex` of another graph.
    pub(super) fn ghost(&self, vertex: GlobalVertexId) -> Option<NodeId> {
        if self.is_own(vertex) {
            return None;
        }
        let away = || self.seek(vertex);
        self.standing.get(&vertex).copied().or_else(away)
    }

    /// The node that is or stands for `vertex`.
    pub(crate) fn node(&self, vertex: GlobalVertexId) -> Option<NodeId> {
        self.seek(vertex).or_else(|| self.ghost(vertex))
    }

    /// The vertex that `node` is or stands for.
    pub(super) fn name(&self, node: NodeId) -> Option<GlobalVertexId> {
        self.vertices.get(number(node))
    }

    /// Whether `vertex` was added, gone since or not, or its number is kept.
    fn was(&self, vertex: GlobalVertexId) -> bool {
        number(vertex.node()) < self.next(vertex.vgp())
    }

    /// The number of the vertex added to `vgp` next.
    pub(in crate::partitions) fn next(&self, vgp: Vgp) -> u32 {
        self.own.get(vgp).map_or(0, Own::next)
    }

    /// Whether the vertex added next where `vertex` would be is it already, or
    /// one after it.
    pub(super) fn is_past(&self, vertex: GlobalVertexId) -> bool {
        let own = self.own.get(vertex.vgp());
        own.is_some_and(|own| own.is_past(number(vertex.node())))
    }

    /// The node that says which number the next vertex of `vgp` has.
    pub(super) fn marker(&self, vgp: Vgp) -> Option<NodeId> {
        self.own.get(vgp)?.marker()
    }

    /// Whether the number of `vertex` is kept for it.
    pub(super) fn is_kept(&self, vertex: GlobalVertexId) -> bool {
        let own = self.own.get(vertex.vgp());
        own.is_some_and(|own| own.is_kept(number(vertex.node())))
    }

    /// Whether any of `vgps` has a vertex here, or had one.
    pub(super) fn has_any(&self, vgps: &RangeInclusive<Vgp>) -> bool {
        self.own.range(vgps).any(|(_, own)| !own.is_empty())
    }

    /// The partitions that have vertices here, or had, and what each weighs.
    pub(in crate::partitions) fn weights(&self) -> impl Iterator<Item = (Vgp, u64)> + '_ {
        let own = self.own.range(&self.tract.vgps());
        own.map(|(vgp, own)| (vgp, own.weight()))
    }

    /// What the vertices of `vgp` weigh.
    pub(in crate::partitions) fn weight(&self, vgp: Vgp) -> u64 {
        self.own.get(vgp).map_or(0, Own::weight)
    }

    /// How many vertices of `vgps` live here.
    pub(in crate::partitions) fn count(&self, vgps: &RangeInclusive<Vgp>) -> u64 {
        let own = self.own.range(&self.tract.among(vgps));
        own.fold(0, |count: u64, (_, own)| {
            count.saturating_add(own.vertices().into())
        })
    }

    /// The vertices of `ids` that live here, ascending.
    fn vertices(
        &self,
        ids: &RangeInclusive<GlobalVertexId>,
    ) -> impl Iterator<Item = (GlobalVertexId, NodeId)> + use<'_> {
        let (first, last) = (*ids.start(), *ids.end());
        let own = self
            .own
            .range(&self.tract.among(&(first.vgp()..=last.vgp())));
        own.flat_map(move |(vgp, own)| {
            let bound = |of: GlobalVertexId| (of.vgp() == vgp).then(|| number(of.node()));
            let numbers = bound(first).unwrap_or(0)..=bound(last).unwrap_or(u32::MAX);
            let named = move |number| GlobalVertexId::new(vgp, NodeId::new(number));
            own.vertices_in(numbers)
                .map(move |(number, node)| (named(number), node))
        })
    }

    /// What it knows of the partition of `vertex`, to change.
    fn own(&mut self, vertex: GlobalVertexId) -> Option<&mut Own> {
        let vgp = vertex.vgp();
        if !self.own.has(vgp) {
            self.own.insert(vgp, Own::default());
        }
        self.own.get_mut(vgp)
    }

    /// Has `node` stand for `vertex`, which no node did.
    pub(super) fn insert(&mut self, vertex: GlobalVertexId, node: NodeId) {
        let _: Option<NodeId> = self.standing.insert(&vertex, node);
        self.vertices.insert(number(node), vertex);
    }

    /// Has `node` be `vertex`, for which it may have been kept.
    pub(super) fn settle(&mut self, vertex: GlobalVertexId, node: NodeId) {
        self.vertices.insert(number(node), vertex);
        if let Some(own) = self.own(vertex) {
            own.settle(number(vertex.node()), node);
        }
    }

    /// Keeps `node` for `vertex`.
    pub(super) fn keep(&mut self, vertex: GlobalVertexId, node: NodeId) {
        self.vertices.insert(number(node), vertex);
        if let Some(own) = self.own(vertex) {
            own.keep(number(vertex.node()), node);
        }
    }

    /// Has `node` say that `vertex` is the one its partition adds next.
    pub(super) fn mark(&mut self, vertex: GlobalVertexId, node: NodeId) {
        self.vertices.insert(number(node), vertex);
        if let Some(own) = self.own(vertex) {
            own.mark(number(vertex.node()), node);
        }
    }

    /// Notes that `count` ends of edges came to `vertex`, if it lives here.
    pub(super) fn meet(&mut self, vertex: GlobalVertexId, count: u64) {
        if self.is_own(vertex)
            && let Some(own) = self.own.get_mut(vertex.vgp())
        {
            own.meet(count);
        }
    }

    /// Notes that `count` ends of edges left `vertex`, if it lives here.
    pub(super) fn part(&mut self, vertex: GlobalVertexId, count: u64) {
        if self.is_own(vertex)
            && let Some(own) = self.own.get_mut(vertex.vgp())
        {
            own.part(count);
        }
    }

    /// Has no node stand for `vertex`, nor be it.
    pub(super) fn remove(&mut self, vertex: GlobalVertexId) {
        if let Some(ghost) = self.standing.remove(&vertex) {
            self.vertices.remove(number(ghost));
        }
        if let Some(node) = self.seek(vertex) {
            self.vertices.remove(number(node));
            if let Some(own) = self.own(vertex) {
                own.remove(number(vertex.node()));
            }
        }
    }
}

/// How many ends of edges `node` of `graph` has.
pub(super) fn degree<M: Memory>(graph: &Graph<M>, node: NodeId) -> u64 {
    let degrees = LowLevel::new(graph).edge_degrees(node).into_iter();
    degrees.fold(0, |all, (_, _, degree)| {
        all.saturating_add(u64::from(degree))
    })
}

/// A vertex where it lives: its node there, which its id does not tell.
///
/// Whoever has one knows that it is there: only [`View::here`] and
/// [`View::check`] make it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Here {
    vertex: GlobalVertexId,
    node: NodeId,
}

impl Here {
    /// The vertex.
    pub(in crate::partitions) const fn vertex(self) -> GlobalVertexId {
        self.vertex
    }

    /// The node it is there.
    pub(in crate::partitions) const fn node(self) -> NodeId {
        self.node
    }

    /// The error of its graph that is `source`.
    pub(in crate::partitions) const fn failed(self, source: lara_graph::Error) -> Error {
        Error::Graph {
            vgp: self.vertex.vgp(),
            source,
        }
    }
}

/// The node that no graph has: it holds one fewer than there are numbers.
const NONE: NodeId = NodeId::new(u32::MAX);

/// The graph of a tract, to read, and who says which vertex a node of it is
/// or stands for.
#[derive(Debug)]
pub(crate) struct View<'a, M: Memory> {
    tract: Tract,
    graph: &'a Graph<M>,
    told: Told<'a>,
}

/// Who says which vertex a node is or stands for.
#[derive(Debug, Clone, Copy)]
enum Told<'a> {
    /// The replica that holds the graph.
    Kept(&'a Names),
    /// The graph itself, of the nodes at which to look for some vertices.
    Shown(&'a [(GlobalVertexId, NodeId)]),
}

/// Where a vertex is that a read names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::partitions) enum Found {
    /// This node is it or stands for it.
    Node(NodeId),
    /// No node is or does.
    Nowhere,
    /// No one can tell.
    Untold,
}

impl<M: Memory> Clone for View<'_, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: Memory> Copy for View<'_, M> {}

impl<'a, M: Memory> View<'a, M> {
    /// `graph` alone, that of `tract`, where the vertices of `nodes` are said
    /// to be or to be stood for by those.
    pub(crate) const fn alone(
        tract: Tract,
        graph: &'a Graph<M>,
        nodes: &'a [(GlobalVertexId, NodeId)],
    ) -> Self {
        Self {
            tract,
            graph,
            told: Told::Shown(nodes),
        }
    }

    /// `graph`, whose nodes are what `names` says.
    pub(super) const fn kept(graph: &'a Graph<M>, names: &'a Names) -> Self {
        Self {
            tract: names.tract,
            graph,
            told: Told::Kept(names),
        }
    }

    pub(crate) const fn graph(self) -> &'a Graph<M> {
        self.graph
    }

    /// The partitions whose vertices live here.
    pub(crate) const fn tract(self) -> Tract {
        self.tract
    }

    /// What the replica that holds the graph keeps of its nodes, if this is
    /// its.
    pub(crate) const fn names(self) -> Option<&'a Names> {
        match self.told {
            Told::Kept(names) => Some(names),
            Told::Shown(_) => None,
        }
    }

    /// `vertex`, as it lives here.
    ///
    /// # Errors
    ///
    /// As [`Self::check`].
    pub(in crate::partitions) fn here(self, vertex: GlobalVertexId) -> Result<Here, Error> {
        self.check(vertex, self.seek(vertex))
    }

    /// The node to look for `vertex` at: it may not be there. One that no
    /// graph has is none.
    pub(in crate::partitions) fn seek(self, vertex: GlobalVertexId) -> NodeId {
        match self.told {
            // The same table holds those that went with another tract.
            Told::Kept(names) => names.node(vertex).unwrap_or(NONE),
            Told::Shown(_) => match self.find(vertex) {
                Found::Node(node) => node,
                Found::Nowhere | Found::Untold => NONE,
            },
        }
    }

    /// The node that is or stands for `vertex`, if one does.
    pub(in crate::partitions) fn find(self, vertex: GlobalVertexId) -> Found {
        match self.told {
            Told::Kept(names) => names.node(vertex).map_or(Found::Nowhere, Found::Node),
            Told::Shown(nodes) => {
                let at = nodes.iter().find(|(other, _)| *other == vertex);
                at.map_or(Found::Untold, |(_, node)| Found::Node(*node))
            }
        }
    }

    /// `vertex`, as it lives here at `node`, where [`Self::seek`] said to
    /// look for it.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when there is no such node or one removed, or it is
    /// another vertex, and [`Error::Ghost`] when it is a ghost.
    pub(in crate::partitions) fn check(
        self,
        vertex: GlobalVertexId,
        node: NodeId,
    ) -> Result<Here, Error> {
        let here = Here { vertex, node };
        let gone = || {
            let was = self.names().is_some_and(|names| names.was(vertex));
            here.failed(if was {
                lara_graph::Error::Deleted
            } else {
                lara_graph::Error::UnknownNode
            })
        };
        if node == NONE {
            return Err(gone());
        }
        let graph = |source| here.failed(source);
        match LowLevel::new(self.graph).node_state(node).map_err(graph)? {
            NodeState::Live => {}
            NodeState::Deleting => return Err(graph(lara_graph::Error::Deleting)),
            NodeState::Deleted => return Err(graph(lara_graph::Error::Deleted)),
        }
        if self.vertex(node)? != vertex {
            Err(graph(lara_graph::Error::UnknownNode))
        } else if !self.tract.contains(vertex.vgp())
            || self.graph.has_node_label(node, GHOST).map_err(graph)?
        {
            Err(Error::Ghost(vertex))
        } else {
            Ok(here)
        }
    }

    /// The vertices of `ids` that live here, ascending, as far as the replica
    /// that holds the graph keeps count.
    pub(in crate::partitions) fn vertices_in(
        self,
        ids: &RangeInclusive<GlobalVertexId>,
    ) -> impl Iterator<Item = (GlobalVertexId, NodeId)> + use<'a, M> {
        let vertices = self.names().map(|names| names.vertices(ids));
        vertices.into_iter().flatten()
    }

    /// The vertex that `node` is or stands for.
    pub(crate) fn vertex(self, node: NodeId) -> Result<GlobalVertexId, Error> {
        let vertex = match self.told {
            Told::Kept(names) => names.name(node),
            Told::Shown(_) => stands_for(self.graph, self.tract, node)?,
        };
        vertex.ok_or_else(|| Error::Graph {
            vgp: self.tract.first(),
            source: lara_graph::Error::UnknownNode,
        })
    }

    /// The vertices that `nodes`, `count` of them, are or stand for, as
    /// [`Self::vertex`] says of each.
    pub(in crate::partitions) fn vertices(
        self,
        count: usize,
        nodes: impl Iterator<Item = NodeId>,
    ) -> Result<Vec<GlobalVertexId>, Error> {
        let mut vertices = Vec::with_capacity(count);
        for node in nodes {
            vertices.push(self.vertex(node)?);
        }
        Ok(vertices)
    }
}

/// The vertex `node` of `graph`, that of `tract`, is or stands for, as the
/// graph says.
fn stands_for<M: Memory>(
    graph: &Graph<M>,
    tract: Tract,
    node: NodeId,
) -> Result<Option<GlobalVertexId>, Error> {
    let bits = graph
        .property(node, STANDS_FOR)
        .map_err(|source| Error::Graph {
            vgp: tract.first(),
            source,
        })?;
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
        let near = Tract::new(Vgp::new(1), Vgp::new(6)).unwrap();
        let mut names = Names::new(near);
        // Out of order, two in one block, and blocks between with none.
        for (vertex, node) in [(1, 900), (2, 0), (3, 255), (4, 256)] {
            names.insert(far(vertex), NodeId::new(node));
        }
        let before = names.clone();
        names.remove(far(3));
        names.remove(far(9));

        for (vertex, node) in [(1, 900), (2, 0), (4, 256)] {
            assert_eq!(names.ghost(far(vertex)), Some(NodeId::new(node)));
            assert_eq!(names.name(NodeId::new(node)), Some(far(vertex)));
        }
        assert_eq!(names.ghost(far(3)), None);
        for none in [1, 255, 257, 512, 901, 5_000] {
            assert_eq!(names.name(NodeId::new(none)), None, "{none}");
        }
        assert_eq!(before.name(NodeId::new(255)), Some(far(3)), "its copy");
    }

    #[test]
    fn a_vertex_is_read_back_from_its_key() {
        let vertex = GlobalVertexId::new(Vgp::new(5), NodeId::new(9));
        assert_eq!(GlobalVertexId::of(vertex.key().as_ref()), Some(vertex));
        assert_eq!(GlobalVertexId::of(&[0; 7]), None, "too short");
    }

    #[test]
    fn a_partition_is_past_the_numbers_before_its_next() {
        let mut names = Names::new(Tract::EVERY);
        let of = |vgp, number| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(number));
        assert!(!names.is_past(of(2, 0)), "no marker yet");
        names.mark(of(2, 5), NodeId::new(0));
        let past = [4, 5, 6].map(|number| names.is_past(of(2, number)));
        assert_eq!(past, [true, true, false]);
        assert!(!names.is_past(of(3, 0)), "another");
    }
}
