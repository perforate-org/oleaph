//! What a query runs over.

use std::error::Error;
use std::future::Future;

use lara_graph::NodeLabel;
use oleaph_data::{Beside, NodeId};
use oleaph_graph::{Ask, GlobalVertexId, Refusal};

/// The key beside `vertex` that keeps its properties.
#[must_use]
pub fn record_key(vertex: GlobalVertexId) -> Vec<u8> {
    let [_, _, high, low, number @ ..] = vertex.to_bits().to_be_bytes();
    let node = NodeId::new(u16::from_be_bytes([high, low]), u32::from_be_bytes(number));
    Beside::records().key(node)
}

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

    /// What each of `vertices` keeps beside it, in their order: what its
    /// [`record_key`] holds.
    fn records(
        &self,
        vertices: &[GlobalVertexId],
    ) -> impl Future<Output = Result<Vec<Option<Vec<u8>>>, Self::Error>> + Send;

    /// The vertices, ascending: those that carry `label`, or all of them
    /// without one.
    fn vertices(
        &self,
        label: Option<NodeLabel>,
    ) -> impl Future<Output = Result<Vec<GlobalVertexId>, Self::Error>> + Send;
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId as Number;
    use oleaph_data::{Beside, NodeId};
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::record_key;

    #[test]
    fn a_vertexs_record_is_where_its_node_keeps_one() {
        let vertex = GlobalVertexId::new(Vgp::new(0x0301), Number::new(0x0705_0402));
        let kept = Beside::records().key(NodeId::new(0x0301, 0x0705_0402));
        assert_eq!(record_key(vertex), kept);
    }
}
