//! Why a part of a graph does not do.

use oleaph_graph::Vgp;

/// Why part of a graph has no answer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Apart<E> {
    /// What is read lies in a partition that is not here.
    #[error("partition {} is not here", .0.get())]
    Elsewhere(Vgp),
    /// What is read lies in every partition.
    #[error("no part of a graph lists all its vertices")]
    Everywhere,
    /// It could not be read.
    #[error(transparent)]
    Unread(#[from] E),
}
