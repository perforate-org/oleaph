//! Balancing leaders across nodes.
//!
//! The node whose replica leads the meta shard looks at how busy each
//! node's leaders are, as the placement driver of `TiKV` does, and moves a
//! lead from the busiest node to one that holds a replica of the shard and
//! is less busy, or splits a shard so that half of it can move.
//!
//! Each node answers how busy the shards it leads are, and where each would
//! split evenly ([`Steer::Busy`]); a node's load is the [`Rate::weight`] of
//! them all. Once the busiest node is more than five in four as busy as
//! another that holds a replica of one of its shards, the lead that brings
//! the two closest moves ([`Steer::Lead`]). When no lead does, as when the
//! busiest node leads one busy shard, a shard busier than its [`Heat`] whose
//! requests a split would halve splits ([`Steer::Split`]) if moving half
//! of it would bring them closer: its halves move on later rounds. A
//! cluster with no node to take a half, one node alone, never splits by
//! load. One lead moves or one shard splits a round, and a shard whose
//! lead moved or that split stays [`RESTING`] before it does again, so
//! that leads do not swing.

pub mod fare;
pub mod homes;
mod pace;
pub(crate) mod quorums;
pub mod seat;
pub mod space;
pub mod split;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::Meta;
use oleaph_net::{Leading, Quic, Steer, Steered, Store, leading};
use oleaph_raft::NodeId;
use oleaph_raft::Rate;
use oleaph_shard::ShardId;

use crate::args::{Heat, Settings};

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

/// A shard to split, by the node that leads it, at a key that halves its
/// requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    shard: ShardId,
    leader: NodeId,
    at: Vec<u8>,
}

/// What a round of balancing does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// Move a lead.
    Lead(Move),
    /// Split a shard, so that a half can move.
    Split(Cut),
}

impl Step {
    /// The shard it moves or splits.
    const fn shard(&self) -> ShardId {
        match self {
            Self::Lead(chosen) => chosen.shard,
            Self::Split(cut) => cut.shard,
        }
    }

    /// The node that leads the shard.
    const fn from(&self) -> NodeId {
        match self {
            Self::Lead(chosen) => chosen.from,
            Self::Split(cut) => cut.leader,
        }
    }
}

/// The shards whose leads moved or that split lately, and when.
#[derive(Debug, Default)]
pub struct Balancing {
    moved: BTreeMap<ShardId, Instant>,
}

impl Balancing {
    /// Run as often as a node checks its shards for splits, every
    /// [`split::EVERY`].
    ///
    /// If the replica of the meta shard of the node `settings` describe
    /// leads it, finds how busy each node of `store` is, through `ask`,
    /// and moves one lead or splits one shard busier than the node's heat:
    /// the step it took, if any.
    pub async fn next(&mut self, store: &Store, ask: &Quic, settings: &Settings) -> Option<Step> {
        let (me, heat) = (settings.id(), settings.ceilings().heat());
        let meta = store.inbox().replica(ShardId::META)?;
        if meta.duty() != Duty::Mine {
            return None;
        }
        let meta = Meta::new(&meta, ask);
        let registry = meta.registry().await.ok()?;
        // A node that is drained takes no lead.
        let draining = registry.draining();
        let replicas: BTreeMap<ShardId, BTreeSet<NodeId>> = registry
            .placements()
            .map(|placement| {
                let voters = placement.voters().into_iter();
                let stay = voters.filter(|node| !draining.contains(node));
                (placement.id(), stay.collect())
            })
            .collect();
        let now = Instant::now();
        let peers = store.inbox().memberships().nodes();
        let mut busy = BTreeMap::from([(me, leading(store.replicas()))]);
        for (node, peer) in peers.iter().filter(|(node, _)| **node != me) {
            // A node that does not answer is left out of this round.
            if let Ok(Steered::Leading(leading)) = ask.steer(*node, peer, &Steer::Busy).await {
                let _answered = busy.insert(*node, leading);
            }
        }
        self.moved
            .retain(|_, moved| now.saturating_duration_since(*moved) < RESTING);
        let resting: BTreeSet<ShardId> = self.moved.keys().copied().collect();
        let chosen = plan(&busy, &replicas, &resting, heat)?;
        let _rests = self.moved.insert(chosen.shard(), now);
        let done = match (&chosen, chosen.from() == me) {
            (Step::Lead(lead), true) => match store.inbox().replica(lead.shard) {
                Some(replica) => replica.hand_over(lead.to).await.is_ok(),
                None => false,
            },
            (Step::Split(cut), true) => split::split(store, ask, cut.shard, &cut.at).await.is_ok(),
            (Step::Lead(lead), false) => {
                let peer = peers.get(&lead.from)?;
                let steer = Steer::Lead(lead.shard, lead.to);
                matches!(ask.steer(lead.from, peer, &steer).await, Ok(Steered::Led))
            }
            (Step::Split(cut), false) => {
                let peer = peers.get(&cut.leader)?;
                // A split that fails after it took an id leaves the id
                // unused, as one from the console does. Its leader
                // reports the halves on its next beat.
                let right = meta.allocate().await.ok()?;
                let steer = Steer::Split(cut.shard, cut.at.clone(), right);
                matches!(
                    ask.steer(cut.leader, peer, &steer).await,
                    Ok(Steered::Halved)
                )
            }
        };
        done.then_some(chosen)
    }
}

/// The lead to move, or else the shard to split, if either brings the
/// busiest and the least busy node closer.
///
/// `busy` says how busy the shards are that each node leads, `replicas`
/// which nodes may lead each shard. The lead moves from the busiest node, of a
/// shard not `resting`, to another node of its replicas that it is busier
/// than by more than a quarter, where the busiest and the least busy node
/// end closest. When no lead does, the busiest node's shard that is busier
/// than `heat` splits where its requests halve, if moving half of it would
/// bring them closest.
#[must_use]
pub fn plan(
    busy: &BTreeMap<NodeId, Vec<Leading>>,
    replicas: &BTreeMap<ShardId, BTreeSet<NodeId>>,
    resting: &BTreeSet<ShardId>,
    heat: Heat,
) -> Option<Step> {
    let loads: BTreeMap<NodeId, u64> = busy
        .iter()
        .map(|(node, leading)| (*node, weight(leading)))
        .collect();
    let (hot, _) = loads.iter().max_by_key(|(node, load)| (**load, *node))?;
    let movable: Vec<&Leading> = busy
        .get(hot)?
        .iter()
        .filter(|led| !resting.contains(&led.shard()))
        .collect();
    let mut best = (spread(&loads), None);
    for led in &movable {
        let moved = led.rate().weight();
        if let Some((spread, to)) = closest(&loads, *hot, moved, replicas.get(&led.shard()))
            && spread < best.0
        {
            let chosen = Move {
                shard: led.shard(),
                from: *hot,
                to,
            };
            best = (spread, Some(Step::Lead(chosen)));
        }
    }
    if best.1.is_some() {
        return best.1;
    }
    for led in &movable {
        let Some(at) = led.even().filter(|_| heat.reached(led.rate())) else {
            continue;
        };
        let half = led.rate().weight().div_ceil(2);
        if let Some((spread, _)) = closest(&loads, *hot, half, replicas.get(&led.shard()))
            && spread < best.0
        {
            let cut = Cut {
                shard: led.shard(),
                leader: *hot,
                at: at.to_vec(),
            };
            best = (spread, Some(Step::Split(cut)));
        }
    }
    best.1
}

/// Where load `moved` off node `hot` of `loads` leaves the nodes closest:
/// to which of `holders` that `hot` is busier than by more than a quarter,
/// and how far apart they all end.
fn closest(
    loads: &BTreeMap<NodeId, u64>,
    hot: NodeId,
    moved: u64,
    holders: Option<&BTreeSet<NodeId>>,
) -> Option<(u64, NodeId)> {
    let heat = *loads.get(&hot)?;
    let mut best: Option<(u64, NodeId)> = None;
    for to in holders.into_iter().flatten().filter(|to| **to != hot) {
        let Some(cold) = loads.get(to) else {
            continue;
        };
        // Busier by more than a quarter: nodes about as busy are left
        // alone.
        if heat.saturating_mul(4) <= cold.saturating_mul(5) {
            continue;
        }
        let mut after = loads.clone();
        let _hot = after.insert(hot, heat.saturating_sub(moved));
        let _cold = after.insert(*to, cold.saturating_add(moved));
        let spread = spread(&after);
        if best.is_none_or(|(least, _)| spread < least) {
            best = Some((spread, *to));
        }
    }
    best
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
