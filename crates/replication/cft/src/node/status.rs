//! What a running replica can tell of itself.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use oleaph_consensus::NodeId;

use super::likeness::Comparing;
use crate::core::{Core, Keeping, Recall, Standing};
use crate::members::{Members, Part};
use crate::position::{Index, Position, Term};

/// Where a replica stands, as its core and machine had it when asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    standing: Standing,
    term: Term,
    leader: Option<NodeId>,
    led_from: Option<Index>,
    commit: Index,
    last: Position,
    durable: Index,
    snapshotted: Index,
    shed: Index,
    applied: Index,
    members: Members,
    changed: Index,
    matched: BTreeMap<NodeId, Index>,
    keeping: Keeping,
    recall: Recall,
    renewed: Index,
    unlike: BTreeSet<NodeId>,
}

impl Status {
    /// What `core` says, with a machine that applied up to `applied`, and
    /// what came of `comparing` its state with the others'.
    pub(super) fn of(core: &Core, applied: Index, comparing: &Comparing) -> Self {
        Self {
            standing: core.standing(),
            term: core.term(),
            leader: core.leader(),
            led_from: core.led_from(),
            commit: core.commit(),
            last: core.last(),
            durable: core.durable(),
            snapshotted: core.snapshotted(),
            shed: core.base().last().index(),
            applied,
            members: core.members().clone(),
            changed: core.changed(),
            matched: core.matched(),
            keeping: core.keeping(),
            recall: core.recall(),
            renewed: core.hard().renewed(),
            unlike: comparing.unlike().clone(),
        }
    }

    /// The part it plays in its term.
    #[must_use]
    pub const fn standing(&self) -> Standing {
        self.standing
    }

    /// Its term.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// The leader of its term, once known.
    #[must_use]
    pub const fn leader(&self) -> Option<NodeId> {
        self.leader
    }

    /// As the leader, where the first entry of its term sits (see
    /// [`Core::led_from`]).
    #[must_use]
    pub const fn led_from(&self) -> Option<Index> {
        self.led_from
    }

    /// How far it knows the log is committed.
    #[must_use]
    pub const fn commit(&self) -> Index {
        self.commit
    }

    /// Where its log ends.
    #[must_use]
    pub const fn last(&self) -> Position {
        self.last
    }

    /// How much of its log its disk holds.
    #[must_use]
    pub const fn durable(&self) -> Index {
        self.durable
    }

    /// The index of the last entry its snapshot holds.
    #[must_use]
    pub const fn snapshotted(&self) -> Index {
        self.snapshotted
    }

    /// The index of the last entry it let go from memory, as every
    /// member's disk holds it or its snapshot does.
    #[must_use]
    pub const fn shed(&self) -> Index {
        self.shed
    }

    /// How far its machine applied the log.
    #[must_use]
    pub const fn applied(&self) -> Index {
        self.applied
    }

    /// How it keeps its log, as a crash would find it.
    #[must_use]
    pub const fn keeping(&self) -> Keeping {
        self.keeping
    }

    /// Whether it still holds everything it acknowledged.
    #[must_use]
    pub const fn recall(&self) -> Recall {
        self.recall
    }

    /// Whether it applies the entry at `index` for the first time, as far
    /// as its journal tells: its disk lost nothing since it held that entry.
    /// What it does as it applies one it may have applied before, it may
    /// have done before.
    #[must_use]
    pub const fn first_applies(&self, index: Index) -> bool {
        matches!(self.recall, Recall::Whole | Recall::Forgetful) && self.renewed.get() < index.get()
    }

    /// The part `node` plays among the members its log's last change
    /// names, committed or not.
    #[must_use]
    pub fn part(&self, node: NodeId) -> Part {
        self.members.part(node)
    }

    /// Every voter and learner its log's last change names.
    #[must_use]
    pub fn everyone(&self) -> BTreeSet<NodeId> {
        self.members.everyone()
    }

    /// Every voter its log's last change names, before or after the
    /// change under way.
    #[must_use]
    pub fn voters(&self) -> BTreeSet<NodeId> {
        self.members.voters().collect()
    }

    /// The members once the change under way, if any, is over.
    #[must_use]
    pub fn settling(&self) -> Members {
        self.members.left()
    }

    /// Whether no change of members is under way as far as it knows: the
    /// last change committed, and it was no joint entry on the way to
    /// other voters. The next change can start then.
    #[must_use]
    pub fn settled(&self) -> bool {
        !self.members.is_joint() && self.changed <= self.commit
    }

    /// The index of the change its members come from, 0 for none: a
    /// later change has a later index.
    #[must_use]
    pub const fn changed(&self) -> Index {
        self.changed
    }

    /// While it leads, those whose state was not its own when it last compared
    /// them, though they applied the same log, and no majority of the voters had
    /// the same one: one or more of them are wrong, and nothing tells which.
    #[must_use]
    pub const fn unlike(&self) -> &BTreeSet<NodeId> {
        &self.unlike
    }

    /// While it leads, how much of its log `peer`'s disk holds, as far as
    /// it heard; `None` for a replica that is no other member, or when it
    /// does not lead.
    #[must_use]
    pub fn matched(&self, peer: NodeId) -> Option<Index> {
        self.matched.get(&peer).copied()
    }
}

/// The members a core names, as it last let go of them: what a thread
/// that must not wait for the core reads.
#[derive(Debug)]
pub(super) struct Published(Mutex<Arc<Members>>);

impl Published {
    /// `members`, the core's now.
    pub(super) fn new(members: Members) -> Self {
        Self(Mutex::new(Arc::new(members)))
    }

    /// Publishes what `fresh` makes of the members published last, if it
    /// makes anything: the core's members, where they changed.
    pub(super) fn update(&self, fresh: impl FnOnce(&Members) -> Option<Members>) {
        if let Ok(mut published) = self.0.lock()
            && let Some(members) = fresh(&published)
        {
            *published = Arc::new(members);
        }
    }

    /// What it published last, or `None` once a thread panicked
    /// publishing.
    pub(super) fn members(&self) -> Option<Arc<Members>> {
        self.0.lock().ok().map(|members| Arc::clone(&members))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::{Comparing, Status};
    use crate::core::{Config, Core, Hard, Keeping, Patience, Recall};
    use crate::log::Base;
    use crate::position::{Index, Term};

    #[test]
    fn a_replica_applies_for_the_first_time_what_comes_after_its_last_loss() {
        let first = |recall, index| {
            let config = Config::new(NodeId::new(1), Patience::new(30, 60), 10, 1);
            let hard = Hard::new(Term::new(1), None)
                .kept(Keeping::Synced, recall)
                .renewed_at(Index::new(5));
            let core = Core::recover(config, hard, Base::default(), Vec::new());
            Status::of(&core, Index::ZERO, &Comparing::default()).first_applies(Index::new(index))
        };
        assert!(!first(Recall::Whole, 5), "it may have held that before");
        assert!(first(Recall::Whole, 6));
        assert!(!first(Recall::Damaged, 6), "nor can it tell yet");
    }
}
