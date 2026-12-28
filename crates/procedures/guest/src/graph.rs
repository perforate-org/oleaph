//! The space's graph, as a procedure reads and changes it.

use std::marker::PhantomData;
use std::ops::Deref;

use lara_graph::{Direction, EdgeLabel, NodeLabel, Property, Value, ValueKind};
use oleaph_data::NodeId;
use oleaph_paths::Route;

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
#[derive(Debug, Clone, Copy)]
pub struct Graph<'call> {
    _call: PhantomData<&'call ()>,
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
        Self { _call: PhantomData }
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
        let found = host::neighbors_directed(bits(a), label.id(), directed(direction));
        Ok(found
            .map_err(Refusal::from)?
            .into_iter()
            .map(node)
            .collect())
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
        let nodes: Vec<u64> = nodes.iter().copied().map(bits).collect();
        let found = host::neighbors_each(&nodes, label.id(), directed(direction));
        let each = |bits: Vec<u64>| bits.into_iter().map(node).collect();
        Ok(found
            .map_err(Refusal::from)?
            .into_iter()
            .map(each)
            .collect())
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
        let mut route = Route::between(a, b, direction);
        while let Some((taken, nodes)) = route.wanted() {
            route.found(self.neighbors_each(&nodes, label, taken)?);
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
        let found = host::edges_directed(bits(a), label.id(), directed(direction));
        found
            .map_err(Refusal::from)?
            .into_iter()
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
        let found = host::edges_between(bits(a), bits(b), label.id()).map_err(Refusal::from)?;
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
        let found = host::edges_between(bits(a), bits(b), label.id()).map_err(Refusal::from)?;
        Ok(!found.is_empty())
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
        let found = host::property(bits(node), property.id()).map_err(Refusal::from)?;
        property_value(found.as_ref())
    }

    /// `node`'s labels, ascending.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn node_labels(&self, node: NodeId) -> Result<Vec<NodeLabel>, Error> {
        let found = host::node_labels(bits(node)).map_err(Refusal::from)?;
        Ok(found.into_iter().map(NodeLabel::new).collect())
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
        Ok(host::merge_nodes(bits(keep), bits(other)).map_err(Refusal::from)?)
    }

    /// Adds an edge from `a` to `b`, alongside any there is already.
    ///
    /// # Errors
    ///
    /// When the database refuses it.
    pub fn add_edge(&mut self, a: NodeId, b: NodeId, label: EdgeLabel) -> Result<(), Error> {
        Ok(host::add_edge(bits(a), bits(b), label.id(), None).map_err(Refusal::from)?)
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
        let added = host::add_edge(bits(a), bits(b), label.id(), Some(&carried));
        Ok(added.map_err(Refusal::from)?)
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
        let was = host::remove_property(bits(node), property.id(), kind::<V>(), width);
        property_value(was.map_err(Refusal::from)?.as_ref())
    }

    /// Gives `node` `label`, returning whether it is new to it.
    ///
    /// # Errors
    ///
    /// When the database refuses it: notably [`Refusal::Reserved`].
    pub fn add_node_label(&mut self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        Ok(host::add_node_label(bits(node), label.id()).map_err(Refusal::from)?)
    }

    /// Takes `label` away from `node`, returning whether it had it.
    ///
    /// # Errors
    ///
    /// As [`GraphMut::add_node_label`].
    pub fn remove_node_label(&mut self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        Ok(host::remove_node_label(bits(node), label.id()).map_err(Refusal::from)?)
    }
}

/// The integer the host knows `node` as: its key's bytes, from the highest.
const fn bits(node: NodeId) -> u64 {
    let [high, low] = node.partition().to_be_bytes();
    let [a, b, c, d] = node.index().to_be_bytes();
    u64::from_be_bytes([0, 0, high, low, a, b, c, d])
}

/// The node the host knows as `bits`.
const fn node(bits: u64) -> NodeId {
    let [_, _, high, low, a, b, c, d] = bits.to_be_bytes();
    NodeId::new(
        u16::from_be_bytes([high, low]),
        u32::from_be_bytes([a, b, c, d]),
    )
}

const fn directed(direction: Direction) -> host::Direction {
    match direction {
        Direction::Outgoing => host::Direction::Outgoing,
        Direction::Incoming => host::Direction::Incoming,
        Direction::Undirected => host::Direction::Undirected,
    }
}

/// How many bytes a `V` is kept in.
fn width<V: Value>() -> usize {
    V::Bytes::default().as_ref().len()
}

/// What a `V` is.
const fn kind<V: Value>() -> host::Kind {
    match V::KIND {
        ValueKind::RawBytes => host::Kind::RawBytes,
        ValueKind::Bool => host::Kind::Bool,
        ValueKind::Unsigned => host::Kind::Unsigned,
        ValueKind::Signed => host::Kind::Signed,
        ValueKind::Float => host::Kind::Float,
        ValueKind::Custom | _ => host::Kind::Custom,
    }
}

/// The `V` kept as `bytes`, as the host takes it.
fn typed<V: Value>(bytes: &V::Bytes) -> host::Value {
    host::Value {
        kind: kind::<V>(),
        bytes: bytes.as_ref().to_vec(),
    }
}

/// The bytes that keep a `V`, when `value` is one: of its width and kind,
/// or `V` is raw bytes of its width.
fn bytes<V: Value>(value: &host::Value) -> Result<V::Bytes, Error> {
    let mut bytes = V::Bytes::default();
    let into = bytes.as_mut();
    let of = kind::<V>();
    if into.len() != value.bytes.len() || of != host::Kind::RawBytes && of != value.kind {
        return Err(Refusal::Mistyped.into());
    }
    into.copy_from_slice(&value.bytes);
    Ok(bytes)
}

/// What an edge carries, as a `V`.
fn edge_value<V: Value>(value: Option<&host::Value>) -> Result<V, Error> {
    let value = value.ok_or(Refusal::Mistyped)?;
    Ok(V::from_bytes(&bytes::<V>(value)?))
}

/// What a node has under a property, as a `V`.
fn property_value<V: Value>(value: Option<&host::Value>) -> Result<Option<V>, Error> {
    let read = |kept| Ok(V::from_sortable_bytes(&bytes::<V>(kept)?));
    value.map(read).transpose()
}

#[cfg(test)]
mod tests {
    use lara_graph::Value as _;
    use oleaph_data::{KeyPart as _, NodeId};

    use super::{bits, edge_value, host, node, property_value, typed, width};
    use crate::error::{Error, Refusal};

    #[test]
    fn a_node_is_its_keys_integer() {
        let a = NodeId::new(0x0102, 0x0304_0506);
        assert_eq!(bits(a), 0x0000_0102_0304_0506);
        assert_eq!(node(bits(a)), a);
        let mut key = Vec::new();
        a.put(&mut key);
        assert_eq!(key, bits(a).to_be_bytes());
    }

    #[test]
    fn a_value_reads_back_as_its_type_only() {
        let edge = typed::<i32>(&(-5_i32).to_bytes());
        assert_eq!(edge.bytes, (-5_i32).to_le_bytes());
        assert_eq!(width::<i32>(), edge.bytes.len());
        assert_eq!(edge_value(Some(&edge)), Ok(-5_i32));
        assert_eq!(edge_value(Some(&edge)), Ok((-5_i32).to_le_bytes()), "raw");
        let mistyped = Error::from(Refusal::Mistyped);
        assert_eq!(edge_value::<u32>(Some(&edge)), Err(mistyped), "its kind");
        assert_eq!(edge_value::<i64>(Some(&edge)), Err(mistyped), "its width");
        assert_eq!(edge_value::<i32>(None), Err(mistyped), "it carries none");

        let property = typed::<i32>(&(-5_i32).to_sortable_bytes());
        assert_eq!(property_value(Some(&property)), Ok(Some(-5_i32)));
        assert_eq!(property_value::<i32>(None), Ok(None));
        assert_eq!(property_value::<f32>(Some(&property)), Err(mistyped));
    }

    #[test]
    fn each_refusal_of_the_host_is_its_own() {
        let pairs = [
            (host::Refusal::ReadOnly, Refusal::ReadOnly),
            (host::Refusal::Missing, Refusal::Missing),
            (host::Refusal::Full, Refusal::Full),
            (host::Refusal::Mistyped, Refusal::Mistyped),
            (host::Refusal::Unkept, Refusal::Unkept),
            (host::Refusal::Reserved, Refusal::Reserved),
            (host::Refusal::Crowded, Refusal::Crowded),
            (host::Refusal::Declined, Refusal::Declined),
        ];
        for (host, own) in pairs {
            assert_eq!(Refusal::from(host), own);
        }
    }
}
