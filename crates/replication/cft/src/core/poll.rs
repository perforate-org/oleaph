//! Who answered a replica that stands for election, or asks whether it
//! may, and what their answers carry.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use super::step::Recall;
use crate::members::Members;
use crate::message::{Disk, Plea, Verdict};
use crate::position::Incarnation;

/// The voters that answered one replica, itself among them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Poll {
    /// Those that vote for it, or would.
    granted: BTreeSet<NodeId>,
    /// Those that forgot what they acknowledged and hold no more than it
    /// does.
    forgot: BTreeSet<NodeId>,
    /// Those, among both, whose disks lost something: what a quorum
    /// acknowledged, they may lack.
    lost: BTreeSet<NodeId>,
    /// Those that vote for another, or never will for it.
    refused: BTreeSet<NodeId>,
    /// The incarnation each said in that it would vote for it, or forgot.
    met: BTreeMap<NodeId, Incarnation>,
}

impl Poll {
    /// `me` alone, which asks whether the voters would vote for it, and
    /// recalls as `recall` says.
    pub(crate) fn asked(me: NodeId, recall: Recall) -> Self {
        let mut poll = Self::default();
        let verdict = if recall.stands() {
            Verdict::Granted(recall.disk())
        } else {
            Verdict::Forgot(recall.disk())
        };
        poll.take(me, verdict);
        poll
    }

    /// `me` alone, which votes for itself, and recalls as `recall` says, once
    /// those that `asked` met said that they would vote for it.
    pub(crate) fn stood(me: NodeId, recall: Recall, asked: &Self) -> Self {
        let mut poll = Self {
            met: asked.met.clone(),
            ..Self::default()
        };
        poll.take(me, Verdict::Granted(recall.disk()));
        poll
    }

    /// Takes the answer of `voter`.
    pub(crate) fn take(&mut self, voter: NodeId, verdict: Verdict) {
        let (answered, disk) = match verdict {
            Verdict::Granted(disk) => (&mut self.granted, disk),
            Verdict::Forgot(disk) => (&mut self.forgot, disk),
            Verdict::Refused => (&mut self.refused, Disk::Kept),
        };
        let _new: bool = answered.insert(voter);
        if disk == Disk::Lost {
            let _first: bool = self.lost.insert(voter);
        }
    }

    /// Takes the answer of `voter`, in `incarnation`, to whether it would
    /// vote for it, unless it refuses.
    pub(crate) fn hear(&mut self, voter: NodeId, verdict: Verdict, incarnation: Incarnation) {
        self.take(voter, verdict);
        let _earlier: Option<Incarnation> = self.met.insert(voter, incarnation);
    }

    /// `plea` as `voter` is to read it.
    pub(crate) fn addressed(&self, plea: Plea, voter: NodeId) -> Plea {
        match plea {
            Plea::Found(_) => Plea::Found(self.met.get(&voter).copied()),
            Plea::Revive(_) => Plea::Revive(self.met.get(&voter).copied()),
            Plea::Vote | Plea::Handed => plea,
        }
    }

    /// Whether a quorum of `members` votes for it.
    pub(crate) fn carries(&self, members: &Members) -> bool {
        members.quorum(&self.granted)
    }

    /// Whether no quorum is left among the voters of `members` that answered
    /// it, before it stood or since. One that never did may be gone, as the
    /// leader before is.
    pub(crate) fn failed(&self, members: &Members) -> bool {
        let silent =
            |voter: &NodeId| !self.met.contains_key(voter) && !self.granted.contains(voter);
        let wanting = members
            .voters()
            .filter(|voter| self.refused.contains(voter) || silent(voter));
        members.blocks(&wanting.collect())
    }

    /// Whether they carry a revival: every voter of `members` answered,
    /// and every quorum has one whose disk lost nothing. That one holds
    /// what the quorum committed, unless it forgot it: then nobody has it.
    pub(crate) fn revives(&self, members: &Members) -> bool {
        let answered = || self.granted.union(&self.forgot);
        let kept: BTreeSet<NodeId> = answered()
            .filter(|voter| !self.lost.contains(voter))
            .copied()
            .collect();
        members
            .voters()
            .all(|voter| self.granted.contains(&voter) || self.forgot.contains(&voter))
            && members.blocks(&kept)
    }

    /// Those that vote for it, those that forgot, and those among both
    /// whose disks lost something.
    #[cfg(test)]
    pub(crate) const fn told(&self) -> [&BTreeSet<NodeId>; 3] {
        [&self.granted, &self.forgot, &self.lost]
    }

    /// The incarnation each answered in.
    #[cfg(test)]
    pub(crate) const fn met(&self) -> &BTreeMap<NodeId, Incarnation> {
        &self.met
    }
}
