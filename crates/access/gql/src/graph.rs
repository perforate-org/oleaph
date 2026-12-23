//! What a query runs over.

use std::error::Error;
use std::future::Future;

use lara_graph::NodeLabel;
use oleaph_graph::{Ask, GlobalVertexId, Refusal};

/// What each of several reads finds, or why the graph refused it.
type Finds<A> = Vec<Result<<A as Ask>::Found, Refusal>>;

/// A graph as of one moment, and the keys beside it, however they are
/// read.
///
/// Every read of one query is of the same moment, or its answer is of none.
pub trait Graph: Sync {
    /// Why nothing could be read.
    type Error: Error + Send;

    /// What each of `asks` finds, in their order.
    fn read<A: Ask + Send + Sync>(
        &self,
        asks: &[A],
    ) -> impl Future<Output = Result<Finds<A>, Self::Error>> + Send;

    /// What each of `keys` holds, in their order.
    fn values(
        &self,
        keys: Vec<Vec<u8>>,
    ) -> impl Future<Output = Result<Vec<Option<Vec<u8>>>, Self::Error>> + Send;

    /// The vertices, ascending: those that carry `label`, or all of them
    /// without one.
    fn vertices(
        &self,
        label: Option<NodeLabel>,
    ) -> impl Future<Output = Result<Vec<GlobalVertexId>, Self::Error>> + Send;
}
