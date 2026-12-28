//! The blocks that wait for others, by name and by round.
//!
//! A member far behind, as one that starts again from a state it took,
//! may hold many blocks of the rounds now made while it still takes in
//! those of long ago. Each block it takes in offers the DAG those that
//! wait; trying them all every time would cost as many tries as wait,
//! for each block taken. The DAG takes no block of a round beyond its
//! reach ([`crate::dag::Dag::reach`]), which lacks a quorum's blocks of the round
//! before it: those are not tried until the DAG reaches them.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::NodeId;

use crate::dag::{Block, BlockId, Header, Round};

/// The blocks that wait, each with its header.
#[derive(Debug, Default)]
pub(super) struct Waiting {
    by_id: BTreeMap<BlockId, (Block, Header)>,
    by_round: BTreeSet<(Round, BlockId)>,
}

impl Waiting {
    /// Whether the block `id` waits.
    pub(super) fn contains(&self, id: BlockId) -> bool {
        self.by_id.contains_key(&id)
    }

    /// The block `id`, if it waits.
    pub(super) fn get(&self, id: BlockId) -> Option<&(Block, Header)> {
        self.by_id.get(&id)
    }

    /// Has the block `id` wait.
    pub(super) fn insert(&mut self, id: BlockId, block: Block, header: Header) {
        let _new = self.by_round.insert((header.round(), id));
        let _before = self.by_id.insert(id, (block, header));
    }

    /// Has the block `id` wait no longer: the block, if it waited.
    pub(super) fn remove(&mut self, id: BlockId) -> Option<(Block, Header)> {
        let removed = self.by_id.remove(&id)?;
        let _gone = self.by_round.remove(&(removed.1.round(), id));
        Some(removed)
    }

    /// The members that made blocks that wait of round `from` or later, each
    /// once: those of the last rounds first.
    pub(super) fn authors_from(&self, from: Round) -> impl Iterator<Item = NodeId> {
        let made = self.by_round.range((from, BlockId::new([0; 32]))..).rev();
        let mut named = BTreeSet::new();
        made.filter_map(|(_, id)| self.by_id.get(id).map(|(_, header)| header.author()))
            .filter(move |author| named.insert(*author))
    }

    /// The members that made blocks that wait of `round`.
    pub(super) fn authors_of(&self, round: Round) -> BTreeSet<NodeId> {
        let last = (round, BlockId::new([u8::MAX; 32]));
        let made = self.by_round.range((round, BlockId::new([0; 32]))..=last);
        made.filter_map(|(_, id)| self.by_id.get(id).map(|(_, header)| header.author()))
            .collect()
    }

    /// Those that wait.
    pub(super) fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.by_id.values().map(|(block, _)| block)
    }

    /// The headers of those that wait.
    pub(super) fn headers(&self) -> impl Iterator<Item = &Header> {
        self.by_id.values().map(|(_, header)| header)
    }

    /// Those that wait of the rounds up to `reach`, the last of which
    /// the DAG may take a block in ([`crate::dag::Dag::reach`]), the earliest
    /// first.
    pub(super) fn within(&self, reach: Round) -> impl Iterator<Item = (BlockId, &Header)> {
        self.by_round
            .iter()
            .take_while(move |(round, _)| *round <= reach)
            .filter_map(|(_, id)| self.by_id.get(id).map(|(_, header)| (*id, header)))
    }

    /// Lets go of those of the rounds that `kept` does not keep, which
    /// are the earliest, and returns them.
    pub(super) fn shed(&mut self, kept: impl Fn(Round) -> bool) -> Vec<Block> {
        let mut shed = Vec::new();
        while let Some(&(round, id)) = self.by_round.first() {
            if kept(round) {
                break;
            }
            let _first = self.by_round.pop_first();
            shed.extend(self.by_id.remove(&id).map(|(block, _)| block));
        }
        shed
    }
}
