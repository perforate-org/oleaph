//! A graph, and which vertices its nodes are: how each change to a tract
//! changes it.

#[cfg(feature = "replica")]
use std::io;

use lara_graph::low_level::LowLevel;
use lara_graph::memory::Memory;
use lara_graph::{Direction, Graph, NodeId, NodeLabel};

use crate::id::{Ends, GlobalVertexId, Tract, Vgp};
use crate::intent::{Act, EdgeIntent};
#[cfg(feature = "replica")]
use crate::partitions::memory::SharedMemory;
use crate::partitions::removal::{Lost, Side};
use crate::partitions::tract::contents::{self, Own};
use crate::partitions::tract::edges::{self, Joined};
use crate::partitions::tract::names::{Names, View};
use crate::partitions::{Applied, Error, GHOST, Removed, STANDS_FOR};
use crate::value::EdgeValue;

/// A graph and which vertices its nodes are.
#[derive(Debug, Clone)]
pub(in crate::partitions) struct Named<M: Memory> {
    graph: Graph<M>,
    names: Names,
}

impl<M: Memory + PartialEq> PartialEq for Named<M> {
    fn eq(&self, other: &Self) -> bool {
        // The names are read from the graph, so the bytes are all there is to
        // compare.
        self.memory() == other.memory()
    }
}

/// How many `things` there are.
fn count_of<T>(things: &[T]) -> u64 {
    u64::try_from(things.len()).unwrap_or(u64::MAX)
}

#[cfg(feature = "replica")]
impl Named<SharedMemory> {
    /// Has `change` move the pages of its graph, whose bytes stay as they are.
    ///
    /// # Errors
    ///
    /// When `change` fails: they stay where they were then.
    pub(super) fn moved<T>(
        &mut self,
        change: impl FnOnce(&mut SharedMemory) -> io::Result<T>,
    ) -> io::Result<T> {
        // Of a copy, which shares its pages: a graph is one with the memory
        // it is in, and lends it to nobody to change.
        let mut memory = self.memory().clone();
        let told = change(&mut memory)?;
        self.graph = Graph::open(memory).map_err(io::Error::other)?;
        Ok(told)
    }
}

impl<M: Memory> Named<M> {
    /// `graph`, where the vertices of `tract` live.
    ///
    /// # Errors
    ///
    /// [`Error::Graph`] when a node's vertex cannot be read back.
    pub(super) fn new(tract: Tract, graph: Graph<M>) -> Result<Self, Error> {
        let names = Names::of(tract, &graph)?;
        Ok(Self { graph, names })
    }

    /// Its graph.
    pub(super) const fn graph(&self) -> &Graph<M> {
        &self.graph
    }

    /// Which vertices its nodes are.
    pub(super) const fn names(&self) -> &Names {
        &self.names
    }

    /// Has only the vertices of `tract` live here from now on, a part of what
    /// it was: the others are as ghosts.
    pub(super) fn narrow(&mut self, tract: Tract) {
        self.names.narrow(tract);
    }

    /// The error of its graph that is `source`.
    const fn failed(&self, source: lara_graph::Error) -> Error {
        Error::Graph {
            vgp: self.names.tract().first(),
            source,
        }
    }

    /// Adds a vertex with `labels` to `vgp`.
    pub(super) fn add(&mut self, vgp: Vgp, labels: &[NodeLabel]) -> Result<GlobalVertexId, Error> {
        let vertex = self.numbered(vgp);
        self.receive(vertex, labels)?;
        self.mark_past(vertex)
            .inspect_err(|_| self.take_back(vertex))
            .map(|()| vertex)
    }

    /// The vertex that `vgp` adds next.
    pub(super) fn numbered(&self, vgp: Vgp) -> GlobalVertexId {
        GlobalVertexId::new(vgp, NodeId::new(self.names.next(vgp)))
    }

    /// Adds `vertex`, numbered already, with `labels`.
    pub(super) fn receive(
        &mut self,
        vertex: GlobalVertexId,
        labels: &[NodeLabel],
    ) -> Result<(), Error> {
        if labels.contains(&GHOST) {
            return Err(Error::ReservedLabel);
        }
        let node = self.standing(vertex, labels)?;
        self.names.settle(vertex, node);
        Ok(())
    }

    /// Takes away `vertex`, just added and with no edges.
    pub(super) fn take_back(&mut self, vertex: GlobalVertexId) {
        if let Some(node) = self.names.seek(vertex) {
            self.graph.remove_node(node).unwrap_or_default();
            self.names.remove(vertex);
        }
    }

    /// A node added that is or stands for `vertex`, as it says itself, with
    /// `labels`.
    fn standing(&mut self, vertex: GlobalVertexId, labels: &[NodeLabel]) -> Result<NodeId, Error> {
        let node = self.graph.add_node();
        let node = node.map_err(|source| self.failed(source))?;
        let named = self
            .graph
            .set_property(node, STANDS_FOR, vertex.to_bits())
            .map(drop);
        let named = named.and_then(|()| {
            labels
                .iter()
                .try_for_each(|label| self.graph.add_node_label(node, *label).map(drop))
        });
        named.map_err(|source| {
            // A node with no edges is taken away at once.
            self.graph.remove_node(node).unwrap_or_default();
            self.failed(source)
        })?;
        Ok(node)
    }

    /// Has the partition of `vertex` number those after it next, if it would
    /// not yet.
    pub(super) fn mark_past(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        let next = vertex.next().filter(|next| next.vgp() == vertex.vgp());
        let next = next.ok_or_else(|| self.failed(lara_graph::Error::AddressSpaceExhausted))?;
        self.mark(next)
    }

    /// Has the partition of `next` number the vertex it adds next so, unless
    /// it is past that.
    pub(super) fn mark(&mut self, next: GlobalVertexId) -> Result<(), Error> {
        if self.names.is_past(next) {
            return Ok(());
        }
        let marker = if let Some(marker) = self.names.marker(next.vgp()) {
            self.graph
                .set_property(marker, STANDS_FOR, next.to_bits())
                .map_err(|source| self.failed(source))?;
            marker
        } else {
            self.standing(next, &[GHOST])?
        };
        self.names.mark(next, marker);
        Ok(())
    }

    /// Keeps the number of `vertex`, the one its partition adds next.
    pub(super) fn reserve(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        self.keep(vertex)?;
        self.mark_past(vertex)
            .inspect_err(|_| self.take_back(vertex))
    }

    /// Keeps a node for `vertex`, which no read and no edge takes for one.
    pub(super) fn keep(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        let node = self.standing(vertex, &[GHOST])?;
        self.names.keep(vertex, node);
        Ok(())
    }

    /// Makes `vertex`, whose number was kept, one with nothing of its own yet.
    pub(super) fn fill(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        let node = self.kept(vertex)?;
        let was = self.graph.remove_node_label(node, GHOST);
        let _: bool = was.map_err(|source| self.failed(source))?;
        self.names.settle(vertex, node);
        Ok(())
    }

    /// Gives up the number kept for `vertex`.
    pub(super) fn give_up(&mut self, vertex: GlobalVertexId) -> Result<(), Error> {
        let node = self.kept(vertex)?;
        let gone = self.graph.remove_node(node);
        gone.map_err(|source| self.failed(source))?;
        self.names.remove(vertex);
        Ok(())
    }

    /// The node kept for `vertex`.
    fn kept(&self, vertex: GlobalVertexId) -> Result<NodeId, Error> {
        let node = self.names.seek(vertex);
        let kept = node.filter(|_| self.names.is_kept(vertex));
        kept.ok_or_else(|| Error::Graph {
            vgp: vertex.vgp(),
            source: lara_graph::Error::UnknownNode,
        })
    }

    /// Makes `change` to `vertex`, which lives here.
    pub(super) fn change(&mut self, vertex: GlobalVertexId, change: Own) -> Result<Applied, Error> {
        let here = self.view().here(vertex)?;
        change.make(&mut self.graph, here)
    }

    /// The memory its graph is in.
    pub(super) const fn memory(&self) -> &M {
        LowLevel::new(&self.graph).memory()
    }

    /// Its graph, to read, with its names.
    pub(super) const fn view(&self) -> View<'_, M> {
        View::kept(&self.graph, &self.names)
    }

    /// Checks that `vertex` lives here, and that an edge may carry what
    /// `intent` adds one with.
    pub(super) fn takes(&self, vertex: GlobalVertexId, intent: &EdgeIntent) -> Result<(), Error> {
        let here = self.view().here(vertex)?;
        self.takes_value(intent)
            .map_err(|source| here.failed(source))
    }

    /// Checks that an edge may carry what `intent` adds one with.
    pub(super) fn takes_value(&self, intent: &EdgeIntent) -> Result<(), lara_graph::Error> {
        let Act::Link(value, _) = intent.act() else {
            return Ok(());
        };
        edges::check_value(&self.graph, intent.ends().label(), value.as_ref())
    }

    /// The ghost of `vertex`, made if it has none.
    fn ghost(&mut self, vertex: GlobalVertexId) -> Result<NodeId, Error> {
        if let Some(node) = self.names.ghost(vertex) {
            return Ok(node);
        }
        let node = self.standing(vertex, &[GHOST])?;
        self.names.insert(vertex, node);
        Ok(node)
    }

    /// Whether `node` is a vertex that lives here, neither a ghost nor one
    /// that went with another tract.
    pub(super) fn holds(&self, node: NodeId) -> bool {
        let vertex = self.names.name(node);
        vertex.is_some_and(|vertex| self.names.is_own(vertex))
            && self.graph.has_node_label(node, GHOST) == Ok(false)
    }

    /// The vertex that `node` is kept for, or, for a marker, the one that its
    /// partition adds next, of those that would live here.
    pub(super) fn bare(&self, node: NodeId) -> Option<GlobalVertexId> {
        let vertex = self.names.name(node)?;
        (self.names.is_own(vertex) && !self.holds(node)).then_some(vertex)
    }

    /// The nodes that are or stand for the ends of `ends`.
    pub(super) fn nodes(&self, ends: Ends) -> Option<[NodeId; 2]> {
        let [from, to] = [ends.from(), ends.to()].map(|vertex| self.names.node(vertex));
        Some([from?, to?])
    }

    /// The nodes that an edge `ends` joins, if both are there.
    fn joined(&self, ends: Ends) -> Option<Joined> {
        let [from, to] = self.nodes(ends)?;
        Some(Joined::new(from, ends.label(), to))
    }

    /// What each edge `ends` carries, the least first.
    pub(super) fn values(&self, ends: Ends) -> Vec<Option<EdgeValue>> {
        self.joined(ends)
            .map(|joined| edges::values(&self.graph, joined))
            .unwrap_or_default()
    }

    /// The end of `ends` that lives elsewhere, if one does.
    fn far(&self, ends: Ends) -> Option<GlobalVertexId> {
        let mut ends = [ends.from(), ends.to()].into_iter();
        ends.find(|vertex| !self.names.is_own(*vertex))
    }

    /// Adds an edge `ends` that carries `value`, with the ghost of an end
    /// that lives elsewhere; when it fails, a ghost it made is taken back.
    pub(super) fn link(&mut self, ends: Ends, value: Option<&EdgeValue>) -> Result<(), Error> {
        let far = self.far(ends);
        if let Some(vertex) = far {
            let _ghost: NodeId = self.ghost(vertex)?;
        }
        // Both have a node now.
        let joined = self.joined(ends);
        let joined = joined.ok_or_else(|| self.failed(lara_graph::Error::UnknownNode))?;
        match edges::add(&mut self.graph, joined, value) {
            Ok(()) => {
                self.meet(ends);
                Ok(())
            }
            Err(source) => {
                self.forget_far(ends);
                Err(self.failed(source))
            }
        }
    }

    /// Notes that an edge `ends` was added.
    fn meet(&mut self, ends: Ends) {
        for end in [ends.from(), ends.to()] {
            self.names.meet(end, 1);
        }
    }

    /// Adds the edge of each of `links`, with their places, as
    /// [`Self::link`] does one: those that failed.
    pub(super) fn link_all<'a>(
        &mut self,
        links: &[(usize, &'a EdgeIntent)],
    ) -> Vec<(usize, &'a EdgeIntent)> {
        let mut failed = Vec::new();
        let (mut kept, mut edges) = (Vec::new(), Vec::with_capacity(links.len()));
        // Those that leave one vertex of another tract come one after
        // another.
        let mut last = None;
        for &(place, link) in links {
            if let Some((joined, value)) = self.joining(link, &mut last) {
                kept.push((place, link));
                edges.push((joined, value));
            } else {
                failed.push((place, link));
            }
        }
        let refused = edges::add_all(&mut self.graph, &edges);
        for (_, link) in &kept {
            self.meet(link.ends());
        }
        for (place, link) in refused.into_iter().filter_map(|at| kept.get(at)) {
            let ends = link.ends();
            for end in [ends.from(), ends.to()] {
                self.names.part(end, 1);
            }
            failed.push((*place, *link));
        }
        for (_, link) in &failed {
            self.forget_far(link.ends());
        }
        failed
    }

    /// The nodes that the edge of `link` is to join, and what it carries,
    /// unless there is no room for a ghost of its end elsewhere. `last` is the
    /// last such end, with its ghost.
    fn joining(
        &mut self,
        link: &EdgeIntent,
        last: &mut Option<(GlobalVertexId, NodeId)>,
    ) -> Option<(Joined, Option<EdgeValue>)> {
        let Act::Link(value, _) = link.act() else {
            return None;
        };
        let ends = link.ends();
        let far = self.far(ends);
        if last.map(|(vertex, _)| vertex) != far {
            *last = far.and_then(|vertex| Some((vertex, self.ghost(vertex).ok()?)));
        }
        let node = |vertex: GlobalVertexId| {
            let ghost = last.filter(|(other, _)| *other == vertex);
            ghost.map_or_else(|| self.names.node(vertex), |(_, ghost)| Some(ghost))
        };
        let joined = Joined::new(node(ends.from())?, ends.label(), node(ends.to())?);
        Some((joined, value))
    }

    /// Removes one edge `ends` for each of `values`, that carries it, and the
    /// ghost of an end elsewhere with its last edge: whether each was there.
    pub(super) fn unlink(&mut self, ends: Ends, values: &[Option<EdgeValue>]) -> Removed {
        let gone = self
            .joined(ends)
            .is_some_and(|joined| edges::remove(&mut self.graph, joined, values));
        if !gone {
            return Removed::Absent;
        }
        for end in [ends.from(), ends.to()] {
            self.names.part(end, count_of(values));
        }
        self.forget_far(ends);
        Removed::Gone
    }

    /// Takes away the ghost of the end of `ends` that lives elsewhere, if a
    /// change left it with no edges; if that fails, it stays, bare, for the
    /// next edge to its vertex.
    fn forget_far(&mut self, ends: Ends) {
        if let Some(vertex) = self.far(ends) {
            self.forget(vertex);
        }
    }

    /// Takes away the ghost of `vertex` once it has no edges.
    fn forget(&mut self, vertex: GlobalVertexId) {
        let Some(ghost) = self.names.ghost(vertex) else {
            return;
        };
        let bare = [Direction::Outgoing, Direction::Incoming]
            .into_iter()
            .all(|direction| self.graph.edge_labels(ghost, direction).is_empty());
        if bare && self.graph.remove_node(ghost).is_ok() {
            self.names.remove(vertex);
        }
    }

    /// Removes `node`, which is or stands for `vertex`, with every edge at
    /// it, and the ghosts that leaves with none: what the vertices here lost.
    pub(super) fn remove(
        &mut self,
        vertex: GlobalVertexId,
        node: NodeId,
    ) -> Result<Vec<(GlobalVertexId, Lost)>, Error> {
        let sides = self.sides(node)?;
        let mut lost = Vec::new();
        for side in &sides {
            let (other, mirrored) = side.mirrored(vertex);
            // A loop is at its one vertex twice as it is.
            if self.names.is_own(other) && other != vertex {
                lost.push((other, Lost::Edge(mirrored)));
            }
        }
        if self.names.is_own(vertex) {
            lost.extend(sides.iter().map(|side| (vertex, Lost::Edge(*side))));
            let here = self.view().here(vertex)?;
            let own = contents::all(&self.graph, here)?.into_iter();
            lost.extend(own.map(|its| (vertex, its)));
        }
        self.graph
            .remove_node(node)
            .map_err(|source| self.failed(source))?;
        self.names.part(vertex, count_of(&sides));
        self.names.remove(vertex);
        for other in sides.iter().map(Side::other) {
            if other != vertex {
                self.names.part(other, 1);
            }
            self.forget(other);
        }
        Ok(lost)
    }

    /// Every edge at `node`, as the node sees it.
    fn sides(&self, node: NodeId) -> Result<Vec<Side>, Error> {
        let mut sides = Vec::new();
        for (label, direction) in edges::kinds(&self.graph, node) {
            let side = |other, value| {
                let other = self.view().vertex(other)?;
                Ok(Side::new(label, direction, other).carrying(value))
            };
            sides.extend(edges::directed(&self.graph, node, label, direction, side)?);
        }
        Ok(sides)
    }
}
