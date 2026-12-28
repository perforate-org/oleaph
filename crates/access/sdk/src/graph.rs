//! A space's graph, read and changed under the names `lara-graph`
//! gives the same operations on one graph.

use lara_graph::{Direction, EdgeLabel, NodeLabel, Property, Value};
use oleaph_client::{Common, Direct, Shards, Step};
use oleaph_data::NodeId;
use oleaph_graph::{
    Answer, AnyProperty, Applied, Ask, Change, Degree, EdgeIntent, EdgeValue, EdgesBetween,
    EdgesDirected, Ends, Failure, GlobalVertexId, Labeled, Neighbors, NodeLabels, PropertyOf,
    PropertyType, PropertyValue, Refusal, Removed, Vgp, is_named,
};
use oleaph_paths::Route;
use oleaph_query::{Catalog, Catalogs, Queries, Statement, Unanswered};
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

use crate::error::{Error, Unfinished};

mod extending;

/// The graph of a space: nodes and labeled, directed edges between
/// them, on however many shards.
///
/// A program numbers its labels and properties itself, below 32,768. The
/// numbers from there on go by the names of GQL and SQL, whose records and
/// indexes lie beside the graph: a change of one of them is refused here
/// ([`Refusal::ReservedLabel`], [`Refusal::ReservedProperty`]), and a query
/// makes it.
///
/// It works as a `lara_graph::Graph` does, under the same names, and
/// takes the same labels, but each method asks the shards that hold the
/// nodes. A method that reads one node reads it as its shard applied it
/// last; [`Graph::snapshot`] reads many as of one moment.
///
/// ```no_run
/// use oleaph_sdk::{Db, Direction, EdgeLabel, Error, NodeLabel, Property};
/// use oleaph_shard::SpaceId;
///
/// const PERSON: NodeLabel = NodeLabel::new(0);
/// const FOLLOWS: EdgeLabel = EdgeLabel::new(0);
/// const RATED: EdgeLabel<f32> = EdgeLabel::new(1);
/// const AGE: Property<u32> = Property::new(0);
///
/// # async fn example(shards: &impl oleaph_client::Shards) -> Result<(), Error> {
/// let graph = Db::new(shards).graph(SpaceId::DEFAULT);
/// let alice = graph.add_node_with_labels(&[PERSON]).await?;
/// let bob = graph.add_node_with_labels(&[PERSON]).await?;
/// graph.add_edge(alice, bob, FOLLOWS).await?;
///
/// assert_eq!(graph.neighbors(alice, FOLLOWS).await?, [bob]);
/// let followers = graph.neighbors_directed(bob, FOLLOWS, Direction::Incoming);
/// assert_eq!(followers.await?, [alice]);
/// assert!(graph.remove_edge(alice, bob, FOLLOWS).await?);
///
/// graph.set_property(alice, AGE, 31).await?;
/// assert_eq!(graph.property(alice, AGE).await?, Some(31));
/// graph.add_edge_with_value(alice, bob, RATED, 4.5).await?;
/// assert_eq!(graph.edge_value(alice, bob, RATED).await?, Some(4.5));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Graph<'shards, S> {
    shards: &'shards S,
    space: SpaceId,
}

impl<S> Clone for Graph<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Graph<'_, S> {}

impl<'shards, S: Shards> Graph<'shards, S> {
    /// The graph of `space` on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S, space: SpaceId) -> Self {
        Self { shards, space }
    }

    /// Adds a node: one round trip.
    ///
    /// # Errors
    ///
    /// As [`Graph::add_node_near`].
    pub async fn add_node(self) -> Result<NodeId, Error> {
        self.add_node_with_labels(&[]).await
    }

    /// Adds a node with `labels`, in any order, repeats counted once: one
    /// round trip.
    ///
    /// # Errors
    ///
    /// As [`Graph::add_node_near`].
    pub async fn add_node_with_labels(self, labels: &[NodeLabel]) -> Result<NodeId, Error> {
        self.add_node_near(&[], labels).await
    }

    /// Adds a node with `labels` near `neighbors`, the nodes its edges
    /// will lead to or from: one round trip.
    ///
    /// It adds no edge. It puts the node on the shard that holds the most
    /// of them, in the same partition while there is room, where edges
    /// between them are the cheapest: an edge between two shards takes a
    /// transaction.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when a label is reserved or the partition is
    /// full, and [`Error::Client`] as [`Direct::add_vertex`].
    pub async fn add_node_near(
        self,
        neighbors: &[NodeId],
        labels: &[NodeLabel],
    ) -> Result<NodeId, Error> {
        if labels.iter().any(|label| is_named(label.id())) {
            return Err(Refusal::ReservedLabel.into());
        }
        let neighbors: Vec<_> = neighbors.iter().copied().map(vertex).collect();
        let added = self
            .direct()
            .add_vertex(self.space, labels, &neighbors)
            .await??;
        Ok(node(added))
    }

    /// Removes `node` with its labels, its properties and every edge at it.
    ///
    /// It goes at once, wherever its edges lead: one round trip when one
    /// shard holds all of their nodes, one transaction across the shards
    /// that do otherwise. Only a node of more than 16,384 edges loses some
    /// first, in transactions of their own: whoever reads it then finds the
    /// rest, and if this fails part way they stay, for another call to
    /// remove. A node once removed never comes back, nor does its
    /// [`NodeId`]. What a [`Map`](crate::Map) keeps under it is not the
    /// graph's, and stays.
    ///
    /// One round trip more tells whether anything in the space goes by a
    /// name. If so a query removes the node, with its records and entries in
    /// indexes.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when `node` is not there, [`Error::Client`] as
    /// [`Graph::add_edge`], and [`Error::Unanswered`] when the query failed.
    pub async fn remove_node(self, node: NodeId) -> Result<(), Error> {
        let named = Catalogs::new(self.shards).read(self.space).await;
        if named.map_err(Unanswered::from)? != Catalog::default() {
            return self.remove_named(node).await;
        }
        let applied = self.change(Change::RemoveNode(vertex(node))).await?;
        let Applied::Removed = applied else {
            return Err(unexpected(applied));
        };
        Ok(())
    }

    /// Removes `node` as a query does, with what queries keep of it and of
    /// its edges.
    async fn remove_named(self, node: NodeId) -> Result<(), Error> {
        let id = vertex(node);
        let queries = Queries::new(self.shards);
        let remove = Statement::remove_node(id);
        let answer = queries.answer(self.space, &remove).await?;
        match answer.rows() {
            [row] if let [oleaph_query::Value::Int64(count)] = row.as_slice() => match count {
                0 => Err(failed(node, Failure::Missing)),
                _ => Ok(()),
            },
            _ => Err(unexpected(answer)),
        }
    }

    /// Makes two nodes one: `keep` gets the edges of `other`, its labels, and
    /// the properties that `keep` lacks, and `other` is gone. An edge between
    /// the two goes too.
    ///
    /// All of it is done at once, but for a node of more than 16,384 edges,
    /// some of which are moved first: others may find it with the rest, and if
    /// this fails part way another call goes on from there.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when one of them is not there, and
    /// [`Error::Unanswered`] when the query failed.
    pub async fn merge_nodes(self, keep: NodeId, other: NodeId) -> Result<(), Error> {
        let queries = Queries::new(self.shards);
        let merge = Statement::merge_nodes([keep, other].map(vertex));
        let answer = queries.answer(self.space, &merge).await?;
        match answer.rows() {
            [row] if let [oleaph_query::Value::Int64(count)] = row.as_slice() => {
                if *count == 0 {
                    // Whichever of the two is not there.
                    let _labels = self.node_labels(keep).await?;
                    return Err(failed(other, Failure::Missing));
                }
                Ok(())
            }
            _ => Err(unexpected(answer)),
        }
    }

    /// Adds an edge from `a` to `b`, alongside any there is already: one
    /// round trip when one shard holds both, one transaction across the
    /// two otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when a node is not there or full, and
    /// [`Error::Client`] as [`Direct::change_graph`]: notably
    /// [`oleaph_client::Error::Uncertain`] when it may or may not have
    /// applied.
    pub async fn add_edge(self, a: NodeId, b: NodeId, label: EdgeLabel) -> Result<(), Error> {
        let ends = Ends::new(vertex(a), label, vertex(b));
        let applied = self.change(Change::AddEdge(ends)).await?;
        let Applied::Linked = applied else {
            return Err(unexpected(applied));
        };
        Ok(())
    }

    /// Adds an edge from `a` to `b` that carries `value`, as
    /// [`Graph::add_edge`] adds one that carries none.
    ///
    /// The edges of a label all carry values of one type, or all none, as
    /// the first of each partition does.
    ///
    /// # Errors
    ///
    /// [`Error::Unkept`] unless `V` is 1 to 16 bytes wide, or 20, 24, 28 or
    /// 32, and as [`Graph::add_edge`]: [`Error::Refused`] too when the
    /// label's edges carry values of another type.
    pub async fn add_edge_with_value<V: Value>(
        self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
        value: V,
    ) -> Result<(), Error> {
        let ends = Ends::new(vertex(a), plain(label), vertex(b));
        let value = EdgeValue::of(&value)?;
        let applied = self
            .change(Change::AddEdgeWithValue { ends, value })
            .await?;
        let Applied::Linked = applied else {
            return Err(unexpected(applied));
        };
        Ok(())
    }

    /// Adds each `(a, b, label)` edge in order, alongside any there are
    /// already: up to 16,384 of them in one transaction, so that a long list
    /// takes far less than [`Graph::add_edge`] of each.
    ///
    /// Those of one transaction are added all at once, and others may be read
    /// or changed between two. Each edge is added once, though a message is
    /// lost.
    ///
    /// # Errors
    ///
    /// [`Unfinished`] tells which edges failed, and why, as
    /// [`Graph::add_edge`]: every edge before them was added, and none after
    /// them, so the rest of the list can be added by another call. A node
    /// that is not there is one: unlike `lara_graph`'s method of this name,
    /// this adds none.
    pub async fn extend_with_edges(
        self,
        edges: impl IntoIterator<Item = (NodeId, NodeId, EdgeLabel)>,
    ) -> Result<(), Unfinished> {
        let link = |(a, b, label)| EdgeIntent::link(Ends::new(vertex(a), label, vertex(b)));
        let edges: Vec<_> = edges.into_iter().map(link).collect();
        self.extend(&edges).await
    }

    /// Adds each `(a, b, label, value)` edge in order, which carries
    /// `value`, as [`Graph::extend_with_edges`] adds those that carry none.
    ///
    /// # Errors
    ///
    /// As [`Graph::extend_with_edges`], and as
    /// [`Graph::add_edge_with_value`].
    pub async fn extend_with_valued_edges<V: Value>(
        self,
        edges: impl IntoIterator<Item = (NodeId, NodeId, EdgeLabel<V>, V)>,
    ) -> Result<(), Unfinished> {
        let link = |(a, b, label, value): (_, _, _, V)| {
            let ends = Ends::new(vertex(a), plain(label), vertex(b));
            Ok(EdgeIntent::link_with_value(ends, EdgeValue::of(&value)?))
        };
        // How wide a value is, is the same of each.
        let edges: Result<Vec<_>, Error> = edges.into_iter().map(link).collect();
        let edges = edges.map_err(|unkept| Unfinished::new(0..1, unkept))?;
        self.extend(&edges).await
    }

    /// Removes one edge from `a` to `b`, returning whether there was one:
    /// in as many round trips as [`Graph::add_edge`]. Of several, it removes
    /// one that carries the least value, by its bytes.
    ///
    /// # Errors
    ///
    /// As [`Graph::add_edge`].
    pub async fn remove_edge<V>(
        self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<bool, Error> {
        let ends = Ends::new(vertex(a), plain(label), vertex(b));
        let applied = self.change(Change::RemoveEdge(ends)).await?;
        let Applied::Unlinked(removed) = applied else {
            return Err(unexpected(applied));
        };
        Ok(removed == Removed::Gone)
    }

    /// Gives `node` `value` under `property`, in place of any it had: one
    /// round trip.
    ///
    /// The values of a property are all of one type, that of the first of
    /// each partition.
    ///
    /// # Errors
    ///
    /// [`Error::Unkept`] when `V` is no bytes wide or more than 16,
    /// [`Error::Refused`] when `node` is not there or the property's values
    /// are of another type, and [`Error::Client`] as [`Graph::add_edge`].
    pub async fn set_property<V: Value>(
        self,
        node: NodeId,
        property: Property<V>,
        value: V,
    ) -> Result<(), Error> {
        let set = Change::SetProperty {
            vertex: vertex(node),
            property: any(property),
            value: PropertyValue::of(&value)?,
        };
        let applied = self.change(set).await?;
        let Applied::Valued(_) = applied else {
            return Err(unexpected(applied));
        };
        Ok(())
    }

    /// Takes away what `node` has under `property`, returning what it was:
    /// one round trip.
    ///
    /// # Errors
    ///
    /// As [`Graph::set_property`].
    pub async fn remove_property<V: Value>(
        self,
        node: NodeId,
        property: Property<V>,
    ) -> Result<Option<V>, Error> {
        let remove = Change::RemoveProperty {
            vertex: vertex(node),
            property: any(property),
            of: PropertyType::of::<V>()?,
        };
        let applied = self.change(remove).await?;
        let Applied::Valued(was) = applied else {
            return Err(unexpected(applied));
        };
        property_value(node, was)
    }

    /// Gives `node` `label`, returning whether it is new to it: one round
    /// trip.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when `node` is not there or full, or the label is
    /// reserved, and [`Error::Client`] as [`Graph::add_edge`].
    pub async fn add_node_label(self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        let vertex = vertex(node);
        let applied = self.change(Change::AddNodeLabel { vertex, label }).await?;
        let Applied::Labeled(labeled) = applied else {
            return Err(unexpected(applied));
        };
        Ok(labeled == Labeled::New)
    }

    /// Takes `label` away from `node`, returning whether it had it: one round
    /// trip.
    ///
    /// # Errors
    ///
    /// As [`Graph::add_node_label`].
    pub async fn remove_node_label(self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        let vertex = vertex(node);
        let applied = self
            .change(Change::RemoveNodeLabel { vertex, label })
            .await?;
        let Applied::Unlabeled(removed) = applied else {
            return Err(unexpected(applied));
        };
        Ok(removed == Removed::Gone)
    }

    /// The nodes `a`'s edges of `label` lead to:
    /// [`Graph::neighbors_directed`] outgoing.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub async fn neighbors<V>(self, a: NodeId, label: EdgeLabel<V>) -> Result<Vec<NodeId>, Error> {
        self.neighbors_directed(a, label, Direction::Outgoing).await
    }

    /// The nodes at the other end of `a`'s edges of `label` in
    /// `direction`, once for each edge, in no set order: one round trip.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when `a` is not there, and [`Error::Client`] as
    /// [`Direct::read_graph`].
    pub async fn neighbors_directed<V>(
        self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<NodeId>, Error> {
        let read = Neighbors::new(vertex(a), plain(label), direction);
        Ok(nodes(self.ask(read).await?))
    }

    /// The nodes [`Graph::neighbors_directed`] finds, each with what its edge
    /// carries.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`], and [`Error::Refused`] when the edges carry no
    /// `V`.
    pub async fn edges_directed<V: Value>(
        self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<(NodeId, V)>, Error> {
        let edges = Neighbors::new(vertex(a), plain(label), direction);
        let found = self.ask(EdgesDirected::new(edges)).await?;
        let edge = |(b, value)| Ok((node(b), edge_value(a, value)?));
        found.into_iter().map(edge).collect()
    }

    /// What an edge from `a` to `b` carries, if there is one: the least
    /// value, by its bytes, of several.
    ///
    /// # Errors
    ///
    /// As [`Graph::edges_directed`].
    pub async fn edge_value<V: Value>(
        self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<Option<V>, Error> {
        let ends = Ends::new(vertex(a), plain(label), vertex(b));
        let found = self.ask(EdgesBetween::new(ends)).await?;
        let least = found.into_iter().next();
        least.map(|value| edge_value(a, value)).transpose()
    }

    /// Whether there is an edge from `a` to `b`.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub async fn contains_edge<V>(
        self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<bool, Error> {
        let ends = Ends::new(vertex(a), plain(label), vertex(b));
        let found = self.ask(EdgesBetween::new(ends)).await?;
        Ok(!found.is_empty())
    }

    /// How many edges of `label` `a` has in `direction`.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub async fn degree<V>(
        self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<u32, Error> {
        let edges = Neighbors::new(vertex(a), plain(label), direction);
        self.ask(Degree::new(edges)).await
    }

    /// What `node` has under `property`, if anything.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`], and [`Error::Refused`] when it is no `V`.
    pub async fn property<V: Value>(
        self,
        node: NodeId,
        property: Property<V>,
    ) -> Result<Option<V>, Error> {
        let found = self
            .ask(PropertyOf::new(vertex(node), any(property)))
            .await?;
        property_value(node, found)
    }

    /// `node`'s labels, ascending.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub async fn node_labels(self, node: NodeId) -> Result<Vec<NodeLabel>, Error> {
        self.ask(NodeLabels::new(vertex(node))).await
    }

    /// Whether `node` has `label`.
    ///
    /// # Errors
    ///
    /// As [`Graph::neighbors_directed`].
    pub async fn has_node_label(self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        Ok(self.node_labels(node).await?.contains(&label))
    }

    /// The graph as it is now, for reads that must agree with each other.
    ///
    /// Now is a nanosecond on this client's clock. A change made after this,
    /// but which its shard stamps no later, is seen, by every read of the
    /// snapshot alike: one within the nanosecond, or one that comes to a
    /// Byzantine fault tolerant shard, whose time trails the clocks of its
    /// replicas, before the snapshot is first read there.
    #[must_use]
    pub fn snapshot(self) -> Snapshot<'shards, S> {
        Snapshot {
            reads: oleaph_client::Snapshot::now(self.shards, self.space),
        }
    }

    const fn direct(self) -> Direct<'shards, S> {
        Direct::new(self.shards)
    }

    /// What `ask` finds.
    async fn ask<A: Ask>(self, ask: A) -> Result<A::Found, Error> {
        Ok(self.direct().read_graph(self.space, ask).await??)
    }

    /// What `change` did.
    async fn change(self, change: Change) -> Result<Applied, Error> {
        let change = change.by_number()?;
        match self.direct().change_graph(self.space, change).await? {
            Answer::Applied(applied) => Ok(applied),
            Answer::Refused(refusal) => Err(refusal.into()),
            other => Err(unexpected(other)),
        }
    }
}

/// A space's graph as of one moment, whichever shards hold it.
///
/// Its reads agree with each other: an edge added or removed meanwhile is
/// seen by all of them or by none. A shard remembers its graph a while
/// back only, so take one, read, and drop it.
#[derive(Debug)]
pub struct Snapshot<'shards, S> {
    reads: oleaph_client::Snapshot<'shards, S>,
}

impl<S: Shards> Snapshot<'_, S> {
    /// The moment it sees the graph as of.
    #[must_use]
    pub const fn moment(&self) -> Deadline {
        self.reads.moment()
    }

    /// The nodes `a`'s edges of `label` lead to:
    /// [`Snapshot::neighbors_directed`] outgoing.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn neighbors<V>(&self, a: NodeId, label: EdgeLabel<V>) -> Result<Vec<NodeId>, Error> {
        self.neighbors_directed(a, label, Direction::Outgoing).await
    }

    /// The nodes at the other end of `a`'s edges of `label` in
    /// `direction`, as [`Graph::neighbors_directed`] says.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn neighbors_directed<V>(
        &self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<NodeId>, Error> {
        let found = self.neighbors_each(&[a], label, direction).await?;
        Ok(found.into_iter().flatten().collect())
    }

    /// What [`Snapshot::neighbors_directed`] finds of each of `nodes`, in
    /// their order: every shard that holds some is asked at once.
    ///
    /// # Errors
    ///
    /// [`Error::Refused`] when one of them is not there, and
    /// [`Error::Client`] as [`oleaph_client::Snapshot::read`]:
    /// notably [`oleaph_client::Error::Unsettled`] when a shard no longer
    /// knows its graph at the moment, and a new snapshot may do.
    pub async fn neighbors_each<V>(
        &self,
        nodes: &[NodeId],
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<Vec<NodeId>>, Error> {
        let label = plain(label);
        let reads: Vec<_> = nodes
            .iter()
            .map(|a| Neighbors::new(vertex(*a), label, direction))
            .collect();
        let found = self.reads.read(&reads).await?;
        found
            .into_iter()
            .map(|found| Ok(self::nodes(found?)))
            .collect()
    }

    /// The nodes [`Snapshot::neighbors_directed`] finds, each with what its edge
    /// carries.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`], and [`Error::Refused`] when the edges carry no
    /// `V`.
    pub async fn edges_directed<V: Value>(
        &self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<(NodeId, V)>, Error> {
        let edges = Neighbors::new(vertex(a), plain(label), direction);
        let found = self.ask(EdgesDirected::new(edges)).await?;
        let edge = |(b, value)| Ok((node(b), edge_value(a, value)?));
        found.into_iter().map(edge).collect()
    }

    /// What an edge from `a` to `b` carries, if there is one: the least
    /// value, by its bytes, of several.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::edges_directed`].
    pub async fn edge_value<V: Value>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<Option<V>, Error> {
        let ends = Ends::new(vertex(a), plain(label), vertex(b));
        let found = self.ask(EdgesBetween::new(ends)).await?;
        let least = found.into_iter().next();
        least.map(|value| edge_value(a, value)).transpose()
    }

    /// Whether there is an edge from `a` to `b`.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn contains_edge<V>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
    ) -> Result<bool, Error> {
        let ends = Ends::new(vertex(a), plain(label), vertex(b));
        let found = self.ask(EdgesBetween::new(ends)).await?;
        Ok(!found.is_empty())
    }

    /// How many edges of `label` `a` has in `direction`.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn degree<V>(
        &self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<u32, Error> {
        let edges = Neighbors::new(vertex(a), plain(label), direction);
        self.ask(Degree::new(edges)).await
    }

    /// What `node` has under `property`, if anything.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`], and [`Error::Refused`] when it is no `V`.
    pub async fn property<V: Value>(
        &self,
        node: NodeId,
        property: Property<V>,
    ) -> Result<Option<V>, Error> {
        let found = self
            .ask(PropertyOf::new(vertex(node), any(property)))
            .await?;
        property_value(node, found)
    }

    /// `node`'s labels, ascending.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn node_labels(&self, node: NodeId) -> Result<Vec<NodeLabel>, Error> {
        self.ask(NodeLabels::new(vertex(node))).await
    }

    /// Whether `node` has `label`.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn has_node_label(&self, node: NodeId, label: NodeLabel) -> Result<bool, Error> {
        Ok(self.node_labels(node).await?.contains(&label))
    }

    /// What [`Snapshot::property`] finds of each of `nodes`, in their order:
    /// every shard that holds some is asked at once.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::property`].
    pub async fn property_each<V: Value>(
        &self,
        nodes: &[NodeId],
        property: Property<V>,
    ) -> Result<Vec<Option<V>>, Error> {
        let of = |node: &NodeId| PropertyOf::new(vertex(*node), any(property));
        let asks: Vec<_> = nodes.iter().map(of).collect();
        let found = self.reads.read(&asks).await?;
        nodes
            .iter()
            .zip(found)
            .map(|(node, found)| property_value(*node, found?))
            .collect()
    }

    /// The nodes that both `a` and `b` have edges of `label` to in
    /// `direction`, each once, in ascending order.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn common_neighbors<V>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<NodeId>, Error> {
        let step = Step::new(plain(label), direction);
        let common = Common::new([vertex(a), vertex(b)], step);
        Ok(nodes(self.reads.common(common).await??))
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
    /// As [`Snapshot::neighbors_each`].
    pub async fn shortest_path<V>(
        &self,
        a: NodeId,
        b: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Option<Vec<NodeId>>, Error> {
        let mut route = Route::between(a, b, direction);
        while let Some((taken, nodes)) = route.wanted() {
            route.found(self.neighbors_each(&nodes, label, taken).await?);
        }
        Ok(route.vertices())
    }

    /// The nodes that `steps` lead to from `starts`, hop by hop, each
    /// once, in ascending order. A shard that holds every node reached
    /// takes the hops from there on itself; otherwise each hop asks every
    /// shard that holds some of them at once.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn follow(&self, starts: &[NodeId], steps: &[Step]) -> Result<Vec<NodeId>, Error> {
        let starts: Vec<_> = starts.iter().copied().map(vertex).collect();
        let reached = self.reads.follow(starts, steps).await??;
        Ok(nodes(reached))
    }

    /// What `ask` finds.
    async fn ask<A: Ask + Sync>(&self, ask: A) -> Result<A::Found, Error> {
        let found = self.reads.read(&[ask]).await?;
        let found = found.into_iter().next();
        Ok(found.ok_or_else(|| unexpected("no answer"))??)
    }
}

/// What an edge of `a` carries, as a `V`.
fn edge_value<V: Value>(a: NodeId, value: Option<EdgeValue>) -> Result<V, Error> {
    let value = value.and_then(|value| value.read());
    value.ok_or_else(|| mistyped(a))
}

/// What `node` has under a property, as a `V`.
fn property_value<V: Value>(
    node: NodeId,
    value: Option<PropertyValue>,
) -> Result<Option<V>, Error> {
    let read = |kept: PropertyValue| kept.read().ok_or_else(|| mistyped(node));
    value.map(read).transpose()
}

/// What `node` or an edge of it has is of another type than asked for, as its
/// partition would say of a change.
fn mistyped(node: NodeId) -> Error {
    failed(node, Failure::Mistyped)
}

/// The refusal of `node`'s partition for `failure`.
fn failed(node: NodeId, failure: Failure) -> Error {
    let vgp = Vgp::new(node.partition());
    Refusal::Failed { vgp, failure }.into()
}

/// `property` without the type of its values, which travels with them.
const fn any<V>(property: Property<V>) -> AnyProperty {
    AnyProperty::new(property.id())
}

/// `label` without the type of its edges' values, which travels with them.
const fn plain<V>(label: EdgeLabel<V>) -> EdgeLabel {
    EdgeLabel::new(label.id())
}

/// The vertex the shards know `node` as.
fn vertex(node: NodeId) -> GlobalVertexId {
    GlobalVertexId::new(
        Vgp::new(node.partition()),
        lara_graph::NodeId::new(node.index()),
    )
}

/// The node `vertex` is.
const fn node(vertex: GlobalVertexId) -> NodeId {
    let [_, _, high, low, a, b, c, d] = vertex.to_bits().to_be_bytes();
    NodeId::new(
        u16::from_be_bytes([high, low]),
        u32::from_be_bytes([a, b, c, d]),
    )
}

fn nodes(vertices: impl IntoIterator<Item = GlobalVertexId>) -> Vec<NodeId> {
    vertices.into_iter().map(node).collect()
}

/// The shards answered another question than the one asked.
fn unexpected(answer: impl std::fmt::Debug) -> Error {
    oleaph_client::Error::Failed(format!("not what was asked: {answer:?}")).into()
}
