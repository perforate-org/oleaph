//! A graph that is all in one part, which answers whole queries.

use std::convert::Infallible;

use futures_util::FutureExt as _;
use lara_graph::NodeLabel;
use oleaph_gql::{
    Apart, Carried, Distance, Effort, Fragment, Graph, Listing, Page, Paged, Parted, Question,
    RecordOf, Stretch, Told, Uuid, Uuids,
};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};

use super::Held;

/// How many rows a question may take and make at first.
const FEW: usize = 12;

/// All of a [`Held`] as whoever answers for part of a graph reads it.
struct All<'h>(&'h Held);

/// What reading a [`Held`] came to, which never fails.
fn sure<T>(read: impl Future<Output = Result<T, Infallible>>) -> Result<T, Apart<Infallible>> {
    let Ok(read) = read.now_or_never().unwrap();
    Ok(read)
}

impl Graph for All<'_> {
    type Error = Apart<Infallible>;

    const DISTANCE: Distance = Distance::Near;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Apart<Infallible>> {
        sure(self.0.read(asks))
    }

    async fn records(
        &self,
        records: &[RecordOf],
    ) -> Result<Vec<Option<Vec<u8>>>, Apart<Infallible>> {
        sure(self.0.records(records))
    }

    async fn vertices(
        &self,
        label: Option<NodeLabel>,
    ) -> Result<Vec<GlobalVertexId>, Apart<Infallible>> {
        sure(self.0.vertices(label))
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Apart<Infallible>> {
        sure(self.0.listing(stretches))
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Apart<Infallible>> {
        sure(self.0.paged(pages))
    }
}

/// A [`Held`] of one part.
pub(crate) struct Gathered<'h>(pub &'h Held);

impl Graph for Gathered<'_> {
    type Error = Infallible;

    async fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> Result<Vec<Result<A::Found, Refusal>>, Infallible> {
        self.0.read(asks).await
    }

    async fn records(&self, records: &[RecordOf]) -> Result<Vec<Option<Vec<u8>>>, Infallible> {
        self.0.records(records).await
    }

    async fn vertices(&self, label: Option<NodeLabel>) -> Result<Vec<GlobalVertexId>, Infallible> {
        self.0.vertices(label).await
    }

    async fn listing(&self, stretches: &[Stretch]) -> Result<Listing, Infallible> {
        self.0.listing(stretches).await
    }

    async fn paged(&self, pages: &[Page]) -> Result<Vec<Paged>, Infallible> {
        self.0.paged(pages).await
    }

    fn uuids(&self, uuids: Uuids, count: usize) -> Result<Vec<Uuid>, Infallible> {
        self.0.uuids(uuids, count)
    }
}

impl Parted for Gathered<'_> {
    async fn carry(&self, fragment: Fragment) -> Result<Carried, Infallible> {
        self.0.carry(fragment).await
    }

    /// Answers over the wire, with little effort if that is enough.
    async fn answer(&self, question: Question) -> Result<Option<Carried>, Infallible> {
        let sent = question.encode().unwrap();
        let received = Question::decode(&sent).unwrap();
        assert_eq!(received, question);
        let posed = received.posed().unwrap();
        for effort in [Effort::rows(FEW), Effort::ANY] {
            let Ok(told) = posed.answer(&All(self.0), effort).await;
            if let Told::Answered(carried) = told {
                let told = Carried::decode(&carried.encode().unwrap()).unwrap();
                return Ok(Some(told));
            }
        }
        panic!("any effort is not too much");
    }
}
