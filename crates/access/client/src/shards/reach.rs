//! How a client reaches the nodes, and what it learns when none answers.

use std::collections::BTreeMap;
use std::future::{Future, pending};
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::future::{Either, select};
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{NodeId, Peer};
use oleaph_meta::Registry;

use crate::remote::{Reply, Request};
use crate::shards::limits::once;
use crate::shards::time::Time;

/// How many times more the nodes are asked where the shards are while none
/// answers: those of a cluster that just started have no leader to ask for a
/// moment.
const AGAIN: u32 = 20;

/// How long a node is silent before the next is asked where the shards are.
const SOON: Duration = Duration::from_millis(100);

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

/// Why one node asked gave no reply.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Missed {
    /// It could not be reached, or its connection broke.
    Unanswered,
    /// It did not answer in time.
    Late,
}

/// Makes `request` on the member `id`, reached at `peer`, once: its reply, or
/// why there is none.
pub(crate) async fn answered(
    (reach, time): (&impl Reach, &impl Time),
    (id, peer): (NodeId, &Peer),
    request: &Request,
) -> Result<Reply, Missed> {
    let reply = reach.reach(id, peer, request);
    match time.within(once(request), reply).await {
        Some(Ok(reply)) => Ok(reply),
        Some(Err(_)) => Err(Missed::Unanswered),
        None => Err(Missed::Late),
    }
}

/// Why a client and a node that is there cannot talk: trying again, or
/// waiting, changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Mismatch {
    /// They are of releases that do not talk to one another.
    #[error(
        "is of a release that does not talk to this one, {}: use the same of both",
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
/// are. While one is silent for [`SOON`] the next is asked beside it, as one
/// that is gone would have all wait for it.
///
/// # Errors
///
/// Why none did: what the first that cannot talk to the client says.
pub(crate) async fn mapped(
    (reach, time): (&impl Reach, &impl Time),
    peers: impl IntoIterator<Item = (NodeId, Peer), IntoIter: ExactSizeIterator>,
    patience: Duration,
) -> Result<(Registry, BTreeMap<NodeId, Peer>), Unheard> {
    let mut unheard = Unheard::Silent;
    let mut left = peers.into_iter();
    let mut asked = FuturesUnordered::new();
    loop {
        if let Some((id, peer)) = left.next() {
            asked.push(async move {
                let answer = reach.reach(id, &peer, &Request::Map);
                let answer = time.within(patience, answer).await;
                (peer.addr(), answer)
            });
        } else if asked.is_empty() {
            return Err(unheard);
        }
        let others = left.len();
        let paused = pin!(async {
            if others == 0 {
                pending::<()>().await;
            }
            time.pause(SOON).await;
        });
        let Either::Left((Some((addr, answer)), _paused)) = select(asked.next(), paused).await
        else {
            continue;
        };
        match answer {
            Some(Ok(Reply::Map {
                registry,
                peers: all,
            })) => return Ok((*registry, all)),
            Some(Err(error)) if unheard == Unheard::Silent => {
                unheard = Unheard::telling(addr, &error);
            }
            Some(Ok(_) | Err(_)) | None => {}
        }
    }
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
