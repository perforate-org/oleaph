//! Balancing leaders across nodes.
//!
//! The node whose replica leads the meta shard looks at how busy each
//! node's leaders are, as the placement driver of `TiKV` does, and moves a
//! lead from the busiest node to one that holds a replica of the shard and
//! is less busy.
//!
//! Each node answers how busy the shards it leads are ([`Steer::Busy`]);
//! a node's load is the [`Rate::weight`] of them all. Once the busiest
//! node is more than five in four as busy as another that holds a replica
//! of one of its shards, the lead that brings the two closest moves
//! ([`Steer::Lead`]). One lead moves a round, and a shard whose lead moved
//! stays [`RESTING`] before it moves again, so that leads do not swing.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::Meta;
use oleaph_net::{Leading, Quic, Steer, Steered, Store, leading};
use oleaph_raft::NodeId;
use oleaph_shard::{Rate, ShardId};

/// How long a shard whose lead moved stays where it went.
pub const RESTING: Duration = Duration::from_secs(60);

/// A lead to move: of `shard`, from the node that leads it to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    shard: ShardId,
    from: NodeId,
    to: NodeId,
}

impl Move {
    /// The shard whose lead moves.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The node that leads it now.
    #[must_use]
    pub const fn from(&self) -> NodeId {
        self.from
    }

    /// The node to lead it.
    #[must_use]
    pub const fn to(&self) -> NodeId {
        self.to
    }
}

/// The shards whose leads moved lately, and when.
#[derive(Debug, Default)]
pub struct Balancing {
    moved: BTreeMap<ShardId, Instant>,
}

impl Balancing {
    /// Run as often as a node checks its shards for splits, every
    /// [`split::EVERY`](crate::chores::split::EVERY).
    ///
    /// If node `me`'s replica of the meta shard leads it, finds how busy
    /// each node of `store` is, through `ask`, and moves one lead: the
    /// move it made, if any.
    pub async fn next(&mut self, store: &Store, ask: &Quic, me: NodeId) -> Option<Move> {
        let meta = store.inbox().replica(ShardId::META)?;
        if meta.duty() != Duty::Mine {
            return None;
        }
        let registry = Meta::new(&meta, ask).registry().await.ok()?;
        let replicas: BTreeMap<ShardId, BTreeSet<NodeId>> = registry
            .placements()
            .map(|placement| (placement.id(), placement.replicas().clone()))
            .collect();
        let now = Instant::now();
        let peers = store.inbox().memberships().nodes();
        let mut busy = BTreeMap::from([(me, leading(store.replicas(), now))]);
        for (node, peer) in peers.iter().filter(|(node, _)| **node != me) {
            // A node that does not answer is left out of this round.
            if let Ok(Steered::Leading(leading)) = ask.steer(*node, peer, &Steer::Busy).await {
                let _answered = busy.insert(*node, leading);
            }
        }
        self.moved
            .retain(|_, moved| now.saturating_duration_since(*moved) < RESTING);
        let resting: BTreeSet<ShardId> = self.moved.keys().copied().collect();
        let chosen = plan(&busy, &replicas, &resting)?;
        let steer = Steer::Lead(chosen.shard, chosen.to);
        let moved = if chosen.from == me {
            match store.inbox().replica(chosen.shard) {
                Some(replica) => replica.hand_over(chosen.to).await.is_ok(),
                None => false,
            }
        } else {
            let peer = peers.get(&chosen.from)?;
            matches!(ask.steer(chosen.from, peer, &steer).await, Ok(Steered::Led))
        };
        let _rests = self.moved.insert(chosen.shard, now);
        moved.then_some(chosen)
    }
}

/// The lead to move, if any brings the busiest and the least busy node
/// closer.
///
/// `busy` says how busy the shards are that each node leads, `replicas`
/// which nodes hold each shard. The lead moves from the busiest node, of a
/// shard not `resting`, to another node of its replicas that it is busier
/// than by more than a quarter, where the busiest and the least busy node
/// end closest.
#[must_use]
pub fn plan(
    busy: &BTreeMap<NodeId, Vec<Leading>>,
    replicas: &BTreeMap<ShardId, BTreeSet<NodeId>>,
    resting: &BTreeSet<ShardId>,
) -> Option<Move> {
    let loads: BTreeMap<NodeId, u64> = busy
        .iter()
        .map(|(node, leading)| (*node, weight(leading)))
        .collect();
    let (hot, heat) = loads.iter().max_by_key(|(node, load)| (**load, *node))?;
    let mut best = (spread(&loads), None);
    for led in busy
        .get(hot)?
        .iter()
        .filter(|led| !resting.contains(&led.shard()))
    {
        let moved = led.rate().weight();
        let holders = replicas.get(&led.shard()).into_iter().flatten();
        for to in holders.filter(|to| *to != hot) {
            let Some(cold) = loads.get(to) else {
                continue;
            };
            // Busier by more than a quarter: nodes about as busy are left
            // alone.
            if heat.saturating_mul(4) <= cold.saturating_mul(5) {
                continue;
            }
            let mut after = loads.clone();
            let _hot = after.insert(*hot, heat.saturating_sub(moved));
            let _cold = after.insert(*to, cold.saturating_add(moved));
            let spread = spread(&after);
            if spread < best.0 {
                let chosen = Move {
                    shard: led.shard(),
                    from: *hot,
                    to: *to,
                };
                best = (spread, Some(chosen));
            }
        }
    }
    best.1
}

/// How much busier the busiest node of `loads` is than the least busy.
fn spread(loads: &BTreeMap<NodeId, u64>) -> u64 {
    let most = loads.values().max().copied().unwrap_or_default();
    let least = loads.values().min().copied().unwrap_or_default();
    most.saturating_sub(least)
}

/// How busy the shards of `leading` make their leader, all together.
fn weight(leading: &[Leading]) -> u64 {
    leading
        .iter()
        .map(|led| Rate::weight(led.rate()))
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests;
