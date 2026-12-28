//! What someone who does not see all of a graph knows of what was changed.

use lara_graph::NodeLabel;
use oleaph_data::Record;
use oleaph_graph::GlobalVertexId;

use crate::row::element::{Edge, Owner};

/// What is seen of what was changed.
pub(crate) trait Glimpsed {
    /// The labels for which `vertex` is seen; `None` for one that is not.
    fn labels(&self, vertex: GlobalVertexId) -> Option<Vec<NodeLabel>>;

    /// Whether `edge` is, and both of its ends.
    fn has(&self, edge: Edge) -> bool;

    /// What is seen of `record`, which `owner`, which is seen, has.
    fn record(&self, owner: Owner, record: &Record) -> Record;
}
