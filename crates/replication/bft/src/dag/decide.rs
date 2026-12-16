//! What a DAG decides of its leader slots.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use oleaph_consensus::Tolerance;

use super::rota::Rota;
use super::{Dag, Scope};
use crate::dag::{BlockId, Claim, Round, Slot};

/// What a DAG decides of a leader slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Decision {
    /// This block of the slot is committed, with the blocks it reaches
    /// that no earlier one committed.
    Commit(BlockId),
    /// The slot commits nothing.
    Skip,
    /// The DAG does not decide the slot yet.
    Undecided,
}

/// What a DAG decides of the leader slots, under a rota and a
/// committee's sizes.
#[derive(Debug, Clone, Copy)]
pub struct Decider<'a> {
    dag: &'a Dag,
    rota: &'a Rota,
    tolerance: Tolerance,
    /// The first round it decides the slots of.
    first: Round,
}

impl<'a> Decider<'a> {
    /// What `dag` decides when the leaders are `rota`'s and the committee
    /// is of `tolerance`.
    #[must_use]
    pub const fn new(dag: &'a Dag, rota: &'a Rota, tolerance: Tolerance) -> Self {
        Self {
            dag,
            rota,
            tolerance,
            first: Round::new(1),
        }
    }

    /// The same, deciding the slots of `first` and the rounds after it
    /// only: for a holder that knows the decisions of every slot before,
    /// which no slot's decision depends on.
    #[must_use]
    pub const fn from(mut self, first: Round) -> Self {
        self.first = first;
        self
    }

    /// The members whose blocks, not voting for a block, do not yet show
    /// that the fast path cannot have committed it: `f + p`.
    const fn opposing(self) -> usize {
        self.tolerance
            .faults()
            .saturating_add(self.tolerance.spare())
    }

    /// The decisions of the slots up to the first the DAG does not
    /// decide, in the rounds 1 to `last`, or from [`Self::from`]'s:
    /// what its holder commits, in order.
    #[must_use]
    pub fn decided(self, last: Round) -> Vec<(Slot, Decision)> {
        self.decisions(last)
            .into_iter()
            .take_while(|(_, decision)| *decision != Decision::Undecided)
            .collect()
    }

    /// Every slot's decision in the rounds 1 to `last`, or from
    /// [`Self::from`]'s, the slots in their order.
    ///
    /// A slot is decided by the votes of the round after it, by the
    /// claims of the round after that, or else by the first committed
    /// leader block three rounds after it or later that settles it,
    /// which is none past an undecided one.
    #[must_use]
    pub fn decisions(self, last: Round) -> BTreeMap<Slot, Decision> {
        let ranks: Vec<_> = self.rota.ranks().collect();
        let mut decided = BTreeMap::new();
        let mut round = last;
        while round != Round::FIRST && round >= self.first {
            for rank in ranks.iter().rev() {
                let slot = Slot::new(round, *rank);
                let decision = self
                    .direct(slot)
                    .unwrap_or_else(|| self.indirect(slot, &decided));
                let _old = decided.insert(slot, decision);
            }
            let Some(before) = round.before() else { break };
            round = before;
        }
        decided
    }

    /// The slot's decision by the blocks of the two rounds after it:
    /// `n - p` votes for a block, a quorum's claims that a block is
    /// committed, or a quorum's that the slot is skipped.
    fn direct(self, slot: Slot) -> Option<Decision> {
        let quorum = self.tolerance.quorum();
        let candidates = self.dag.candidates(slot, self.rota, Scope::All);
        let voted = candidates.iter().find(|block| {
            self.dag.supporters(**block, Scope::All).len() >= self.tolerance.fast_quorum()
        });
        let claimed = || {
            candidates.iter().find(|block| {
                self.dag
                    .claimers(slot, Claim::Commit(**block), Scope::All)
                    .len()
                    >= quorum
            })
        };
        voted
            .or_else(claimed)
            .map(|block| Decision::Commit(*block))
            .or_else(|| {
                (self.dag.claimers(slot, Claim::Skip, Scope::All).len() >= quorum)
                    .then_some(Decision::Skip)
            })
    }

    /// The slot's decision by the anchors after it, whose decisions are
    /// `later`: the first committed leader block three rounds after it or
    /// later that settles it, and none past an undecided one.
    fn indirect(self, slot: Slot, later: &BTreeMap<Slot, Decision>) -> Decision {
        let Some(from) = slot
            .round()
            .next()
            .and_then(Round::next)
            .and_then(Round::next)
        else {
            return Decision::Undecided;
        };
        later
            .range((Bound::Excluded(slot), Bound::Unbounded))
            .filter(|(anchor, _)| anchor.round() >= from)
            .find_map(|(_, decision)| match *decision {
                Decision::Skip => None,
                Decision::Undecided => Some(Decision::Undecided),
                Decision::Commit(block) => self.anchored(block, slot),
            })
            .unwrap_or(Decision::Undecided)
    }

    /// What the committed anchor `anchor` settles of `slot`, or `None`
    /// if it leaves the slot to the next anchor.
    ///
    /// A claim in the anchor's history decides. With none, a block of the
    /// slot is eliminated when the history shows that the fast path
    /// cannot have committed it; no block left skips the slot, one
    /// commits it, and more are an equivocating leader's that the history
    /// cannot tell apart.
    fn anchored(self, anchor: BlockId, slot: Slot) -> Option<Decision> {
        // What settles the slot lies in its round or above.
        let reached = self
            .dag
            .history(anchor, |cited| cited.round() >= slot.round());
        let scope = Scope::Within(&reached);
        let candidates = self.dag.candidates(slot, self.rota, scope);
        let claimed = candidates.iter().find(|block| {
            !self
                .dag
                .claimers(slot, Claim::Commit(**block), scope)
                .is_empty()
        });
        if let Some(block) = claimed {
            return Some(Decision::Commit(*block));
        }
        if !self.dag.claimers(slot, Claim::Skip, scope).is_empty() {
            return Some(Decision::Skip);
        }
        let mut survivors = candidates
            .iter()
            .filter(|block| !self.eliminated(**block, slot, &candidates, scope));
        match (survivors.next(), survivors.next()) {
            (None, _) => Some(Decision::Skip),
            (Some(block), None) => Some(Decision::Commit(*block)),
            (Some(_), Some(_)) => None,
        }
    }

    /// Whether the blocks in `scope` show that the fast path cannot have
    /// committed `block`, one of the `candidates` of `slot`: more than
    /// `f + p` members' blocks do not vote for it, or, the leader having
    /// made two blocks, `f + p` members' but the leader's.
    fn eliminated(
        self,
        block: BlockId,
        slot: Slot,
        candidates: &BTreeSet<BlockId>,
        scope: Scope<'_>,
    ) -> bool {
        let mut against = self.dag.opponents(block, scope);
        if against.len() > self.opposing() {
            return true;
        }
        if candidates.len() < 2 {
            return false;
        }
        if let Some(leader) = self.rota.leader(slot) {
            let _was = against.remove(&leader);
        }
        against.len() >= self.opposing()
    }
}
