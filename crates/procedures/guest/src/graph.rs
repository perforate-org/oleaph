//! The space's graph, as a procedure reads and changes it.

#[cfg(feature = "gql")]
pub mod gql;
mod sub_graph;
mod told;

use std::marker::PhantomData;
use std::ops::Deref;

use lara_graph::{Direction, EdgeLabel, NodeLabel, Property, Value};
use oleaph_data::NodeId;
use oleaph_paths::Route;

pub use self::sub_graph::SubGraph;
use self::sub_graph::{After, Within};
use self::told::{bits, edge_value, kind, node, property_value, typed, width};

use crate::__bindings::oleaph::db::graph as host;
use crate::error::{Error, Refusal};

/// The graph of the app's space, to read: nodes, and labeled, directed
/// edges between them.
///
/// It works as a `lara_graph::Graph` does, under the same names, and takes the
/// same labels. A read sees what the call changed before. What it reaches
/// on other shards than the call's is told under
/// [the graph](crate#the-graph).
///
/// Every method is refused, with [`Refusal::Missing`], a node that is not
/// there.
#[derive(Debug, Clone)]
pub struct Graph<'call> {
    _call: PhantomData<&'call ()>,
    within: Within,
}

/// The graph of the app's space, to read and to change: its changes
/// apply with the call's writes, when it replies, and none of them when it
/// fails.
///
/// A call that may not write is refused each change
/// ([`Refusal::ReadOnly`]).
#[derive(Debug)]
pub struct GraphMut<'call> {
    graph: Graph<'call>,
}

impl Graph<'_> {
    pub(crate) const fn __new() -> Self {
        Self {
            _call: PhantomData,
            within: Within::all(),
        }
    }

    /// The part of the graph that `chosen` says, which is a graph like any: the
    /// rest is not there. A part of a part has what is in both.
    ///
    /// It copies nothing. It looks at each node that an edge leads to, so
    /// reading it takes longer than reading all of the graph.
    #[must_use]
    pub fn sub_graph(&self, chosen: SubGraph) -> Self {
        Self {
            _call: PhantomData,
            within: self.within.and(chosen),
        }
    }

    /// The nodes `a`'s edges of `label` lead to:
    /// [`Graph::neighbors_directed`] outgoing.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub fn neighbors<V>(&self, a: NodeId, label: EdgeLabel<V>) -> Result<Vec<NodeId>, Error> {
        self.neighbors_directed(a, label, Direction::Outgoing)
    }

    /// The nodes at the other end of `a`'s edges of `label` in
    /// `direction`, once for each edge, in no set order.
    ///
    /// # Errors
    ///
    /// When the database refuses it: notably [`Refusal::Crowded`] when `a`
    /// has more than 65,536 of them.
    pub fn neighbors_directed<V>(
        &self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<NodeId>, Error> {
        self.within.hold(&[a])?;
        if !self.within.has_edges(label) {
            return Ok(Vec::new());
        }
        let found = host::neighbors_directed(bits(a), label.id(), directed(direction));
        let mut found = [found.map_err(Refusal::from)?];
        self.within.retain(&mut found, |b| *b)?;
        Ok(found.into_iter().flatten().map(node).collect())
    }

    /// What [`Graph::neighbors_directed`] finds of each of `nodes`, in their
    /// order. To go on from many nodes, as to the friends of friends, ask
    /// for them all at once: a call across shards runs again for what it
    /// lacks of the others, once for all of these and not for each.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`], and [`Refusal::Crowded`] when they
    /// have more than 65,536 edges between them.
    pub fn neighbors_each<V>(
        &self,
        nodes: &[NodeId],
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<Vec<NodeId>>, Error> {
        self.within.hold(nodes)?;
        self.beside(nodes, label, direction)
    }

    /// The same of `nodes` that are in it.
    fn beside<V>(
        &self,
        nodes: &[NodeId],
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<Vec<NodeId>>, Error> {
        if !self.within.has_edges(label) {
            return Ok(vec![Vec::new(); nodes.len()]);
        }
        let nodes: Vec<u64> = nodes.iter().copied().map(bits).collect();
        let found = host::neighbors_each(&nodes, label.id(), directed(direction));
        let mut found = found.map_err(Refusal::from)?;
        self.within.retain(&mut found, |b| *b)?;
        let each = |bits: Vec<u64>| bits.into_iter().map(node).collect();
        Ok(found.into_iter().map(each).collect())
    }

    /// One of the shortest ways from `a` to `b` by edges of `label` in
    /// `direction`: the nodes on it, `a` first and `b` last. There is none if
    /// no edges lead there.
    ///
    /// It searches from both ends, so that it reads a part only of what is
    /// near either.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub fn shortest_path<V>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Option<Vec<NodeId>>, Error> {
        self.within.hold(&[a, b])?;
        let mut route = Route::between(a, b, direction);
        while let Some((taken, nodes)) = route.wanted() {
            route.found(self.beside(&nodes, label, taken)?);
        }
        Ok(route.vertices())
    }

    /// The nodes [`Graph::neighbors_directed`] finds, each with what its
    /// edge carries.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`], and [`Refusal::Mistyped`] when the
    /// edges carry no `V`.
    pub fn edges_directed<V: Value>(
        &self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<(NodeId, V)>, Error> {
        self.within.hold(&[a])?;
        if !self.within.has_edges(label) {
            return Ok(Vec::new());
        }
        let found = host::edges_directed(bits(a), label.id(), directed(direction));
        let mut found = [found.map_err(Refusal::from)?];
        self.within.retain(&mut found, |(b, _)| *b)?;
        found
            .into_iter()
            .flatten()
            .map(|(b, value)| Ok((node(b), edge_value(value.as_ref())?)))
            .collect()
    }

    /// What an edge from `a` to `b` carries, if there is one: the least
    /// value, by its bytes, of several.
    ///
    /// # Errors
    ///
    /// As [`Graph::edges_directed`].
    pub fn edge_value<V: Value>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<Option<V>, Error> {
        let found = self.between([a, b], label)?;
        let least = found.first();
        least.map(|value| edge_value(value.as_ref())).transpose()
    }

    /// Whether there is an edge from `a` to `b`.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub fn contains_edge<V>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<bool, Error> {
        Ok(!self.between([a, b], label)?.is_empty())
    }

    /// What each edge from the one to the other carries.
    fn between<V>(
        &self,
        ends: [NodeId; 2],
        label: EdgeLabel<V>,
    ) -> Result<Vec<Option<host::Value>>, Error> {
        self.within.hold(&ends)?;
        if !self.within.has_edges(label) {
            return Ok(Vec::new());
        }
        let [a, b] = ends.map(bits);
        Ok(host::edges_between(a, b, label.id()).map_err(Refusal::from)?)
    }

    /// How many edges of `label` `a` has in `direction`.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn degree<V>(
        &self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<u32, Error> {
        if !(self.within.has_all_nodes() && self.within.has_edges(label)) {
            let found = self.neighbors_directed(a, label, direction)?;
            return Ok(u32::try_from(found.len()).unwrap_or(u32::MAX));
        }
        let found = host::degree(bits(a), label.id(), directed(direction));
        Ok(found.map_err(Refusal::from)?)
    }

    /// What `node` has under `property`, if anything.
    ///
    /// # Errors
    ///
    /// When the database refuses it, and [`Refusal::Mistyped`] when it is no
    /// `V`.
    pub fn property<V: Value>(
        &self,
        node: NodeId,
        property: Property<V>,
    ) -> Result<Option<V>, Error> {
        self.within.hold(&[node])?;
        let found = host::property(bits(node), property.id()).map_err(Refusal::from)?;
        property_value(found.as_ref())
    }

    /// `node`'s labels, ascending: those that a part of the graph has it for.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn node_labels(&self, node: NodeId) -> Result<Vec<NodeLabel>, Error> {
        self.within.labels(node)
    }

    /// Whether `node` has `label`.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn has_node_label(&self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        Ok(self.node_labels(node)?.contains(&label))
    }
}

impl<'call> Deref for GraphMut<'call> {
    type Target = Graph<'call>;

    fn deref(&self) -> &Self::Target {
        &self.graph
    }
}

impl GraphMut<'_> {
    pub(crate) const fn __new() -> Self {
        Self {
            graph: Graph::__new(),
        }
    }

    /// As [`Graph::sub_graph`], to change as well. What would leave a node or
    /// an edge outside of the part is an [`Error::Outside`], and is not done. A
    /// node that goes takes all of its edges with it.
    ///
    /// A new node has no properties yet. So where the part has nodes only for
    /// what is under a property, add them to all of the graph.
    #[must_use]
    pub fn sub_graph(&mut self, chosen: SubGraph) -> Self {
        Self {
            graph: self.graph.sub_graph(chosen),
        }
    }

    /// Adds a node.
    ///
    /// # Errors
    ///
    /// As [`GraphMut::add_node_near`].
    pub fn add_node(&mut self) -> Result<NodeId, Error> {
        self.add_node_with_labels(&[])
    }

    /// Adds a node with `labels`, in any order, repeats counted once.
    ///
    /// # Errors
    ///
    /// As [`GraphMut::add_node_near`].
    pub fn add_node_with_labels(&mut self, labels: &[NodeLabel]) -> Result<NodeId, Error> {
        self.add_node_near(&[], labels)
    }

    /// Adds a node with `labels` near `neighbors`, the nodes its edges will
    /// lead to or from: in the partition of most of them while there is
    /// room, where edges between them are the cheapest. It adds no edge.
    ///
    /// Without neighbors the node goes beside the one the call added before,
    /// or anywhere on the shard the call runs on; a call that runs across
    /// shards may add it to any.
    ///
    /// # Errors
    ///
    /// When the database refuses it: a label is reserved, or the partition
    /// is full.
    pub fn add_node_near(
        &mut self,
        neighbors: &[NodeId],
        labels: &[NodeLabel],
    ) -> Result<NodeId, Error> {
        let labels: Vec<_> = labels.iter().map(|label| label.id()).collect();
        self.within.hold(neighbors)?;
        self.within.takes(&labels)?;
        let neighbors: Vec<_> = neighbors.iter().copied().map(bits).collect();
        let added = host::add_node(&labels, &neighbors).map_err(Refusal::from)?;
        Ok(node(added))
    }

    /// Removes `node` with its labels, its properties and every edge at it,
    /// and what queries keep of them.
    /// What a [`Map`](crate::Map) keeps under it is not the graph's, and
    /// stays.
    ///
    /// # Errors
    ///
    /// When the database refuses it: notably [`Refusal::Crowded`] when it
    /// has more than 16,384 edges.
    pub fn remove_node(&mut self, node: NodeId) -> Result<(), Error> {
        self.within.hold(&[node])?;
        Ok(host::remove_node(bits(node)).map_err(Refusal::from)?)
    }

    /// Makes two nodes one: `keep` gets the edges of `other`, its labels, and
    /// the properties that `keep` lacks, and `other` is gone. An edge between
    /// the two goes too. What a [`Map`](crate::Map) keeps under `other` is not
    /// the graph's, and stays.
    ///
    /// # Errors
    ///
    /// When the database refuses it: notably [`Refusal::Missing`] when one of
    /// them is not there, and [`Refusal::Crowded`] when `other` has more than
    /// 16,384 edges.
    pub fn merge_nodes(&mut self, keep: NodeId, other: NodeId) -> Result<(), Error> {
        self.within.hold(&[keep, other])?;
        Ok(host::merge_nodes(bits(keep), bits(other)).map_err(Refusal::from)?)
    }

    /// Adds an edge from `a` to `b`, alongside any there is already.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn add_edge(&mut self, a: NodeId, b: NodeId, label: EdgeLabel) -> Result<(), Error> {
        self.join([a, b], label, None)
    }

    fn join<V>(
        &self,
        ends: [NodeId; 2],
        label: EdgeLabel<V>,
        value: Option<&host::Value>,
    ) -> Result<(), Error> {
        self.within.hold(&ends)?;
        if !self.within.has_edges(label) {
            return Err(Error::Outside);
        }
        let [a, b] = ends.map(bits);
        Ok(host::add_edge(a, b, label.id(), value).map_err(Refusal::from)?)
    }

    /// Adds an edge from `a` to `b` as [`GraphMut::add_edge`] does, unless
    /// that closes a cycle of edges of `label`. So no folder is within
    /// itself, however many are between:
    ///
    /// ```ignore
    /// update.graph().add_edge_acyclic(folder, inner, CONTAINS)?;
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Cycle`] when it closes one, and when the database refuses it.
    pub fn add_edge_acyclic(
        &mut self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel,
    ) -> Result<(), Error> {
        if self
            .shortest_path(b, a, label, Direction::Outgoing)?
            .is_some()
        {
            return Err(Error::Cycle);
        }
        self.add_edge(a, b, label)
    }

    /// Adds an edge from `a` to `b` that carries `value`.
    ///
    /// The edges of a label all carry values of one type, or all none, as
    /// the first of each partition does.
    ///
    /// # Errors
    ///
    /// When the database refuses it: notably [`Refusal::Mistyped`] when the
    /// label's edges carry values of another type, and [`Refusal::Unkept`]
    /// unless a `V` is 1 to 16 bytes wide, or 20, 24, 28 or 32.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a value is given as lara-graph takes it"
    )]
    pub fn add_edge_with_value<V: Value>(
        &mut self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
        value: V,
    ) -> Result<(), Error> {
        let carried = typed::<V>(&value.to_bytes());
        self.join([a, b], label, Some(&carried))
    }

    /// Removes one edge from `a` to `b`, returning whether there was one. Of
    /// several, it removes one that carries the least value, by its bytes.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn remove_edge<V>(
        &mut self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<bool, Error> {
        self.within.hold(&[a, b])?;
        if !self.within.has_edges(label) {
            return Ok(false);
        }
        Ok(host::remove_edge(bits(a), bits(b), label.id()).map_err(Refusal::from)?)
    }

    /// Gives `node` `value` under `property`, in place of any it had.
    ///
    /// The values of a property are all of one type, that of the first of
    /// each partition.
    ///
    /// # Errors
    ///
    /// As [`GraphMut::add_edge_with_value`].
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a value is given as lara-graph takes it"
    )]
    pub fn set_property<V: Value>(
        &mut self,
        node: NodeId,
        property: Property<V>,
        value: V,
    ) -> Result<(), Error> {
        let kept = typed::<V>(&value.to_sortable_bytes());
        let after = After::Property(property.id(), Some(&kept));
        self.within.keeps(node, &after)?;
        Ok(host::set_property(bits(node), property.id(), &kept).map_err(Refusal::from)?)
    }

    /// Takes away what `node` has under `property`, returning what it was.
    ///
    /// # Errors
    ///
    /// As [`GraphMut::set_property`].
    pub fn remove_property<V: Value>(
        &mut self,
        node: NodeId,
        property: Property<V>,
    ) -> Result<Option<V>, Error> {
        let width = u8::try_from(width::<V>()).map_err(|_wide| Refusal::Unkept)?;
        let after = After::Property(property.id(), None);
        self.within.keeps(node, &after)?;
        let was = host::remove_property(bits(node), property.id(), kind::<V>(), width);
        property_value(was.map_err(Refusal::from)?.as_ref())
    }

    /// Gives `node` `label`, returning whether it is new to it.
    ///
    /// # Errors
    ///
    /// When the database refuses it: notably [`Refusal::Reserved`].
    pub fn add_node_label(&mut self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        self.within.keeps(node, &After::Labeled(label.id()))?;
        Ok(host::add_node_label(bits(node), label.id()).map_err(Refusal::from)?)
    }

    /// Takes `label` away from `node`, returning whether it had it.
    ///
    /// # Errors
    ///
    /// As [`GraphMut::add_node_label`].
    pub fn remove_node_label(&mut self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        if !self.within.labels(node)?.contains(&label) {
            return Ok(false);
        }
        self.within.keeps(node, &After::Unlabeled(label.id()))?;
        Ok(host::remove_node_label(bits(node), label.id()).map_err(Refusal::from)?)
    }
}

const fn directed(direction: Direction) -> host::Direction {
    match direction {
        Direction::Outgoing => host::Direction::Outgoing,
        Direction::Incoming => host::Direction::Incoming,
        Direction::Undirected => host::Direction::Undirected,
    }
}
