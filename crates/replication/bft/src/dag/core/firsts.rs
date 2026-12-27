//! The blocks a member took in, by their round and author.
//!
//! A member holds the blocks of all rounds since the last state it saved,
//! thousands under a load, and looks here at every step: each question is
//! answered without a walk over all of them.

use std::collections::BTreeMap;

use oleaph_consensus::NodeId;

use crate::dag::{BlockId, Cited, Round};

/// Of the blocks an author made in one round, the one taken in first: the
/// one the member refers to.
#[derive(Debug, Clone, Default)]
pub(super) struct Firsts {
    blocks: BTreeMap<(Round, NodeId), BlockId>,
    /// The last round of each author's of those.
    last: BTreeMap<NodeId, Round>,
}

impl Firsts {
    /// Notes the block `id` of `author` in `round`, unless one of them
    /// came before it.
    pub(super) fn note(&mut self, round: Round, author: NodeId, id: BlockId) {
        let _first = self.blocks.entry((round, author)).or_insert(id);
        let last = self.last.entry(author).or_insert(round);
        *last = (*last).max(round);
    }

    /// Whether it holds a block `author` made in `round`.
    pub(super) fn holds(&self, round: Round, author: NodeId) -> bool {
        self.blocks.contains_key(&(round, author))
    }

    /// Whether `block` is the first of its author's in its round.
    pub(super) fn is_first(&self, block: Cited) -> bool {
        self.blocks.get(&(block.round(), block.author())) == Some(&block.id())
    }

    /// The last round of the blocks of each author it holds any of.
    pub(super) const fn last(&self) -> &BTreeMap<NodeId, Round> {
        &self.last
    }

    /// The last round it holds a block of.
    pub(super) fn top(&self) -> Option<Round> {
        self.last.values().max().copied()
    }

    /// Those of `members` whose last block it holds is `by` rounds or more
    /// before the last of all, or that it holds none of by then.
    pub(super) fn behind(
        &self,
        by: u64,
        members: impl Iterator<Item = NodeId>,
    ) -> impl Iterator<Item = NodeId> {
        let round = |last: Option<&Round>| last.map_or(0, |round| round.get());
        let newest = round(self.top().as_ref());
        members.filter(move |member| {
            let last = round(self.last.get(member));
            last.saturating_add(by) <= newest
        })
    }

    /// The blocks from `round` on, the earliest first.
    pub(super) fn since(&self, round: Round) -> impl Iterator<Item = BlockId> {
        self.blocks
            .range((round, NodeId::new(0))..)
            .map(|(_, id)| *id)
    }

    /// Lets go of the blocks of the rounds before `floor`.
    pub(super) fn forget(&mut self, floor: Round) {
        self.blocks = self.blocks.split_off(&(floor, NodeId::new(0)));
        self.last.retain(|_, last| *last >= floor);
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::Firsts;
    use crate::dag::{BlockId, Cited, Round};
    use crate::fixture::vouchers;
    use crate::view::Epoch;

    /// A block named after `name`.
    fn block(name: u64) -> BlockId {
        BlockId::genesis(vouchers().domain(), Epoch::FIRST, NodeId::new(name))
    }

    #[test]
    fn the_block_of_an_author_and_a_round_that_came_first_is_its_first() {
        let (author, round) = (NodeId::new(1), Round::new(3));
        let mut firsts = Firsts::default();
        assert!(!firsts.holds(round, author));
        firsts.note(round, author, block(1));
        firsts.note(round, author, block(2));
        assert!(firsts.holds(round, author));
        assert!(firsts.is_first(Cited::new(round, author, block(1))));
        assert!(!firsts.is_first(Cited::new(round, author, block(2))));
        assert!(!firsts.is_first(Cited::new(Round::new(4), author, block(1))));
    }

    #[test]
    fn it_tells_how_far_it_holds_each_authors_until_it_lets_them_go() {
        let (one, two) = (NodeId::new(1), NodeId::new(2));
        let mut firsts = Firsts::default();
        assert_eq!(firsts.top(), None);
        // One that comes late moves no last round back.
        for (round, author) in [(2, two), (4, one), (3, one), (5, one)] {
            firsts.note(Round::new(round), author, block(round));
        }
        let last = [(one, Round::new(5)), (two, Round::new(2))];
        assert_eq!(*firsts.last(), last.into());
        assert_eq!(firsts.top(), Some(Round::new(5)));
        let behind = |by| {
            firsts
                .behind(by, [one, two].into_iter())
                .collect::<Vec<_>>()
        };
        assert_eq!(behind(3), [two]);
        assert_eq!(behind(4), []);
        let since: Vec<BlockId> = firsts.since(Round::new(3)).collect();
        assert_eq!(since, [block(3), block(4), block(5)]);
        firsts.forget(Round::new(2));
        assert_eq!(firsts.last().len(), 2, "none is before it");
        firsts.forget(Round::new(4));
        assert_eq!(*firsts.last(), [(one, Round::new(5))].into());
        assert!(!firsts.holds(Round::new(3), one));
        assert!(firsts.holds(Round::new(4), one));
    }
}
