//! The sub-DAGs a DAG's decisions commit, each a height of the ledger
//! when it carries commands.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;

use super::header::{BlockId, Round, Slot};
use super::{Dag, Decision};
use crate::committee::Domain;

/// The derivation context of whose blocks of a round come first.
const TURN_CONTEXT: &str = "oleaph 2026-12 bft dag turn";

/// What one committed leader block commits: itself and the blocks it
/// reaches that no leader block before it committed, in the order their
/// commands run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subdag {
    slot: Slot,
    leader: BlockId,
    blocks: Vec<BlockId>,
}

impl Subdag {
    /// The leader slot whose block commits it.
    #[must_use]
    pub const fn slot(&self) -> Slot {
        self.slot
    }

    /// The leader block that commits it.
    #[must_use]
    pub const fn leader(&self) -> BlockId {
        self.leader
    }

    /// Its blocks, in the order their commands run: by round, and in a
    /// round by author, from an author that the slot and the round pick.
    #[must_use]
    pub fn blocks(&self) -> &[BlockId] {
        &self.blocks
    }
}

/// The order of a committee's members in each round of each sub-DAG:
/// theirs in the committee, turned so that another member comes first
/// each time, and no member's commands always run before the others'.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turns {
    members: Vec<NodeId>,
    domain: Domain,
}

impl Turns {
    /// The turns of `members`, in their order, of the committee that
    /// signs in `domain`.
    #[must_use]
    pub fn new(members: impl IntoIterator<Item = NodeId>, domain: Domain) -> Self {
        Self {
            members: members.into_iter().collect(),
            domain,
        }
    }

    /// The place of `author`'s blocks of `round` in the sub-DAG of
    /// `slot`: 0 comes first. One who is no member comes last.
    #[must_use]
    pub fn place(&self, slot: Slot, round: Round, author: NodeId) -> usize {
        let count = self.members.len();
        let Some(seat) = self.members.iter().position(|member| *member == author) else {
            return count;
        };
        let mut hasher = blake3::Hasher::new_derive_key(TURN_CONTEXT);
        let _domain = hasher.update(self.domain.as_bytes());
        let _slot = hasher.update(&slot.round().get().to_le_bytes());
        let _rank = hasher.update(&[slot.rank().get()]);
        let _round = hasher.update(&round.get().to_le_bytes());
        let drawn = hasher
            .finalize()
            .as_bytes()
            .first_chunk::<8>()
            .map_or(0, |bytes| u64::from_le_bytes(*bytes));
        let first = u64::try_from(count)
            .ok()
            .and_then(|count| drawn.checked_rem(count))
            .and_then(|first| usize::try_from(first).ok())
            .unwrap_or(0);
        // The member in seat `first` has place 0, the next 1, and so on
        // around.
        seat.checked_add(count)
            .and_then(|turned| turned.checked_sub(first))
            .and_then(|turned| turned.checked_rem(count))
            .unwrap_or(count)
    }
}

/// The blocks committed so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ledger {
    done: BTreeSet<BlockId>,
}

impl Ledger {
    /// A ledger with nothing committed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `block` is committed.
    #[must_use]
    pub fn holds(&self, block: BlockId) -> bool {
        self.done.contains(&block)
    }

    /// Commits what `decided` commits next, the decisions of the slots
    /// after those given before, in order: a sub-DAG for each committed
    /// leader block, of the blocks of `dag` it reaches that are not
    /// committed, the first blocks of round 0 apart.
    pub fn commit(
        &mut self,
        dag: &Dag,
        turns: &Turns,
        decided: &[(Slot, Decision)],
    ) -> Vec<Subdag> {
        decided
            .iter()
            .filter_map(|(slot, decision)| match decision {
                Decision::Commit(leader) => Some(self.subdag(dag, turns, *slot, *leader)),
                Decision::Skip | Decision::Undecided => None,
            })
            .collect()
    }

    fn subdag(&mut self, dag: &Dag, turns: &Turns, slot: Slot, leader: BlockId) -> Subdag {
        let mut fresh: Vec<(Round, usize, BlockId)> = dag
            .history(leader)
            .into_iter()
            .filter(|id| !self.done.contains(id))
            .filter_map(|id| {
                let header = dag.get(id)?;
                let round = header.round();
                (round != Round::FIRST)
                    .then(|| (round, turns.place(slot, round, header.author()), id))
            })
            .collect();
        fresh.sort_unstable();
        let blocks: Vec<BlockId> = fresh.into_iter().map(|(.., id)| id).collect();
        self.done.extend(blocks.iter().copied());
        Subdag {
            slot,
            leader,
            blocks,
        }
    }
}
