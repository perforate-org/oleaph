//! A member's own blocks whose commands wait to commit.
//!
//! A leader block takes in no block under its floor, and none that
//! commits later has a lower one. So a block of the member's that the
//! committed leader blocks have passed without taking it in never
//! commits: the member stood still for longer than a floor is deep,
//! and the others made their rounds without its blocks. Whoever gave it
//! the commands waits for them all the same, so it puts them in a block
//! to come (as Narwhal's validators do with the transactions of a block
//! they let go: Danezis et al., 2022, section 3.3). No command
//! commits twice for that: the block it was in is under the floor for
//! every member.

use std::collections::BTreeMap;

use crate::dag::{BlockId, Depth, Round};

/// The blocks of one member that carry commands and are not committed,
/// by their rounds: it makes one a round.
#[derive(Debug, Default)]
pub(super) struct Laden {
    blocks: BTreeMap<Round, BlockId>,
}

impl Laden {
    /// Notes the member's block `id` of `round`, which carries commands.
    pub(super) fn note(&mut self, round: Round, id: BlockId) {
        let _new = self.blocks.insert(round, id);
    }

    /// Notes that a leader block took in the member's block of `round`.
    pub(super) fn settled(&mut self, round: Round) {
        let _held = self.blocks.remove(&round);
    }

    /// Lets go of the blocks that lie under the floor, `depth` deep, of
    /// a committed leader block of round `led`: those, the latest first.
    pub(super) fn sunk(&mut self, depth: Depth, led: Round) -> impl Iterator<Item = BlockId> {
        let above = self
            .blocks
            .keys()
            .copied()
            .find(|round| depth.reaches(led, *round));
        let kept = above.map_or_else(BTreeMap::new, |round| self.blocks.split_off(&round));
        let sunk = std::mem::replace(&mut self.blocks, kept);
        sunk.into_values().rev()
    }
}

#[cfg(test)]
mod tests {
    use super::Laden;
    use crate::dag::{BlockId, Depth, Round};

    #[test]
    fn a_block_sinks_once_when_the_leaders_pass_it_without_taking_it_in() {
        let id = |round: u8| BlockId::new([round; 32]);
        let mut laden = Laden::default();
        for round in 1..=5 {
            laden.note(Round::new(u64::from(round)), id(round));
        }
        laden.settled(Round::new(2));
        let depth = Depth::new(3);
        let sunk =
            |of: &mut Laden, led| -> Vec<BlockId> { of.sunk(depth, Round::new(led)).collect() };
        assert_eq!(sunk(&mut laden, 3), [], "round 1 is above the floor");
        assert_eq!(sunk(&mut laden, 6), [id(3), id(1)], "the latest first");
        assert_eq!(sunk(&mut laden, 6), [], "once");
        assert_eq!(sunk(&mut laden, 9), [id(5), id(4)]);
    }
}
