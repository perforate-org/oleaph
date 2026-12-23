//! A namespace's graph, read and changed under the names `lara-graph`
//! gives the same operations on one graph.

use std::collections::BTreeSet;

use lara_graph::{Direction, EdgeLabel, NodeLabel};
use oleaph_client::{Direct, Shards, Step};
use oleaph_data::NodeId;
use oleaph_graph::{Answer, Applied, Change, Ends, GlobalVertexId, Neighbors, Removed, Vgp};
use oleaph_shard::NamespaceId;
use oleaph_storage::Deadline;

use crate::error::Error;

/// The graph of a namespace: nodes and labeled, directed edges between
/// them, on however many shards.
///
/// It works as a `lara_graph::Graph` does, under the same names, and
/// takes the same labels, but each method asks the shards that hold the
/// nodes. A method that reads one node reads it as its shard applied it
/// last; [`Graph::snapshot`] reads many as of one moment.
///
/// ```no_run
/// use oleaph_sdk::{Db, Direction, EdgeLabel, Error, NodeLabel};
/// use oleaph_shard::NamespaceId;
///
/// const PERSON: NodeLabel = NodeLabel::new(0);
/// const FOLLOWS: EdgeLabel = EdgeLabel::new(0);
///
/// # async fn example(shards: &impl oleaph_client::Shards) -> Result<(), Error> {
/// let graph = Db::new(shards).graph(NamespaceId::DEFAULT);
/// let alice = graph.add_node_with_labels(&[PERSON]).await?;
/// let bob = graph.add_node_with_labels(&[PERSON]).await?;
/// graph.add_edge(alice, bob, FOLLOWS).await?;
///
/// assert_eq!(graph.neighbors(alice, FOLLOWS).await?, [bob]);
/// let followers = graph.neighbors_directed(bob, FOLLOWS, Direction::Incoming);
/// assert_eq!(followers.await?, [alice]);
/// assert!(graph.remove_edge(alice, bob, FOLLOWS).await?);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Graph<'shards, S> {
    shards: &'shards S,
    namespace: NamespaceId,
}

impl<S> Clone for Graph<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Graph<'_, S> {}

impl<'shards, S: Shards> Graph<'shards, S> {
    /// The graph of `namespace` on `shards`.
    #[must_use]
    pub const fn new(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self { shards, namespace }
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
        let neighbors: Vec<_> = neighbors.iter().copied().map(vertex).collect();
        let added = self
            .direct()
            .add_vertex(self.namespace, labels, &neighbors)
            .await??;
        Ok(node(added))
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
        match self.change(Change::AddEdge(ends)).await? {
            Applied::Linked => Ok(()),
            other @ (Applied::Added(_) | Applied::Unlinked(_) | _) => Err(unexpected(other)),
        }
    }

    /// Removes one edge from `a` to `b`, returning whether there was one:
    /// in as many round trips as [`Graph::add_edge`].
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
        match self.change(Change::RemoveEdge(ends)).await? {
            Applied::Unlinked(removed) => Ok(removed == Removed::Gone),
            other @ (Applied::Added(_) | Applied::Linked | _) => Err(unexpected(other)),
        }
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
    /// [`Direct::neighbors`].
    pub async fn neighbors_directed<V>(
        self,
        a: NodeId,
        label: EdgeLabel<V>,
        direction: Direction,
    ) -> Result<Vec<NodeId>, Error> {
        let read = Neighbors::new(vertex(a), plain(label), direction);
        let found = self.direct().neighbors(self.namespace, read).await??;
        Ok(nodes(found))
    }

    /// The graph as it is now, for reads that must agree with each other.
    #[must_use]
    pub fn snapshot(self) -> Snapshot<'shards, S> {
        Snapshot {
            reads: oleaph_client::Snapshot::now(self.shards, self.namespace),
        }
    }

    const fn direct(self) -> Direct<'shards, S> {
        Direct::new(self.shards)
    }

    /// What `change` did.
    async fn change(self, change: Change) -> Result<Applied, Error> {
        match self.direct().change_graph(self.namespace, change).await? {
            Answer::Applied(applied) => Ok(applied),
            Answer::Refused(refusal) => Err(refusal.into()),
            other => Err(unexpected(other)),
        }
    }
}

/// A namespace's graph as of one moment, whichever shards hold it.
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
    /// [`Error::Client`] as [`oleaph_client::Snapshot::neighbors`]:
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
        let found = self.reads.neighbors(&reads).await?;
        found
            .into_iter()
            .map(|found| Ok(self::nodes(found?)))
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
        let found = self.neighbors_each(&[a, b], label, direction).await?;
        let mut sets = found.into_iter().map(BTreeSet::from_iter);
        let (of_a, of_b): (BTreeSet<_>, BTreeSet<_>) = (
            sets.next().unwrap_or_default(),
            sets.next().unwrap_or_default(),
        );
        Ok(of_a.intersection(&of_b).copied().collect())
    }

    /// The nodes that `steps` lead to from `starts`, hop by hop, each
    /// once, in ascending order. Each hop asks every shard that holds
    /// some of the nodes reached at once.
    ///
    /// # Errors
    ///
    /// As [`Snapshot::neighbors_each`].
    pub async fn follow(&self, starts: &[NodeId], steps: &[Step]) -> Result<Vec<NodeId>, Error> {
        let starts: Vec<_> = starts.iter().copied().map(vertex).collect();
        let reached = self.reads.follow(starts, steps).await??;
        Ok(nodes(reached))
    }
}

/// `label` without the type of its edges' values, which a read of their
/// ends does not touch.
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
