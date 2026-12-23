//! What can go wrong between typed data and the bytes it is kept as.

use oleaph_data::Malformed;
use oleaph_graph::Refusal;
use oleaph_shard::NamespaceId;

/// Why a typed operation did not happen, or may not have.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// What the client said: no leader answered, the write may or may
    /// not have applied, a condition of a guarded batch did not hold
    /// ([`oleaph_storage::Abort::Failed`]), and the rest.
    #[error(transparent)]
    Client(#[from] oleaph_client::Error),
    /// What a key or value held is not what its map's types say.
    #[error("malformed: {0}")]
    Malformed(#[from] Malformed),
    /// The graph refused: a node named is not there
    /// ([`oleaph_graph::Failure::Missing`]), one is full, or a label is
    /// reserved. Nothing changed.
    #[error("the graph refused: {0}")]
    Refused(#[from] Refusal),
    /// A batch acts on maps of two namespaces, and a batch applies to
    /// one.
    #[error("a batch acts on {0} and {1}, and applies to one namespace")]
    TwoNamespaces(NamespaceId, NamespaceId),
}
