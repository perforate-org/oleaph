//! Which nodes hold which shard: what the leader of the meta shard has the
//! shards' leaders change next, worked out from how the nodes fare now.
//!
//! Nothing is kept from one plan to the next. A learner of a shard that all
//! its voters outlive is there to vote in place of one of them, and the plan
//! finds whom from the same rules that brought it there, or lets it go.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use oleaph_meta::Place;
use oleaph_net::Change;
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

/// How many replicas of a shard vote.
pub const VOTERS: usize = 3;

/// How many replicas of the meta shard vote where there are as many nodes:
/// every other shard is found through it, so it survives two at once.
const META_VOTERS: usize = 5;

/// How many other nodes a node shares shards with, in a cluster of more than
/// [`FEW`]. Three nodes that fail at once lose data only if some shard is on
/// just them, so the fewer sets of three hold a shard, the less likely that
/// is; but a node that fails is refilled from its partners, which share that
/// work the better the more they are.
const PARTNERS: usize = 10;

/// A cluster so small that any node may share a shard with any other.
const FEW: usize = 12;

/// Whether a node holds replicas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Presence {
    /// It answers.
    Here,
    /// It does not answer, for less long than makes it lost.
    Quiet,
    /// It has not answered for so long that others take its replicas.
    Lost,
    /// It answers, and its operator takes it out of use.
    Draining,
}

impl Presence {
    /// Whether it does not answer.
    const fn silent(self) -> bool {
        matches!(self, Self::Quiet | Self::Lost)
    }
}

/// How many bytes a node's disk has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    free: u64,
    total: u64,
    kept: u64,
}

impl Room {
    /// `total` bytes, of which `free` may still be filled, though its node
    /// keeps `kept` of them free.
    #[must_use]
    pub const fn new((free, total): (u64, u64), kept: u64) -> Self {
        Self { free, total, kept }
    }

    /// Whether as much as is to be kept free stays so after it took `bytes`
    /// more.
    const fn takes(self, bytes: u64) -> bool {
        self.free.saturating_sub(bytes) >= self.kept
    }
}

/// A node, as far as holding replicas goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    presence: Presence,
    room: Option<Room>,
    place: Option<Place>,
}

impl Host {
    /// One in `presence`, with the disk `room`, that stands at `place`.
    #[must_use]
    pub const fn new(presence: Presence, room: Option<Room>, place: Option<Place>) -> Self {
        Self {
            presence,
            room,
            place,
        }
    }
}

/// The members of a shard, as its leader has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seats {
    shard: ShardId,
    leader: NodeId,
    voters: BTreeSet<NodeId>,
    learners: BTreeSet<NodeId>,
    bytes: u64,
}

impl Seats {
    /// Those of `shard`, which `leader` leads and whose data takes `bytes`.
    #[must_use]
    pub fn new(
        (shard, bytes): (ShardId, u64),
        leader: NodeId,
        (voters, learners): (BTreeSet<NodeId>, BTreeSet<NodeId>),
    ) -> Self {
        Self {
            shard,
            leader,
            voters,
            learners,
            bytes,
        }
    }

    /// The shard.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// Whether `node` holds a replica.
    fn holds(&self, node: NodeId) -> bool {
        self.voters.contains(&node) || self.learners.contains(&node)
    }

    /// The voters, once `by` votes too, in place of `gone` if someone goes.
    fn after(&self, gone: Option<NodeId>, by: NodeId) -> BTreeSet<NodeId> {
        let stay = self.voters.iter().filter(|voter| Some(**voter) != gone);
        stay.copied().chain([by]).collect()
    }

    /// `act`, for the leader.
    const fn step(&self, act: Act) -> Step {
        Step {
            shard: self.shard,
            leader: self.leader,
            act,
        }
    }
}

/// What the leader of a shard is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Act {
    /// Hand its lead to a voter.
    Lead(NodeId),
    /// Take a node in as a learner.
    Invite(NodeId),
    /// Change the members otherwise.
    Change(Change),
}

/// A step: `act` for the leader of `shard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    shard: ShardId,
    leader: NodeId,
    act: Act,
}

impl Step {
    /// The shard whose members change.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The node that leads it.
    #[must_use]
    pub const fn leader(&self) -> NodeId {
        self.leader
    }

    /// What the leader does.
    #[must_use]
    pub const fn act(&self) -> &Act {
        &self.act
    }

    /// The node that takes the shard in with it.
    const fn taker(&self) -> Option<NodeId> {
        match self.act {
            Act::Invite(node) => Some(node),
            Act::Lead(_) | Act::Change(_) => None,
        }
    }
}

/// How much moving a replica from one node to another gains: the more data
/// centers its shard stands in first, then how few nodes share shards with
/// too many others, then how much less full the node it leaves was than the
/// one it goes to, then how much of that it moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Gain {
    places: usize,
    crowded: Reverse<usize>,
    apart: Fill,
    moved: Fill,
}

/// The nodes of a cluster, and the shards they hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    hosts: BTreeMap<NodeId, Host>,
    shards: BTreeMap<ShardId, Seats>,
    /// Whom each node shares a shard of data with, in a cluster of more
    /// than [`FEW`].
    partners: BTreeMap<NodeId, BTreeSet<NodeId>>,
}

/// Of a node's disk, the part its shards fill, in units of 2^-32.
type Fill = u128;

impl Layout {
    /// `hosts`, and `shards` on them. A shard nobody leads now is left out.
    pub fn new(hosts: BTreeMap<NodeId, Host>, shards: impl IntoIterator<Item = Seats>) -> Self {
        let shards = shards.into_iter().map(|seats| (seats.shard, seats));
        let mut layout = Self {
            hosts,
            shards: shards.collect(),
            partners: BTreeMap::new(),
        };
        if layout.hosts.len() > FEW {
            layout.partners = layout.partners();
        }
        layout
    }

    fn partners(&self) -> BTreeMap<NodeId, BTreeSet<NodeId>> {
        let mut partners: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
        for seats in self.data() {
            for node in &seats.voters {
                let others = seats.voters.iter().filter(|other| *other != node);
                partners.entry(*node).or_default().extend(others);
            }
        }
        partners
    }

    /// How many nodes share shards with more than [`PARTNERS`] others once
    /// `by` shares one with `stay`, and did not do so with them before.
    fn crowded(&self, stay: &BTreeSet<NodeId>, by: NodeId) -> usize {
        if self.hosts.len() <= FEW {
            return 0;
        }
        let known = self.partners.get(&by);
        let count = |node: NodeId| self.partners.get(&node).map_or(0, BTreeSet::len);
        let new: Vec<NodeId> = stay
            .iter()
            .copied()
            .filter(|node| *node != by && !known.is_some_and(|known| known.contains(node)))
            .collect();
        let own = count(by).saturating_add(new.len()) > PARTNERS && !new.is_empty();
        let others = new.iter().filter(|node| count(**node) >= PARTNERS);
        others.count().saturating_add(usize::from(own))
    }

    /// The next steps, at most one for each shard.
    ///
    /// In a cluster of no more nodes than [`VOTERS`] each node holds each
    /// shard, and the operator says so: there are none. While more than a
    /// third of the nodes are silent, it is more likely the network that
    /// fails than the nodes, and copying would only make it worse.
    #[must_use]
    pub fn steps(&self) -> Vec<Step> {
        let silent = self.hosts.values().filter(|host| host.presence.silent());
        if self.hosts.len() <= VOTERS || silent.count().saturating_mul(3) > self.hosts.len() {
            return Vec::new();
        }
        // A node takes in one shard at a time.
        let mut taking: BTreeSet<NodeId> = self
            .data()
            .flat_map(|seats| &seats.learners)
            .copied()
            .collect();
        let mut steps = Vec::new();
        for seats in self.data() {
            let step = self.settle(seats, &taking).map(|act| seats.step(act));
            taking.extend(step.as_ref().and_then(Step::taker));
            steps.extend(step);
        }
        if let Some(meta) = self.shards.get(&ShardId::META) {
            steps.extend(self.settle_meta(meta).map(|act| meta.step(act)));
        }
        // Shards move to even the nodes out one at a time, while nothing
        // more pressing goes on.
        if steps.is_empty() && taking.is_empty() {
            steps.extend(self.even_out());
        }
        steps
    }

    /// How many shards have a replica to replace, or too few, while no node
    /// can take one in.
    #[must_use]
    pub fn stuck(&self) -> usize {
        if self.hosts.len() <= VOTERS {
            return 0;
        }
        let waits = |seats: &&Seats| {
            let gone = self.leaving(seats);
            (gone.is_some() || seats.voters.len() < VOTERS)
                && seats.learners.is_empty()
                && self.candidate(seats, gone, &BTreeSet::new()).is_none()
        };
        self.data().filter(waits).count()
    }

    /// The nodes to start a new shard on: [`VOTERS`] that answer and have
    /// room, in as many places as there are, and of those the least full.
    /// `None` where each node holds each shard, or too few can take one.
    #[must_use]
    pub fn founders(&self) -> Option<BTreeSet<NodeId>> {
        if self.hosts.len() <= VOTERS {
            return None;
        }
        let mut founders = BTreeSet::new();
        for _ in 0..VOTERS {
            // Whom it is led by, and which it is, matters to no candidate.
            let so_far = (founders.clone(), BTreeSet::new());
            let seats = Seats::new((ShardId::META, 0), NodeId::new(0), so_far);
            let _new = founders.insert(self.candidate(&seats, None, &BTreeSet::new())?);
        }
        Some(founders)
    }

    /// Every shard but the meta shard.
    fn data(&self) -> impl Iterator<Item = &Seats> {
        let shards = self.shards.values();
        shards.filter(|seats| seats.shard != ShardId::META)
    }

    fn presence(&self, node: NodeId) -> Presence {
        // One that no one knows how to reach does not answer.
        self.hosts
            .get(&node)
            .map_or(Presence::Quiet, |host| host.presence)
    }

    /// The voter of `seats` that another is to take the place of first: one
    /// that is lost, or else one that is drained.
    fn leaving(&self, seats: &Seats) -> Option<NodeId> {
        let of = |presence| {
            let mut voters = seats.voters.iter().copied();
            voters.find(|voter| self.presence(*voter) == presence)
        };
        of(Presence::Lost).or_else(|| of(Presence::Draining))
    }

    /// What `seats` needs so that [`VOTERS`] nodes that stay hold it, and
    /// nobody else, where those of `taking` take in a shard already.
    fn settle(&self, seats: &Seats, taking: &BTreeSet<NodeId>) -> Option<Act> {
        let mut learners = seats.learners.iter().copied();
        if let Some(gone) = learners.find(|node| self.presence(*node) != Presence::Here) {
            return Some(Act::Change(Change::Leave(gone)));
        }
        let gone = self.leaving(seats);
        let learner = seats.learners.first().copied();
        match (gone, learner) {
            (Some(gone), _) if gone == seats.leader && self.heir(seats).is_some() => {
                self.heir(seats).map(Act::Lead)
            }
            (Some(gone), Some(by)) => Some(Act::Change(Change::Replace { gone, by })),
            (Some(gone), None) => match self.candidate(seats, Some(gone), taking) {
                Some(by) => Some(Act::Invite(by)),
                None if seats.voters.len() > VOTERS => Some(Act::Change(Change::Leave(gone))),
                None => None,
            },
            (None, Some(by)) if seats.voters.len() < VOTERS => Some(Act::Change(Change::Vote(by))),
            (None, None) if seats.voters.len() < VOTERS => {
                self.candidate(seats, None, taking).map(Act::Invite)
            }
            (None, Some(by)) => {
                let replaces = |voter| Change::Replace { gone: voter, by };
                let succeeded = self.succeeded(seats, by);
                Some(Act::Change(succeeded.map_or(Change::Leave(by), replaces)))
            }
            (None, None) => None,
        }
    }

    /// A voter of `seats` that stays, to lead in place of the leader.
    fn heir(&self, seats: &Seats) -> Option<NodeId> {
        let mut voters = seats.voters.iter().copied();
        voters.find(|voter| *voter != seats.leader && self.presence(*voter) == Presence::Here)
    }

    /// The node to hold `seats` in place of `gone`, or besides its voters:
    /// one that answers, has the room and takes in no other shard, so that
    /// its voters stand in as many places as they can, of those one that
    /// makes few share shards with too many others, and of those the one
    /// whose shards fill the least.
    fn candidate(
        &self,
        seats: &Seats,
        gone: Option<NodeId>,
        taking: &BTreeSet<NodeId>,
    ) -> Option<NodeId> {
        let fills = self.fills();
        self.takers(seats)
            .filter(|node| !taking.contains(node))
            .min_by_key(|node| {
                let after = seats.after(gone, *node);
                let places = Reverse(self.places(&after));
                let crowded = self.crowded(&after, *node);
                (places, crowded, fills.get(node).copied(), *node)
            })
    }

    /// The nodes that could take in a replica of `seats`.
    fn takers(&self, seats: &Seats) -> impl Iterator<Item = NodeId> {
        let hosts = self.hosts.iter().filter(|(node, host)| {
            host.presence == Presence::Here
                && !seats.holds(**node)
                && host.room.is_none_or(|room| room.takes(seats.bytes))
        });
        hosts.map(|(node, _)| *node)
    }

    /// In how many data centers `nodes` stand. Those that do not say count
    /// as one.
    fn places(&self, nodes: &BTreeSet<NodeId>) -> usize {
        let places: BTreeSet<Option<&Place>> = nodes
            .iter()
            .map(|node| self.hosts.get(node).and_then(|host| host.place.as_ref()))
            .collect();
        places.len()
    }

    /// How large a part of `node`'s disk `bytes` fill. Where a node does
    /// not say how large its disk is, all count as equally large.
    fn part(&self, node: NodeId, bytes: u64) -> Fill {
        let totals = self.hosts.values().map(|host| host.room);
        let known: Option<Vec<Room>> = totals.collect();
        let own = self.hosts.get(&node).and_then(|host| host.room);
        let total = known.and(own).map_or(1, |room| room.total).max(1);
        let filled = Fill::from(bytes) << 32_u32;
        filled.div_ceil(Fill::from(total))
    }

    /// How much of each node's disk its shards fill.
    fn fills(&self) -> BTreeMap<NodeId, Fill> {
        let mut held: BTreeMap<NodeId, u64> = self.hosts.keys().map(|node| (*node, 0)).collect();
        for seats in self.data() {
            for node in seats.voters.iter().chain(&seats.learners) {
                let bytes = held.entry(*node).or_default();
                *bytes = bytes.saturating_add(seats.bytes);
            }
        }
        held.into_iter()
            .map(|(node, bytes)| (node, self.part(node, bytes)))
            .collect()
    }

    /// The voter of `seats` whose place its learner `by`, which holds the
    /// data by now, is to take: one after whom the voters stand in more
    /// places, or in as many and whose node is fuller than `by`'s.
    fn succeeded(&self, seats: &Seats, by: NodeId) -> Option<NodeId> {
        let fills = self.fills();
        let (now, own) = (self.places(&seats.voters), fills.get(&by)?);
        let voters = seats.voters.iter().copied();
        voters
            .filter_map(|gone| {
                let (after, fill) = (self.places(&seats.after(Some(gone), by)), fills.get(&gone)?);
                let better = after > now || (after == now && fill >= own);
                better.then_some((after, fill, gone))
            })
            .max()
            .map(|(_, _, gone)| gone)
    }

    /// The step that begins to move a replica to where the voters of its
    /// shard stand in more places, or else from a node that is fuller by a
    /// quarter to one that stays less full than it: the move that evens
    /// them out the most.
    fn even_out(&self) -> Option<Step> {
        let fills = &self.fills();
        let moves = self.data().flat_map(|seats| {
            let takers = self.takers(seats);
            takers.filter_map(move |by| Some((self.gain(fills, seats, by)?, seats, by)))
        });
        let best = moves.max_by_key(|(gain, seats, by)| (*gain, seats.shard, *by));
        best.map(|(_, seats, by)| seats.step(Act::Invite(by)))
    }

    /// The most that `seats` gains by moving to `by` from one of its voters,
    /// if anything, where `fills` says how full each node is.
    fn gain(&self, fills: &BTreeMap<NodeId, Fill>, seats: &Seats, by: NodeId) -> Option<Gain> {
        let voters = seats.voters.iter();
        let gains = voters.filter_map(|gone| self.gained(fills, seats, (*gone, by)));
        gains.max()
    }

    /// What `seats` gains by moving from `gone` to `by`, if anything.
    fn gained(
        &self,
        fills: &BTreeMap<NodeId, Fill>,
        seats: &Seats,
        (gone, by): (NodeId, NodeId),
    ) -> Option<Gain> {
        let after = seats.after(Some(gone), by);
        let places = self
            .places(&after)
            .checked_sub(self.places(&seats.voters))?;
        let (from, to) = (*fills.get(&gone)?, *fills.get(&by)?);
        let moved = self.part(gone, seats.bytes);
        let left = from.saturating_sub(moved);
        let taken = to.saturating_add(self.part(by, seats.bytes));
        let evens = moved > 0 && from.saturating_mul(4) > to.saturating_mul(5) && left >= taken;
        (places > 0 || evens).then_some(Gain {
            places,
            crowded: Reverse(self.crowded(&after, by)),
            apart: from.saturating_sub(to),
            moved,
        })
    }

    /// How many replicas of the meta shard are to vote. One that votes beyond
    /// that, as nodes were taken out, goes on.
    fn meta_voters(&self) -> usize {
        let here = self.hosts.values();
        let here = here.filter(|host| host.presence == Presence::Here).count();
        if here < META_VOTERS {
            VOTERS
        } else {
            META_VOTERS
        }
    }

    /// What the meta shard `meta` needs. Every node is a member of it, so
    /// that each knows the others: those that do not vote are its learners.
    /// One that is drained votes until it holds no other shard, as the
    /// others hear of it through its replica.
    fn settle_meta(&self, meta: &Seats) -> Option<Act> {
        let busy = |node: NodeId| self.data().any(|seats| seats.holds(node));
        let gone = self
            .leaving(meta)
            .filter(|gone| self.presence(*gone) == Presence::Lost || !busy(*gone));
        let ready = meta.learners.iter().copied();
        let ready = ready.filter(|node| self.presence(*node) == Presence::Here);
        let by = ready.min_by_key(|node| (Reverse(self.places(&meta.after(gone, *node))), *node));
        match gone {
            Some(gone) if gone == meta.leader && self.heir(meta).is_some() => {
                self.heir(meta).map(Act::Lead)
            }
            Some(gone) => by.map(|by| Act::Change(Change::Replace { gone, by })),
            None if meta.voters.len() < self.meta_voters() => {
                by.map(|by| Act::Change(Change::Vote(by)))
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests;
