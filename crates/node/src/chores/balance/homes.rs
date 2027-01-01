//! Where the replicas of the shards are: refilling the shards of a node
//! that is lost, emptying one that its operator drains, and evening out how
//! full the nodes are.
//!
//! The node whose replica leads the meta shard asks every node how it fares,
//! records in the meta shard since when each that does not answer is silent
//! ([`oleaph_meta::Away::Silent`]), and has the leaders of the shards make the changes of
//! members that [`plan`] finds: a node takes a shard in as a learner first,
//! and votes in place of the one that leaves once it caught up, in one
//! change, so that the shard never counts on fewer voters than before.
//!
//! A replica that such a change left out may not hear of it, so each node
//! asks after those it holds that the registry places elsewhere
//! ([`inquire`]), and drops them once their leader says so.

pub mod plan;
mod roll;

use crate::chores::levels;
use oleaph_release::Course;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use oleaph_consensus::{Duty, Peer, Replicated as _};
use oleaph_meta::{Assurance, Meta, Placement, Registry, Space};
use oleaph_metrics::{Exposition, Values};
use oleaph_net::{Change, Founding, Inbox, Quic, Replica, Steer, Steered, Store};
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

use self::plan::{Act, Host, Layout, Room, Seats, Step};
use self::roll::Roll;
use super::fare::{Fare, Witness, now};

/// How long a node may take to say how it fares.
const PATIENCE: Duration = Duration::from_secs(3);

/// A round, run as often as a node checks its shards for splits.
///
/// If the replica of the meta shard of the node `witness` sees leads it,
/// records who is silent, and has the shards' leaders take the next steps,
/// where a node silent for `lost_after` is lost.
///
/// A step not taken, as when a learner did not catch up yet, is found again
/// in a later round.
pub async fn next((store, ask): (&Store, &Quic), witness: &Witness, lost_after: Duration) -> Round {
    let Some(replica) = store.inbox().replica(ShardId::META) else {
        return Round::default();
    };
    if replica.duty() != Duty::Mine {
        return Round::default();
    }
    let meta = Meta::new(&replica, ask);
    let Ok(registry) = meta.registry().await else {
        return Round::default();
    };
    let members = replica.members();
    let mut peers: BTreeMap<NodeId, Peer> = members
        .peers()
        .map(|(node, peer)| (node, peer.clone()))
        .collect();
    let mut strayed = Vec::new();
    for absence in registry.away() {
        if members.peer(absence.node()).is_none() {
            strayed.push(absence);
            let _none = peers.insert(absence.node(), absence.peer().clone());
        }
    }
    let me = replica.node();
    let mut others = peers.clone();
    let _own = others.remove(&me);
    let mut fares = asked(ask, &others).await;
    let _none = fares.insert(me, Some(witness.look()));
    let answered = fares.keys().copied().collect();
    let roll = Roll::new(registry.away(), answered, now());
    for announcement in roll.news(&peers) {
        // One not recorded is found again in the next round.
        drop(meta.announce(announcement).await);
    }
    // A node that no longer votes in the meta shard stays a learner of it.
    for absence in strayed {
        let back = Change::Learn(absence.node(), absence.peer().clone());
        drop(back.make(&replica).await);
    }
    let led = seats(&fares).iter().map(Seats::shard).collect();
    let course = levels::course(&registry, &replica);
    for founding in unfounded((&registry, course), &peers, &led) {
        // One that fails is found again in the next round.
        drop(found((&store.inbox(), ask), founding).await);
    }
    let hosts = hosts(&registry, (&peers, &fares), (&roll, lost_after));
    let layout = Layout::new(hosts, seats(&fares));
    let steps = layout.steps();
    let taken = steps.iter().map(|step| take((store, ask), &peers, step));
    let _taken = join_all(taken).await;
    let pace = if steps.is_empty() {
        Pace::Settled
    } else {
        Pace::Moving
    };
    Round {
        pace,
        stuck: layout.stuck(),
    }
}

/// What a round found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Round {
    pace: Pace,
    /// How many shards wait for a node to take a replica.
    stuck: usize,
}

const STUCK: Values = Values::gauge(
    "oleaph_shards_without_room",
    "Shards with a replica to replace that no node has room for, as the node that leads the meta shard finds; 0 on the others.",
);

impl Round {
    /// Whether replicas are where they are to be.
    #[must_use]
    pub const fn pace(&self) -> Pace {
        self.pace
    }

    /// What it found, as a page in the Prometheus text format.
    #[must_use]
    pub fn metrics(&self) -> String {
        let mut out = Exposition::default();
        let stuck = u64::try_from(self.stuck).unwrap_or(u64::MAX);
        out.value(&STUCK, &[], stuck);
        out.into_text()
    }
}

/// Whether replicas are where they are to be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pace {
    /// As far as this node sees.
    #[default]
    Settled,
    /// Some are on their way: another round is due [`SOON`].
    Moving,
}

/// How soon a round follows one that moved a replica: enough for a small
/// shard to be copied.
pub const SOON: Duration = Duration::from_secs(1);

/// How each of `peers` says it fares: `None` when it answered something
/// else. Those that do not answer are left out.
pub(crate) async fn asked(
    ask: &Quic,
    peers: &BTreeMap<NodeId, Peer>,
) -> BTreeMap<NodeId, Option<Fare>> {
    let asked = peers.iter().map(|(node, peer)| async move {
        let look = ask.steer(*node, peer, &Steer::Look);
        match tokio::time::timeout(PATIENCE, look).await {
            Ok(Ok(Steered::Seen(told))) => Some((*node, Fare::told(&told))),
            Ok(Ok(_)) => Some((*node, None)),
            Ok(Err(_)) | Err(_) => None,
        }
    });
    join_all(asked).await.into_iter().flatten().collect()
}

/// The nodes `peers`, as the `roll`, `fares` and the records of `registry`
/// tell of them.
fn hosts(
    registry: &Registry,
    (peers, fares): (&BTreeMap<NodeId, Peer>, &BTreeMap<NodeId, Option<Fare>>),
    (roll, lost_after): (&Roll<'_>, Duration),
) -> BTreeMap<NodeId, Host> {
    let mut places: BTreeMap<_, _> = registry
        .keepers()
        .map(|keeper| (keeper.node(), keeper.place().cloned()))
        .collect();
    peers
        .keys()
        .map(|node| {
            let fare = fares.get(node).and_then(Option::as_ref);
            let room = fare
                .and_then(Fare::disk)
                .map(|(free, total, kept)| Room::new((free, total), kept));
            let place = places.remove(node).flatten();
            let presence = roll.presence(*node, lost_after);
            (*node, Host::new(presence, room, place))
        })
        .collect()
}

/// The nodes to start the first shard of a new space on, and how to reach
/// them.
///
/// They are chosen as the replica `meta` of the meta shard and its
/// `registry` tell of the cluster: its voters, where each node holds each
/// shard or too few have room.
pub async fn founders(meta: &Replica, registry: &Registry, ask: &Quic) -> BTreeMap<NodeId, Peer> {
    let members = meta.members();
    let mut peers: BTreeMap<NodeId, Peer> = members
        .peers()
        .map(|(node, peer)| (node, peer.clone()))
        .collect();
    // A fourth node: of fewer, each holds each shard.
    let chosen = if let Some(_fourth) = peers.keys().nth(plan::VOTERS) {
        let fares = asked(ask, &peers).await;
        let answered = fares.keys().copied().collect();
        let roll = Roll::new(registry.away(), answered, now());
        // Nobody is lost for this: one that does not answer is passed over
        // either way.
        let hosts = hosts(registry, (&peers, &fares), (&roll, Duration::MAX));
        Layout::new(hosts, seats(&fares)).founders()
    } else {
        None
    };
    let is_chosen = |node| {
        let chosen = chosen.as_ref();
        chosen.map_or_else(|| members.votes(node), |chosen| chosen.contains(&node))
    };
    peers.retain(|node, _| is_chosen(*node));
    peers
}

/// The shards that `registry` records of new spaces and that none of the
/// nodes leads, as `led` tells, nor did any since: whoever made the space may
/// have stopped before the shard started. They begin on `course`.
fn unfounded(
    (registry, course): (&Registry, Course),
    peers: &BTreeMap<NodeId, Peer>,
    led: &BTreeSet<ShardId>,
) -> Vec<Founding> {
    let crash = registry.spaces().map(|(_, space)| space);
    let crash = crash.filter(|space| space.assurance() == Assurance::Cft);
    let crash: BTreeSet<_> = crash.map(Space::id).collect();
    let never = registry.placements().filter(|placed| {
        placed.membership() == 0
            && !placed.replicas().is_empty()
            && crash.contains(&placed.shard().space())
            && !led.contains(&placed.id())
    });
    never
        .filter_map(|placed| {
            let voters = placed.voters().into_iter();
            let voters: Option<BTreeMap<_, _>> = voters
                .map(|node| Some((node, peers.get(&node)?.clone())))
                .collect();
            Some(Founding::new(placed.shard().clone(), voters?, course))
        })
        .collect()
}

/// Has the founder of `founding` start its shard, unless it did.
///
/// # Errors
///
/// [`Unchanged`]: why it did not.
pub async fn found((inbox, ask): (&Inbox, &Quic), founding: Founding) -> Result<(), Unchanged> {
    let founder = founding.founder();
    match founder.map_or(Whom::Me, |founder| Whom::of(inbox.id(), founder)) {
        Whom::Me => Ok(oleaph_net::found(inbox, founding)?),
        Whom::Other(node, peer) => {
            let steer = Steer::Found(founding.clone());
            let answer = ask.steer(node, peer, &steer).await?;
            Unchanged::unless(answer, &Steered::Founded)
        }
    }
}

/// Whom a node has do something.
#[derive(Debug, PartialEq, Eq)]
enum Whom<'a> {
    /// Itself.
    Me,
    /// Another node, reached so.
    Other(NodeId, &'a Peer),
}

impl<'a> Whom<'a> {
    /// The node `node`, reached as `peer`, to the node `me`.
    fn of(me: NodeId, (node, peer): (NodeId, &'a Peer)) -> Self {
        if node == me {
            Self::Me
        } else {
            Self::Other(node, peer)
        }
    }
}

/// The members of each shard, as the nodes that lead them say in `fares`.
fn seats(fares: &BTreeMap<NodeId, Option<Fare>>) -> Vec<Seats> {
    let told = fares
        .iter()
        .filter_map(|(node, fare)| Some((*node, fare.as_ref()?)));
    told.flat_map(|(node, fare)| {
        fare.led()
            .map(move |led| Seats::new((led.shard, led.bytes), node, (led.voters, led.learners)))
    })
    .collect()
}

/// Has the leader of its shard take `step`: `Some` once it did.
async fn take(net: (&Store, &Quic), peers: &BTreeMap<NodeId, Peer>, step: &Step) -> Option<()> {
    let leader = (step.leader(), peers.get(&step.leader())?);
    let taken = match step.act() {
        Act::Lead(to) => hand(net, leader, (step.shard(), *to)).await,
        Act::Invite(node) => {
            let learn = Change::Learn(*node, peers.get(node)?.clone());
            change(net, leader, step.shard(), learn).await
        }
        Act::Change(made) => change(net, leader, step.shard(), made.clone()).await,
    };
    taken.ok()
}

/// Has the node `leader`, reached as its peer, hand its lead of `shard` to
/// `to`.
async fn hand(
    net: (&Store, &Quic),
    leader: (NodeId, &Peer),
    (shard, to): (ShardId, NodeId),
) -> Result<(), Unchanged> {
    let here = |replica: Arc<Replica>| async move { replica.hand_over(to).await };
    let there = (Steer::Lead(shard, to), Steered::Led);
    order(net, leader, shard, (here, there)).await
}

/// Has the node `leader`, reached as its peer, make `change` to the members of
/// `shard`, which it leads.
///
/// # Errors
///
/// [`Unchanged`]: also when it does not lead the shard any more.
pub async fn change(
    net: (&Store, &Quic),
    leader: (NodeId, &Peer),
    shard: ShardId,
    change: Change,
) -> Result<(), Unchanged> {
    let there = (Steer::Change(shard, change.clone()), Steered::Changed);
    let here = |replica: Arc<Replica>| async move { change.make(&replica).await.map(drop) };
    order(net, leader, shard, (here, there)).await
}

/// Has the node `leader`, reached as its peer, do something to `shard`,
/// which it leads: `here` does it to a replica of this node, and another
/// node does it when asked as `there` says, and answers so.
async fn order<Done: Future<Output = oleaph_raft::Result<()>>>(
    (store, ask): (&Store, &Quic),
    leader: (NodeId, &Peer),
    shard: ShardId,
    (here, there): (impl FnOnce(Arc<Replica>) -> Done, (Steer, Steered)),
) -> Result<(), Unchanged> {
    match Whom::of(store.id(), leader) {
        Whom::Me => {
            let replica = store.inbox().replica(shard);
            Ok(here(replica.ok_or(Unchanged::NoReplica(shard))?).await?)
        }
        Whom::Other(node, peer) => {
            let (steer, done) = there;
            Unchanged::unless(ask.steer(node, peer, &steer).await?, &done)
        }
    }
}

/// Why the leader of a shard did not do as it was asked.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unchanged {
    /// This node, which was to do it, holds no replica of the shard.
    #[error("this node holds no replica of {0}")]
    NoReplica(ShardId),
    /// This node's replica did not.
    #[error(transparent)]
    Here(#[from] oleaph_raft::Error),
    /// The other node was not reached.
    #[error("the leader does not answer: {0}")]
    Unreached(#[from] std::io::Error),
    /// The other node did not.
    #[error("{0}")]
    There(String),
}

impl Unchanged {
    /// `Ok` if the other node answered that it did, `done`, and not
    /// `answer` otherwise.
    fn unless(answer: Steered, done: &Steered) -> Result<(), Self> {
        if answer == *done {
            return Ok(());
        }
        Err(Self::There(if let Steered::Failed(why) = answer {
            why
        } else {
            "the leader answered something else".to_owned()
        }))
    }
}

/// Has each replica `store` holds that the registry places on other nodes
/// ask them whether it is left out, so that it goes if it is.
///
/// The registry is as this node's replica of the meta shard has it, which
/// may be behind: only what the leader of the shard says counts. The meta
/// shard's own replica asks while it knows no leader.
pub fn inquire(store: &Store) {
    let Some(meta) = store.inbox().replica(ShardId::META) else {
        return;
    };
    let peers = store.inbox().memberships().nodes();
    if meta.status().leader().is_none() {
        meta.inquire(peers.clone());
    }
    let Ok(registry) = meta.read_local(|state| Registry::read(state.kv())) else {
        return;
    };
    let me = store.id();
    for replica in store.replicas() {
        let placed = registry.placement(replica.shard_id());
        let Some(placed) = placed.filter(|placed| elsewhere(placed, me)) else {
            continue;
        };
        let holders = placed.replicas().iter();
        replica.inquire(holders.filter_map(|node| Some((*node, peers.get(node)?.clone()))));
    }
}

/// Whether `placed` names the nodes that hold a shard, and not `me`.
fn elsewhere(placed: &Placement, me: NodeId) -> bool {
    !placed.replicas().is_empty() && !placed.replicas().contains(&me)
}

#[cfg(test)]
pub(crate) mod tests;
