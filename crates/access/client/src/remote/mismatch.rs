//! What keeps a client and a node that reach one another from talking.

use std::io;

use oleaph_consensus::{NodeId, Peer};

/// Why a client and a node that is there cannot talk: trying again, or
/// waiting, changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Mismatch {
    /// They are of releases that do not talk to one another.
    #[error(
        "is of another release than this client, {}: use the same release of both",
        env!("CARGO_PKG_VERSION")
    )]
    Release,
    /// The node does not know the client's key.
    #[error("does not let this client's key in")]
    Stranger,
    /// The node holds another key than the client was told.
    #[error("holds another key than the one given for it")]
    Impostor,
}

impl Mismatch {
    /// The mismatch that `error`, which a [`Reach`](crate::Reach) failed
    /// with, was made of.
    #[must_use]
    pub fn of(error: &io::Error) -> Option<Self> {
        error.get_ref()?.downcast_ref().copied()
    }
}

/// Why no node told a client where the shards are.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unheard {
    /// None answered.
    #[error("no node answered")]
    Silent,
    /// This one is there, and cannot talk to the client.
    #[error("node {} at {} {why}", .node.get(), .peer.addr())]
    Mismatched {
        /// The node.
        node: NodeId,
        /// Where it is.
        peer: Peer,
        /// What keeps them from talking.
        why: Mismatch,
    },
}

impl Unheard {
    /// What asking `node`, reached as `peer`, tells by failing with `error`.
    pub(crate) fn telling(node: NodeId, peer: Peer, error: &io::Error) -> Self {
        Mismatch::of(error).map_or(Self::Silent, |why| Self::Mismatched { node, peer, why })
    }
}
