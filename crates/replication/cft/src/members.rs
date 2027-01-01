//! Who votes and who learns: the members a log's last change names.

use std::collections::BTreeSet;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;

use crate::position::Index;

#[cfg(test)]
mod tests;

/// A change of one member, which [`Handle::edit`](crate::Handle::edit)
/// makes to the members as they are then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Edit {
    /// The node joins as a learner.
    Learn(NodeId),
    /// The node, a learner or not, joins the voters.
    Vote(NodeId),
    /// `by` votes in place of `gone`, which is no member any more: one
    /// change, so that the shard never waits on more voters than it needs.
    Replace {
        /// Who leaves.
        gone: NodeId,
        /// Who votes in its place.
        by: NodeId,
    },
    /// The node leaves, voter or learner.
    Leave(NodeId),
}

/// The part a node plays among the members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Part {
    /// It votes, before or after the change under way.
    Voter,
    /// It takes the log and votes for nobody.
    Learner,
    /// It is no member.
    Stranger,
}

/// The voters and learners of a shard.
///
/// Under a joint entry, on the way from the voters `old` to `new`, a
/// decision takes a majority of `old` and a majority of `new`; otherwise
/// the two are the same. Learners take the log and vote for nobody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    old: BTreeSet<NodeId>,
    new: BTreeSet<NodeId>,
    learners: BTreeSet<NodeId>,
}

impl Members {
    /// The voters `voters` and the learners `learners`, with no change
    /// under way. A learner that is also a voter counts as a voter.
    #[must_use]
    pub fn new(voters: BTreeSet<NodeId>, learners: BTreeSet<NodeId>) -> Self {
        let learners = learners
            .into_iter()
            .filter(|learner| !voters.contains(learner))
            .collect();
        Self {
            old: voters.clone(),
            new: voters,
            learners,
        }
    }

    /// Nobody: the members of a log that names none, which only a leader
    /// can give it, or the replica that founds the shard.
    pub(crate) const fn none() -> Self {
        Self {
            old: BTreeSet::new(),
            new: BTreeSet::new(),
            learners: BTreeSet::new(),
        }
    }

    /// The voters before the change under way, or the voters.
    #[must_use]
    pub const fn old_voters(&self) -> &BTreeSet<NodeId> {
        &self.old
    }

    /// The voters after the change under way, or the voters.
    #[must_use]
    pub const fn new_voters(&self) -> &BTreeSet<NodeId> {
        &self.new
    }

    /// The learners.
    #[must_use]
    pub const fn learners(&self) -> &BTreeSet<NodeId> {
        &self.learners
    }

    /// Whether a change of voters is under way: a joint entry.
    #[must_use]
    pub fn is_joint(&self) -> bool {
        self.old != self.new
    }

    /// Whether `node` votes, in `old` or in `new`.
    #[must_use]
    pub fn votes(&self, node: NodeId) -> bool {
        self.old.contains(&node) || self.new.contains(&node)
    }

    /// The members after a change to `voters` and `learners`: a joint
    /// entry from the voters to `voters`, or, when the voters stay, the
    /// new members alone. A learner among `voters` is a voter; one among
    /// the voters that leave votes until the joint entry is left.
    pub(crate) fn towards(&self, voters: BTreeSet<NodeId>, learners: BTreeSet<NodeId>) -> Self {
        if voters == self.new {
            Self::new(voters, learners)
        } else {
            Self {
                old: self.new.clone(),
                learners: learners
                    .into_iter()
                    .filter(|learner| !voters.contains(learner))
                    .collect(),
                new: voters,
            }
        }
    }

    /// The voters and the learners once `edit` is made to the members
    /// that the change under way, if any, leaves.
    pub(crate) fn edited(&self, edit: Edit) -> (BTreeSet<NodeId>, BTreeSet<NodeId>) {
        let mut voters = self.new.clone();
        let mut learners = self.learners.clone();
        match edit {
            Edit::Learn(node) => {
                let _new = learners.insert(node);
            }
            Edit::Vote(node) => {
                let _was = learners.remove(&node);
                let _new = voters.insert(node);
            }
            Edit::Replace { gone, by } => {
                let _was_voter = voters.remove(&gone);
                let _was_learner = learners.remove(&gone);
                let _learned = learners.remove(&by);
                let _new = voters.insert(by);
            }
            Edit::Leave(node) => {
                let _was_voter = voters.remove(&node);
                let _was_learner = learners.remove(&node);
            }
        }
        (voters, learners)
    }

    /// The part `node` plays.
    #[must_use]
    pub fn part(&self, node: NodeId) -> Part {
        if self.votes(node) {
            Part::Voter
        } else if self.learners.contains(&node) {
            Part::Learner
        } else {
            Part::Stranger
        }
    }

    /// The members once the change under way is over: `new` alone.
    pub(crate) fn left(&self) -> Self {
        Self::new(self.new.clone(), self.learners.clone())
    }

    /// Whether `node` votes once the change under way is over.
    pub(crate) fn keeps(&self, node: NodeId) -> bool {
        self.new.contains(&node)
    }

    /// Whether `node` votes or learns.
    #[must_use]
    pub fn includes(&self, node: NodeId) -> bool {
        self.votes(node) || self.learners.contains(&node)
    }

    /// Every voter and learner.
    #[must_use]
    pub fn everyone(&self) -> BTreeSet<NodeId> {
        self.old
            .iter()
            .chain(&self.new)
            .chain(&self.learners)
            .copied()
            .collect()
    }

    /// Everyone but `me`.
    pub(crate) fn besides(&self, me: NodeId) -> BTreeSet<NodeId> {
        let mut others = self.everyone();
        let _me = others.remove(&me);
        others
    }

    /// Every voter, old or new.
    pub fn voters(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.old
            .iter()
            .chain(self.new.difference(&self.old))
            .copied()
    }

    /// Whether `holders` make a quorum: a majority of `old` and of `new`.
    pub(crate) fn quorum(&self, holders: &BTreeSet<NodeId>) -> bool {
        majority(&self.old, holders) && majority(&self.new, holders)
    }

    /// Whether every quorum takes one of `holders`: of these members, and of
    /// those a change goes from or to.
    pub(crate) fn blocks(&self, holders: &BTreeSet<NodeId>) -> bool {
        [&self.old, &self.new].into_iter().all(|group| {
            let others: BTreeSet<NodeId> = group.difference(holders).copied().collect();
            !majority(group, &others)
        })
    }

    /// Whether a new leader takes back a write on the fast path that
    /// `holders`, among the voters that elected it, recorded: enough of the
    /// old voters or of the new hold it. Of a write that a superquorum
    /// recorded, that many of any quorum do.
    pub(crate) fn takes_back(&self, holders: &BTreeSet<NodeId>) -> bool {
        [&self.old, &self.new].into_iter().any(|group| {
            !group.is_empty() && group.intersection(holders).count() >= recovers(group.len())
        })
    }

    /// How far a quorum holds the log, when each member holds it as far
    /// as `held` says.
    pub(crate) fn agreed(&self, held: impl Fn(NodeId) -> Index) -> Index {
        agreed(&self.old, &held).min(agreed(&self.new, &held))
    }

    /// Appends the members' binary form to `out`.
    ///
    /// # Errors
    ///
    /// When a set of them holds more than `u32::MAX` members.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        for set in [&self.old, &self.new, &self.learners] {
            let count = u32::try_from(set.len())
                .map_err(|_| io::Error::other(format!("{} members are too many", set.len())))?;
            out.extend_from_slice(&count.to_le_bytes());
            for node in set {
                out.extend_from_slice(&node.get().to_le_bytes());
            }
        }
        Ok(())
    }

    /// Reads members off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When `reader` ends inside them.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            old: set(reader)?,
            new: set(reader)?,
            learners: set(reader)?,
        })
    }
}

/// How many of its voters' records make a new leader take a write back, of
/// `voters` in all: as many as recorded a write that is done, of the fewest
/// that may elect a leader, half of them after a revival.
const fn recovers(voters: usize) -> usize {
    superquorum(voters).saturating_sub(voters >> 1)
}

/// How many records, the leader's among them, make a write done, of
/// `voters` in all.
///
/// Of any half of them, more hold it than there are voters that do not, so
/// that no write that clashes with it is taken back in its place. It is
/// f + ⌈f/2⌉ + 1 of 2f + 1. `lean/Raft/Fast.lean` has the same numbers, and
/// `lean/Raft/Theorems.lean` the proof that they are enough.
#[must_use]
pub const fn superquorum(voters: usize) -> usize {
    (voters.saturating_add(voters >> 1) >> 1).saturating_add(1)
}

/// Whether `holders` hold a majority of `group`; never for an empty one.
fn majority(group: &BTreeSet<NodeId>, holders: &BTreeSet<NodeId>) -> bool {
    let held = group.intersection(holders).count();
    held.saturating_mul(2) > group.len()
}

/// How far a majority of `group` holds the log; nothing for an empty one.
fn agreed(group: &BTreeSet<NodeId>, held: &impl Fn(NodeId) -> Index) -> Index {
    let mut indices: Vec<Index> = group.iter().map(|&node| held(node)).collect();
    indices.sort_unstable_by(|a, b| b.cmp(a));
    let majority = group.len().checked_div(2).unwrap_or(0);
    indices.get(majority).copied().unwrap_or(Index::ZERO)
}

fn set(reader: &mut Reader<'_>) -> Result<BTreeSet<NodeId>, DecodeError> {
    let count: u32 = reader.read()?;
    (0..count).map(|_| reader.read().map(NodeId::new)).collect()
}
