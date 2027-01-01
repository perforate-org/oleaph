//! How a client reaches nodes that may be one that it runs in.

use std::io;

use oleaph_client::{Reach, Reply, Request};
use oleaph_raft::{NodeId, Peer};

use super::Near;
use crate::Quic;

/// How the nodes of a cluster are reached.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Way {
    /// By their connections, from a program of its own.
    Far(Quic),
    /// From inside one of them, which is asked with no connection between.
    Beside(Near),
}

impl Reach for Way {
    async fn reach(&self, node: NodeId, peer: &Peer, request: &Request) -> io::Result<Reply> {
        match self {
            Self::Far(quic) => quic.reach(node, peer, request).await,
            Self::Beside(near) => near.reach(node, peer, request).await,
        }
    }
}
