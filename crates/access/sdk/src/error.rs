//! What can go wrong between typed data and the bytes it is kept as.

use std::ops::Range;

use oleaph_client::Error::Refused;
use oleaph_data::Malformed;
use oleaph_graph::{Refusal, Unkept};
use oleaph_query::{Broken, Unanswered};
use oleaph_shard::NamespaceId;
use oleaph_storage::Abort;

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
    /// ([`oleaph_graph::Failure::Missing`]), one is full, a label is
    /// reserved, or a value is of another type than those before it
    /// ([`oleaph_graph::Failure::Mistyped`]). Nothing changed.
    #[error("the graph refused: {0}")]
    Refused(#[from] Refusal),
    /// The query that removes a node of a graph with names came to nothing.
    #[error(transparent)]
    Unanswered(Box<Unanswered>),
    /// A property or an edge keeps no values as wide. Nothing was sent.
    #[error(transparent)]
    Unkept(#[from] Unkept),
    /// A batch acts on maps of two namespaces, and a batch applies to
    /// one.
    #[error("a batch acts on {0} and {1}, and applies to one namespace")]
    TwoNamespaces(NamespaceId, NamespaceId),
}

impl From<Unanswered> for Error {
    fn from(unanswered: Unanswered) -> Self {
        if let Unanswered::Broken(Broken::Unread(Refused(Abort::Graph(refusal)))) = unanswered {
            Self::Refused(refusal)
        } else if let Unanswered::Catalog(oleaph_query::Error::Client(error))
        | Unanswered::Ungranted(oleaph_query::Ungranted::Client(error))
        | Unanswered::Broken(Broken::Unread(error)) = unanswered
        {
            Self::Client(error)
        } else {
            Self::Unanswered(Box::new(unanswered))
        }
    }
}

/// Why not all of a list of edges were added
/// ([`Graph::extend_with_edges`](crate::Graph::extend_with_edges)), and how
/// far it got.
#[derive(Debug, thiserror::Error)]
#[error("the edges {} to {} of the list: {error}", edges.start, edges.end)]
pub struct Unfinished {
    edges: Range<usize>,
    #[source]
    error: Error,
}

impl Unfinished {
    pub(crate) const fn new(edges: Range<usize>, error: Error) -> Self {
        Self { edges, error }
    }

    /// The places in the list of the edges that failed together.
    ///
    /// Every edge before them was added, and none after them. Nor was any of
    /// them, unless [`Self::error`] is that nobody can tell
    /// ([`oleaph_client::Error::Uncertain`]): then all of them were, or none.
    #[must_use]
    pub const fn edges(&self) -> &Range<usize> {
        &self.edges
    }

    /// Why they failed.
    #[must_use]
    pub const fn error(&self) -> &Error {
        &self.error
    }

    /// Why they failed, without which.
    #[must_use]
    pub fn into_error(self) -> Error {
        self.error
    }
}
