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
//!
//! A write that a silent node was given may have been carried out, so it is not
//! made again. For that, a client gives such a node no more of them: it asks the
//! node for a sign first, and goes on to the next leader if that comes before.

use std::collections::BTreeMap;
use std::future::Future;
use std::iter::{once, repeat_n};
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
/// how long a write waits for the word of a node once another leads.
const SOON: Duration = Duration::from_millis(100);

/// How long until the next is asked: a leader is elected within a few of
/// these.
const APART: Duration = Duration::from_millis(25);

/// The same once a call waited for longer than a connection to a dead node
/// lasts: the node is there, and takes long.
const LATER: Duration = Duration::from_secs(1);

/// How long a call waits before each time it looks who leads.
fn looks(doubt: Option<Deadline>) -> impl Iterator<Item = Duration> + Send {
    let first = if doubt.is_some() { APART } else { SOON };
    once(first)
        .chain(repeat_n(APART, 60))
        .chain(repeat_n(LATER, 60))
}

/// What a node that is asked comes to say.
pub(crate) trait Asked: Future<Output = Result<Reply, Passed>> + Send {}

impl<F: Future<Output = Result<Reply, Passed>> + Send> Asked for F {}

/// Which nodes are silent on the shards they lead, and who the others say
/// leads those.
#[derive(Debug, Default)]
pub(crate) struct Silent {
    shards: Mutex<BTreeMap<ShardId, Heard>>,
}

/// What was heard about one shard.
#[derive(Debug, Clone, Copy, Default)]
struct Heard {
    /// When a node was asked last who leads.
    asked: Option<Deadline>,
    /// How many were asked.
    times: usize,
    /// The leader named last, and when.
    named: Option<(NodeId, Deadline)>,
    /// The leader that keeps a call waiting and has answered none since, and
    /// since when the call waits.
    doubted: Option<(NodeId, Deadline)>,
}

impl Heard {
    /// Notes that `id` has kept a call waiting since `since`, unless one
    /// waited for it before.
    fn doubt(&mut self, id: NodeId, since: Deadline) {
        if self.doubted.is_none_or(|(before, _)| before != id) {
            self.doubted = Some((id, since));
        }
    }
}

impl Silent {
    /// What `asked`, which makes `request` on `id`, the leader of `shard` as
    /// far as the client knows, comes to; or where to go on once one of
    /// `others` names another leader.
    ///
    /// While `id` answers nobody, a request that is not to be made again is
    /// made only once `id` answers `sign`, which begins a read there: it
    /// would be lost on a node that is gone, and no one could tell whether it
    /// was.
    pub(crate) async fn outlast(
        &self,
        reached: (&impl Reach, &impl Time),
        (shard, id): (ShardId, NodeId),
        others: impl Fn() -> Vec<(NodeId, Peer)> + Sync,
        (request, sign, asked): (&Request, impl Asked, impl Asked),
    ) -> Result<Reply, Passed> {
        if request.is_once() && self.doubt(shard, id).is_some() {
            let begin = Request::Shard(shard, Call::Begin);
            let _sign = self
                .wait(reached, (shard, id), &others, (&begin, sign))
                .await?;
        }
        self.wait(reached, (shard, id), &others, (request, asked))
            .await
    }

    /// What `asked` comes to, or where to go on. A request that is not to be
    /// made again is not: what `id` is yet to say of it is waited for once
    /// more, as a node that leads no longer says so, and it may have been
    /// carried out.
    async fn wait(
        &self,
        (reach, time): (&impl Reach, &impl Time),
        (shard, id): (ShardId, NodeId),
        others: &(impl Fn() -> Vec<(NodeId, Peer)> + Sync),
        (request, asked): (&Request, impl Asked),
    ) -> Result<Reply, Passed> {
        let mut asked = pin!(asked);
        // One that runs an app goes on there, whoever leads by then.
        let (Request::Shard(_, call), false) =
            (request, matches!(request, Request::Shard(_, Call::Run(_))))
        else {
            return asked.await;
        };
        let doubt = self.doubt(shard, id);
        let since = doubt.unwrap_or_else(|| time.now());
        for pause in looks(doubt) {
            if let Some(leader) = self.other(shard, id, since) {
                let word = pin!(async {
                    if !call.is_repeatable() {
                        time.pause(SOON).await;
                    }
                });
                let passed = match select(asked, word).await {
                    Either::Left((answer, _word)) => answer,
                    Either::Right(_) if call.is_repeatable() => Err(Passed::On(Some(leader))),
                    Either::Right(_) => Ok(Reply::Discarded(Some(leader))),
                };
                self.settle(shard, id);
                return passed;
            }
            let looked = pin!(async {
                time.pause(pause).await;
                self.keeps_waiting(shard, id, since);
                self.look((reach, time), shard, others).await;
            });
            if let Either::Left((answer, _looked)) = select(asked.as_mut(), looked).await {
                self.settle(shard, id);
                return answer;
            }
        }
        asked.await
    }

    /// Since when a call on `shard` waits for `id`, which leads it, if it
    /// answers none.
    fn doubt(&self, shard: ShardId, id: NodeId) -> Option<Deadline> {
        let (doubted, since) = self.shards.lock().get(&shard)?.doubted?;
        (doubted == id).then_some(since)
    }

    /// Notes that `id` has kept a call on `shard` waiting since `since`.
    fn keeps_waiting(&self, shard: ShardId, id: NodeId, since: Deadline) {
        let mut shards = self.shards.lock();
        shards.entry(shard).or_default().doubt(id, since);
    }

    /// Notes that a call on `shard` waits for `id` no longer: it answered, or
    /// the client knows of another leader.
    fn settle(&self, shard: ShardId, id: NodeId) {
        if let Some(heard) = self.shards.lock().get_mut(&shard) {
            heard.doubted = heard.doubted.filter(|(doubted, _)| *doubted != id);
        }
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
        let heard = shards.entry(shard).or_default();
        if heard.asked.is_some_and(|asked| now.since(asked) < APART) {
            return None;
        }
        heard.asked = Some(now);
        let before = heard.times;
        heard.times = before.wrapping_add(1);
        drop(shards);
        Some(before)
    }

    /// Notes that `leader` was said at `now` to lead `shard`.
    fn told(&self, shard: ShardId, leader: NodeId, now: Deadline) {
        self.shards.lock().entry(shard).or_default().named = Some((leader, now));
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
        assert_eq!(turn(1_024), None, "one was asked just now");
        assert_eq!(turn(1_025), Some(1), "the next node's turn");
        assert_eq!(turn(1_050), Some(2));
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

    #[test]
    fn a_node_is_in_doubt_from_the_first_call_it_keeps_waiting_until_it_answers_one() {
        let silent = Silent::default();
        let [one, two] = [1, 2].map(NodeId::new);
        assert_eq!(silent.doubt(SHARD, one), None);
        silent.keeps_waiting(SHARD, one, at(10));
        silent.keeps_waiting(SHARD, one, at(20));
        assert_eq!(silent.doubt(SHARD, one), Some(at(10)), "the first");
        assert_eq!(silent.doubt(SHARD, two), None, "another node");
        assert_eq!(silent.doubt(ShardId::new(9), one), None, "another shard");
        silent.settle(SHARD, two);
        assert_eq!(silent.doubt(SHARD, one), Some(at(10)), "still");
        silent.settle(SHARD, one);
        assert_eq!(silent.doubt(SHARD, one), None);
        silent.keeps_waiting(SHARD, one, at(30));
        silent.keeps_waiting(SHARD, two, at(40));
        assert_eq!(silent.doubt(SHARD, two), Some(at(40)), "who leads now");
    }
}
