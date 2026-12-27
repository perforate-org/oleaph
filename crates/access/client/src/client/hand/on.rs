//! How a client that runs in a node hands a write its author signed to a
//! committee: to that node's own member as long as it takes them, and while
//! it does not, as while it catches up, to each of the others in turn.
//!
//! To hand on to the member next to it, or to go on with the one that
//! answered last, would have one member carry the writes of two, and long
//! after the first took them again.

use std::collections::BTreeSet;
use std::time::Duration;

use futures_util::future::{Either, join_all, select};
use oleaph_consensus::{NodeId, Peer};
use oleaph_shard::ShardId;
use oleaph_storage::Digest;

use super::Hands;
use crate::remote::{Call, Reply, Request};
use crate::shards::time::Time;

/// How often a write is offered to all the members before it is given up.
const TRIES: usize = 30;

/// How long to wait before it is offered to them all again.
const BACKOFF: Duration = Duration::from_millis(50);

/// The members a write is handed to: those that keep the shard, of which one
/// may be the client's node's own, in the turn that it is.
#[derive(Debug, Clone, Copy)]
pub(in crate::client) struct Keepers<'a> {
    shard: ShardId,
    committee: &'a BTreeSet<NodeId>,
    own: Option<NodeId>,
    turn: usize,
}

impl<'a> Keepers<'a> {
    /// The members of `committee`, which keeps `shard`, in the `turn`-th
    /// turn: the node `own`, if it is one, before the others.
    pub(in crate::client) fn new(
        shard: ShardId,
        committee: &'a BTreeSet<NodeId>,
        own: Option<NodeId>,
        turn: usize,
    ) -> Self {
        Self {
            shard,
            committee,
            own: own.filter(|me| committee.contains(me)),
            turn,
        }
    }

    /// Them in the order to hand the write to, and where each is reached.
    fn in_order(self, through: &impl Hands) -> Vec<(NodeId, Peer)> {
        let (own, rest): (BTreeSet<_>, BTreeSet<_>) = self
            .committee
            .iter()
            .copied()
            .partition(|id| Some(*id) == self.own);
        let mut members = through.by_turn(self.shard, &own, self.turn);
        members.extend(through.by_turn(self.shard, &rest, self.turn));
        members
    }
}

/// Makes `call`, a write its author signed, on one of `keepers`: what the
/// first that takes it answers. Those that went away are asked meanwhile
/// whether they are back, which nothing here waits for.
pub(in crate::client) async fn hand_on(
    (through, time): (&(impl Hands + Sync), &impl Time),
    keepers: Keepers<'_>,
    call: Call,
) -> Option<Reply> {
    let request = Request::Shard(keepers.shard, call);
    let probing = std::pin::pin!(probe(through, keepers));
    let handing = std::pin::pin!(offer((through, time), keepers, &request));
    match select(probing, handing).await {
        Either::Left(((), handing)) => handing.await,
        Either::Right((reply, _probing)) => reply,
    }
}

/// Offers `request` to one of `keepers` after another, and to all of them
/// again after a while, until one takes it.
async fn offer(
    (through, time): (&(impl Hands + Sync), &impl Time),
    keepers: Keepers<'_>,
    request: &Request,
) -> Option<Reply> {
    for _ in 0..TRIES {
        for (id, peer) in keepers.in_order(through) {
            let taken = through.takes(keepers.shard, (id, peer), request).await;
            if taken.is_some() {
                return taken;
            }
        }
        time.pause(BACKOFF).await;
    }
    None
}

/// Asks those of `keepers` that went away, if it is time to, whether they are
/// back: with what a member answers off hand.
async fn probe(through: &(impl Hands + Sync), keepers: Keepers<'_>) {
    let members = keepers.in_order(through);
    let probed = through.probed(&members);
    let request = Request::Shard(keepers.shard, Call::Readiness(Digest::component(b"")));
    let asked = members
        .into_iter()
        .filter(|(id, _)| probed.contains(id))
        .map(|(id, peer)| through.hears(id, peer, &request));
    let _answers = join_all(asked).await;
}
