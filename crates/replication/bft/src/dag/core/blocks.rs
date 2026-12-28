//! The blocks a member took in: the latest whole, and of the others,
//! once its journal holds them, only what the consensus reads.
//!
//! A member keeps the blocks since the last checkpoint, for those that
//! fell behind, and at thousands of writes a second those are a hundred
//! megabytes of commands and signatures that it applied long ago. All it
//! reads of them is who made them and what they refer to. (Sui's
//! consensus does the same: its state of the DAG holds the last 500
//! rounds and reads the blocks before from its store.)

use std::collections::{BTreeMap, BTreeSet};

use crate::dag::ledger::Shelf;
use crate::dag::{Block, BlockId, Payload, Round, Vertex};
use crate::view::Time;

/// One block taken in.
#[derive(Debug)]
enum Held {
    /// As it came.
    Whole(Block),
    /// Without its signature and its commands.
    Bare(Vertex),
}

impl Held {
    const fn vertex(&self) -> &Vertex {
        match self {
            Self::Whole(block) => block.vertex(),
            Self::Bare(vertex) => vertex,
        }
    }

    const fn whole(&self) -> Option<&Block> {
        match self {
            Self::Whole(block) => Some(block),
            Self::Bare(_) => None,
        }
    }
}

/// The blocks a member took in, by name.
#[derive(Debug, Default)]
pub(super) struct Blocks {
    held: BTreeMap<BlockId, Held>,
    /// Their names, by round.
    rounds: BTreeSet<(Round, BlockId)>,
    /// Those held whole, by round.
    whole: BTreeSet<(Round, BlockId)>,
}

impl Blocks {
    /// Whether it holds the block `id`, whole or not.
    pub(super) fn contains(&self, id: BlockId) -> bool {
        self.held.contains_key(&id)
    }

    /// What the consensus reads of the block `id`, if it is here.
    pub(super) fn vertex(&self, id: BlockId) -> Option<&Vertex> {
        self.held.get(&id).map(Held::vertex)
    }

    /// The block `id` as it came, if it is held whole.
    pub(super) fn whole(&self, id: BlockId) -> Option<&Block> {
        self.held.get(&id)?.whole()
    }

    /// The blocks, by name.
    pub(super) fn iter(&self) -> impl Iterator<Item = (BlockId, &Vertex)> {
        self.held.iter().map(|(id, held)| (*id, held.vertex()))
    }

    /// Those of `round`, by name. The others ask for the blocks of round
    /// after round of a member that is behind, which holds thousands: to look
    /// through them all for each would take all its time.
    pub(super) fn of(&self, round: Round) -> impl Iterator<Item = (BlockId, &Vertex)> {
        let names = (round, BlockId::new([0; 32]))..=(round, BlockId::new([u8::MAX; 32]));
        let names = self.rounds.range(names);
        names.filter_map(|(_, id)| Some((*id, self.vertex(*id)?)))
    }

    /// The blocks held whole, by name.
    pub(super) fn wholes(&self) -> impl Iterator<Item = (BlockId, &Block)> {
        let held = self.held.iter();
        held.filter_map(|(id, held)| Some((*id, held.whole()?)))
    }

    /// Holds `block`, whose name is `id`.
    pub(super) fn insert(&mut self, id: BlockId, block: Block) {
        let round = block.header().round();
        let _named = self.rounds.insert((round, id));
        let _whole = self.whole.insert((round, id));
        let _none = self.held.insert(id, Held::Whole(block));
    }

    /// Lets go of the block `id`, if it is here.
    pub(super) fn remove(&mut self, id: BlockId) -> Option<Vertex> {
        let vertex = self.held.remove(&id)?.vertex().clone();
        let named = (vertex.header().round(), id);
        let _here = self.rounds.remove(&named);
        let _whole = self.whole.remove(&named);
        Some(vertex)
    }

    /// Lets go of the signatures and the commands of the blocks of the
    /// rounds before `from`, but for the block `own`: those it had whole.
    pub(super) fn bare(&mut self, from: Round, own: BlockId) -> BTreeSet<BlockId> {
        let mut bared = BTreeSet::new();
        let mut kept = None;
        while let Some(first) = self.whole.first().filter(|(round, _)| *round < from) {
            let (round, id) = *first;
            let _old = self.whole.remove(&(round, id));
            if id == own {
                kept = Some((round, id));
            } else if let Some(held) = self.held.get_mut(&id) {
                *held = Held::Bare(held.vertex().clone());
                let _new = bared.insert(id);
            }
        }
        self.whole.extend(kept);
        bared
    }
}

impl Shelf for Blocks {
    fn laden(&self, block: BlockId) -> bool {
        self.vertex(block)
            .is_some_and(|vertex| vertex.header().payload() != Payload::Empty)
    }

    fn made_at(&self, block: BlockId) -> Option<Time> {
        let vertex = self.vertex(block)?;
        Some(vertex.header().proposed_at())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, VecDeque};

    use oleaph_consensus::NodeId;

    use super::Blocks;
    use crate::dag::ledger::Shelf as _;
    use crate::dag::{
        Applied, Attested, Batch, Block, BlockHeader, BlockId, Claims, Command, Origin, Round,
    };
    use crate::fixture::{DOMAIN, key};
    use crate::view::{Epoch, Time};

    /// The first member's block of `round`, with a command.
    fn block(round: u64) -> (BlockId, Block) {
        let batch = Batch::fill(&mut VecDeque::from([Command::new(vec![1; 9]).unwrap()]));
        let origin = Origin::new(
            NodeId::new(1),
            Epoch::FIRST,
            Round::new(round),
            Time::new(round),
        );
        let said = Attested::new(Applied::NONE, Applied::NONE);
        let header = BlockHeader::new(
            origin,
            &BTreeSet::new(),
            Claims::NONE,
            batch.payload(),
            said,
        );
        let block = Block::sign(&key(1), DOMAIN, header, BTreeSet::new()).carrying(batch);
        (header.id(), block)
    }

    #[test]
    fn old_blocks_are_bared_once_and_read_as_before() {
        let made: Vec<(BlockId, Block)> = (1..=5).map(block).collect();
        let mut blocks = Blocks::default();
        for (id, block) in &made {
            blocks.insert(*id, block.clone());
        }
        let ids: Vec<BlockId> = made.iter().map(|(id, _)| *id).collect();
        let whole = |held: &Blocks| -> Vec<bool> {
            ids.iter().map(|id| held.whole(*id).is_some()).collect()
        };
        // Its own last stays whole however old it is, until it is not
        // its last.
        let bared = blocks.bare(Round::new(4), ids[1]);
        assert_eq!(bared, BTreeSet::from([ids[0], ids[2]]));
        assert_eq!(whole(&blocks), [false, true, false, true, true]);
        assert_eq!(blocks.wholes().count(), 3);
        assert!(blocks.bare(Round::new(4), ids[1]).is_empty(), "once");
        let own = blocks.bare(Round::new(4), ids[4]);
        assert_eq!(own, BTreeSet::from([ids[1]]));
        assert_eq!(blocks.iter().count(), 5);
        for (id, block) in &made {
            assert!(blocks.contains(*id) && blocks.laden(*id));
            assert_eq!(blocks.vertex(*id), Some(block.vertex()));
            assert_eq!(blocks.made_at(*id), Some(block.header().proposed_at()));
            let of: Vec<_> = blocks.of(block.header().round()).collect();
            assert_eq!(of, [(*id, block.vertex())], "whole or not");
        }
        // One that is let go is not bared after.
        assert_eq!(blocks.remove(ids[3]).as_ref(), Some(made[3].1.vertex()));
        assert_eq!(blocks.remove(ids[3]), None);
        assert_eq!(blocks.bare(Round::new(6), ids[4]), BTreeSet::new());
        assert!(!blocks.contains(ids[3]) && !blocks.laden(ids[3]));
        assert_eq!(blocks.made_at(ids[3]), None);
        assert_eq!(blocks.of(Round::new(4)).count(), 0);
    }
}
