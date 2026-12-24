//! A namespace's graph as a query reads it.

use lara_graph::NodeLabel;
use oleaph_gql::{Carried, Fragment, Graph, Parted, record_key};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};
use oleaph_shard::NamespaceId;

use super::Snapshot;
use crate::shards::{Error, Shards};

/// The graph of a namespace as of one moment, for a query to run over.
#[derive(Debug)]
pub struct Moment<'shards, S>(Snapshot<'shards, S>);

impl<'shards, S: Shards> Moment<'shards, S> {
    /// The graph of `namespace` on `shards` as it is now.
    #[must_use]
    pub fn now(shards: &'shards S, namespace: NamespaceId) -> Self {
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

    async fn records(&self, vertices: &[GlobalVertexId]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let keys: Vec<_> = vertices.iter().copied().map(record_key).collect();
        self.0.values(keys).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        self.0.vertices(label).await
    }
}

impl<S: Shards> Parted for Moment<'_, S> {
    async fn carry(&self, fragment: Fragment) -> Result<Carried, Error> {
        self.0.carry(fragment).await
    }
}
