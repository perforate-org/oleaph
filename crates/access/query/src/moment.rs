//! A namespace's graph as a query reads it.

use lara_graph::NodeLabel;
use oleaph_client::{Error, Shards, Snapshot};
use oleaph_gql::Graph;
use oleaph_graph::{Ask, GlobalVertexId, Refusal};
use oleaph_shard::NamespaceId;

/// The graph of a namespace as of one moment, read by whoever asks: a
/// round trip or more for each read.
#[derive(Debug)]
pub(crate) struct Moment<'shards, S>(Snapshot<'shards, S>);

impl<'shards, S: Shards> Moment<'shards, S> {
    /// The graph of `namespace` on `shards` as it is now.
    pub(crate) fn now(shards: &'shards S, namespace: NamespaceId) -> Self {
        Self(Snapshot::now(shards, namespace))
    }
}

impl<S: Shards> Graph for Moment<'_, S> {
    type Error = Error;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Error> {
        self.0.read(asks).await
    }

    async fn values(&self, keys: Vec<Vec<u8>>) -> Result<Vec<Option<Vec<u8>>>, Error> {
        self.0.values(keys).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        self.0.vertices(label).await
    }
}
