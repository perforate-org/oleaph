//! A space's graph as a query reads it.

use lara_graph::NodeLabel;
use leaph_gql::value::uuid::Uuid;
use oleaph_gql::{
    Beginning, Carried, Fragment, Graph, Listing, Page, Paged, Parted, Question, RecordOf, Scored,
    Scoring, Sequence, Stretch, Uuids,
};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};
use oleaph_shard::SpaceId;
use oleaph_storage::Deadline;

use super::Snapshot;
use crate::shards::{Error, Shards};

/// The graph of a space as of one moment, for a query to run over.
#[derive(Debug)]
pub struct Moment<'shards, S>(Snapshot<'shards, S>);

impl<'shards, S: Shards> Moment<'shards, S> {
    /// The graph of `space` on `shards` as it is now.
    #[must_use]
    pub fn now(shards: &'shards S, space: SpaceId) -> Self {
        Self(Snapshot::now(shards, space))
    }

    /// The graph of `space` on `shards` as it was at `moment`.
    #[must_use]
    pub const fn at(shards: &'shards S, space: SpaceId, moment: Deadline) -> Self {
        Self(Snapshot::at(shards, space, moment))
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

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Error> {
        let keys: Vec<_> = records.iter().map(RecordOf::key).collect();
        self.0.values(keys).await
    }

    async fn records_within(
        &self,
        records: &[RecordOf],
        most: usize,
    ) -> Result<Option<Vec<Option<Vec<u8>>>>, Error> {
        let keys: Vec<_> = records.iter().map(RecordOf::key).collect();
        self.0.values_within(keys, most).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Error> {
        self.0.vertices(label).await
    }

    async fn count(&self, label: Option<NodeLabel>) -> Result<u64, Error> {
        self.0.count(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Error> {
        self.0.indexed(stretches).await?.listing()
    }

    async fn beginnings(&self, beginnings: &[Beginning]) -> Result<Listing, Error> {
        self.0.beginnings(beginnings).await?.listing()
    }

    async fn scored(&self, scorings: &[Scoring]) -> Result<Vec<Scored>, Error> {
        self.0.scored(scorings).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Error> {
        self.0.paged(pages).await?.paged(pages)
    }

    async fn reached(&self, sequence: Sequence) -> Result<Option<i64>, Error> {
        self.0.reached(sequence).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Error> {
        self.0.uuids(uuids, count)
    }
}

impl<S: Shards> Parted for Moment<'_, S> {
    async fn carry(&self, fragment: Fragment) -> Result<Carried, Error> {
        self.0.carry(fragment).await
    }

    async fn answer(&self, question: Question) -> Result<Option<Carried>, Error> {
        self.0.answer(&question).await
    }
}
