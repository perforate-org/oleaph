//! How a client reaches the nodes, and what it learns when none answers.

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use oleaph_consensus::{NodeId, Peer};
use oleaph_meta::Registry;

use crate::remote::{Reply, Request};
use crate::shards::time::Time;

/// How many times more the nodes are asked where the shards are while none
/// answers: those of a cluster that just started have no leader to ask for a
/// moment.
const AGAIN: u32 = 20;

/// How long until they are asked again.
const PAUSE: Duration = Duration::from_millis(250);

/// Sends a [`Request`] to a node and reads its [`Reply`]: the transport's
/// side of a client.
pub trait Reach: Sync {
    /// Sends `request` to `node`, reached as `peer`, which answers it.
    ///
    /// # Errors
    ///
    /// Of kind [`io::ErrorKind::NotConnected`] when `node` did not get
    /// `request`; of any other, it may have. One of a [`Mismatch`] says
    /// why the two cannot talk.
    fn reach(
        &self,
        node: NodeId,
        peer: &Peer,
        request: &Request,
    ) -> impl Future<Output = io::Result<Reply>> + Send;
}

/// Why one member asked gave no reply.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Missed {
    /// It could not be reached, or its connection broke.
    Unanswered,
    /// It did not answer in time.
    Late,
}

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
    /// The mismatch that `error`, which a [`Reach`] failed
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
    #[error("the node at {addr} {why}")]
    Mismatched {
        /// Where it is.
        addr: SocketAddr,
        /// What keeps them from talking.
        why: Mismatch,
    },
}

impl Unheard {
    /// What asking the node at `addr` tells by failing with `error`.
    #[must_use]
    pub fn telling(addr: SocketAddr, error: &io::Error) -> Self {
        Mismatch::of(error).map_or(Self::Silent, |why| Self::Mismatched { addr, why })
    }
}

/// Asks one of `peers` after another where the shards are, each for
/// `patience`, until one answers: with the registry, and where the nodes
/// are.
///
/// # Errors
///
/// Why none did: what the first that cannot talk to the client says.
pub(crate) async fn mapped(
    (reach, time): (&impl Reach, &impl Time),
    peers: impl IntoIterator<Item = (NodeId, Peer)>,
    patience: Duration,
) -> Result<(Registry, BTreeMap<NodeId, Peer>), Unheard> {
    let mut unheard = Unheard::Silent;
    for (id, peer) in peers {
        let answer = time.within(patience, reach.reach(id, &peer, &Request::Map));
        match answer.await {
            Some(Ok(Reply::Map {
                registry,
                peers: all,
            })) => return Ok((*registry, all)),
            Some(Err(error)) if unheard == Unheard::Silent => {
                unheard = Unheard::telling(peer.addr(), &error);
            }
            Some(Ok(_) | Err(_)) | None => {}
        }
    }
    Err(unheard)
}

/// As [`mapped`], asking up to [`AGAIN`] times more, [`PAUSE`] apart, while
/// none answers.
pub(crate) async fn mapped_patiently(
    (reach, time): (&impl Reach, &impl Time),
    peers: BTreeMap<NodeId, Peer>,
    patience: Duration,
) -> Result<(Registry, BTreeMap<NodeId, Peer>), Unheard> {
    let first = mapped((reach, time), peers.clone(), patience).await;
    if !matches!(first, Err(Unheard::Silent)) {
        return first;
    }
    let again = async {
        for _ in 0..AGAIN {
            time.pause(PAUSE).await;
            let told = mapped((reach, time), peers.clone(), patience).await;
            if !matches!(told, Err(Unheard::Silent)) {
                return told;
            }
        }
        Err(Unheard::Silent)
    };
    let told = time.within(PAUSE.saturating_mul(AGAIN), again).await;
    told.unwrap_or(Err(Unheard::Silent))
}
