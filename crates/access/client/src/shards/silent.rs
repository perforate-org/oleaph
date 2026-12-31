//! What a client does while the node it asked is silent: it finds out from
//! the shard's other nodes whether another leads by now.
//!
//! A node that stops takes the calls on the shards it leads with it, and the
//! connection to it says so only once it was silent for a second. The others
//! elect a leader in a fraction of that. A shorter wait for the connection
//! would take a node that merely pauses for a dead one; the others' word on who leads is
//! no guess. So a call that waits longer than most asks one of them now and
//! then, which costs it a few bytes, and goes on to the leader named. All the
//! calls that wait on a shard share what one of them is told, so that a slow
//! leader is not made slower.

use std::collections::BTreeMap;
use std::future::Future;
use std::iter::repeat_n;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{Either, select};
use oleaph_consensus::{NodeId, Peer};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;
use parking_lot::Mutex;

use crate::remote::{Call, Reply, Request};
use crate::shards::reach::Reach;
use crate::shards::time::Time;
use crate::shards::turns::Passed;

/// How long a node is silent before the client asks another who leads, and
/// how long until it asks again.
const SOON: Duration = Duration::from_millis(100);

/// The same once a call waited for longer than a connection to a dead node
/// lasts: the node is there, and takes long.
const LATER: Duration = Duration::from_secs(1);

/// The least time between two questions about one shard, whoever waits.
const APART: Duration = Duration::from_millis(50);

/// How long a call waits before each time it looks who leads.
fn looks() -> impl Iterator<Item = Duration> + Send {
    repeat_n(SOON, 15).chain(repeat_n(LATER, 60))
}

/// Who the nodes of each shard say leads it, as calls that wait asked them.
#[derive(Debug, Default)]
pub(crate) struct Silent {
    shards: Mutex<BTreeMap<ShardId, Asked>>,
}

/// What was asked about one shard.
#[derive(Debug, Clone, Copy)]
struct Asked {
    /// When a node was asked last.
    at: Deadline,
    /// How many were asked.
    times: usize,
    /// The leader named last, and when.
    named: Option<(NodeId, Deadline)>,
}

impl Silent {
    /// What `asked`, which makes `request` on `id`, the leader of `shard` as
    /// far as the client knows, comes to; or where to go on once one of
    /// `others` names another leader. A request that is not to be made again
    /// is not: what `id` is yet to say of it is waited for once more, as a
    /// node that leads no longer says so, and it may have been carried out.
    pub(crate) async fn outlast(
        &self,
        (reach, time): (&impl Reach, &impl Time),
        (shard, id): (ShardId, NodeId),
        others: impl Fn() -> Vec<(NodeId, Peer)> + Sync,
        (request, asked): (&Request, impl Future<Output = Result<Reply, Passed>> + Send),
    ) -> Result<Reply, Passed> {
        let mut asked = pin!(asked);
        // One that runs an app goes on there, whoever leads by then.
        let (Request::Shard(_, call), false) =
            (request, matches!(request, Request::Shard(_, Call::Run(_))))
        else {
            return asked.await;
        };
        let since = time.now();
        let mut left = None;
        for pause in looks() {
            let looked = pin!(async {
                time.pause(pause).await;
                self.look((reach, time), shard, &others).await;
            });
            if let Either::Left((answer, _looked)) = select(asked.as_mut(), looked).await {
                return answer;
            }
            let Some(leader) = self.other(shard, id, since) else {
                continue;
            };
            if call.is_repeatable() {
                return Err(Passed::On(Some(leader)));
            }
            if left.replace(leader).is_some() {
                return Ok(Reply::Discarded(Some(leader)));
            }
        }
        asked.await
    }

    /// Asks one of `others` who leads `shard`, unless one was a moment ago.
    async fn look(
        &self,
        (reach, time): (&impl Reach, &impl Time),
        shard: ShardId,
        others: impl Fn() -> Vec<(NodeId, Peer)> + Sync,
    ) {
        let Some(turn) = self.turn(shard, time.now()) else {
            return;
        };
        let others = others();
        let Some((whom, peer)) = turn.checked_rem(others.len()).and_then(|at| others.get(at))
        else {
            return;
        };
        let begin = Request::Shard(shard, Call::Begin);
        let leader = match time.within(SOON, reach.reach(*whom, peer, &begin)).await {
            Some(Ok(Reply::Begun { .. })) => Some(*whom),
            Some(Ok(reply)) => reply.redirect().flatten(),
            Some(Err(_)) | None => None,
        };
        if let Some(leader) = leader {
            self.told(shard, leader, time.now());
        }
    }

    /// How many questions about `shard` came before the one to ask at `now`:
    /// `None` when one was asked a moment ago.
    fn turn(&self, shard: ShardId, now: Deadline) -> Option<usize> {
        let mut shards = self.shards.lock();
        let before = shards.get(&shard).copied();
        if before.is_some_and(|asked| now.since(asked.at) < APART) {
            return None;
        }
        let times = before.map_or(0, |asked| asked.times);
        let asked = Asked {
            at: now,
            times: times.wrapping_add(1),
            named: before.and_then(|asked| asked.named),
        };
        let _before = shards.insert(shard, asked);
        drop(shards);
        Some(times)
    }

    /// Notes that `leader` was said at `now` to lead `shard`.
    fn told(&self, shard: ShardId, leader: NodeId, now: Deadline) {
        if let Some(asked) = self.shards.lock().get_mut(&shard) {
            asked.named = Some((leader, now));
        }
    }

    /// The node other than `id` said to lead `shard` at `since` or later.
    fn other(&self, shard: ShardId, id: NodeId, since: Deadline) -> Option<NodeId> {
        let (leader, at) = self.shards.lock().get(&shard)?.named?;
        (leader != id && at >= since).then_some(leader)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_shard::ShardId;
    use oleaph_storage::Deadline;

    use super::Silent;

    const SHARD: ShardId = ShardId::FIRST;

    fn at(millis: u64) -> Deadline {
        Deadline::from_millis(millis)
    }

    #[test]
    fn a_shard_is_asked_about_now_and_then_whoever_waits() {
        let silent = Silent::default();
        let turn = |millis| silent.turn(SHARD, at(millis));
        assert_eq!(turn(1_000), Some(0));
        assert_eq!(turn(1_049), None, "one was asked just now");
        assert_eq!(turn(1_050), Some(1), "the next node's turn");
        assert_eq!(turn(1_100), Some(2));
        let other = silent.turn(ShardId::new(9), at(1_100));
        assert_eq!(other, Some(0), "each shard its own");
    }

    #[test]
    fn a_leader_counts_that_is_another_and_was_named_since() {
        let silent = Silent::default();
        let [one, two] = [1, 2].map(NodeId::new);
        assert_eq!(silent.other(SHARD, one, at(0)), None, "nothing asked");
        let _first = silent.turn(SHARD, at(10));
        assert_eq!(silent.other(SHARD, one, at(0)), None, "nothing told");
        silent.told(SHARD, two, at(20));
        assert_eq!(silent.other(SHARD, one, at(20)), Some(two));
        assert_eq!(silent.other(SHARD, one, at(21)), None, "named before");
        assert_eq!(silent.other(SHARD, two, at(20)), None, "the one asked");
        let _turn = silent.turn(SHARD, at(100));
        assert_eq!(silent.other(SHARD, one, at(20)), Some(two), "still");
    }
}
