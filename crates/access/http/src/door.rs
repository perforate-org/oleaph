//! The ways to read a namespace without a procedure of its apps, which
//! nobody checks who asks for.

use std::fmt;

/// A way to read a namespace that can show all of it to whoever asks, so
/// that a server answers it only over the namespaces it is told to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a node opens each door by an option of its own, so a new one must fail to build until a node does"
)]
pub enum Door {
    /// Queries of its graph, in GQL or SQL.
    Queries,
    /// Searches of its passages, and questions about them.
    Searches,
}

impl fmt::Display for Door {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Queries => "queries",
            Self::Searches => "searches",
        })
    }
}
