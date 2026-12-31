//! The sections of batches that came before the blocks that carry them.

use std::collections::{BTreeMap, VecDeque};

use oleaph_consensus::NodeId;

use crate::vertex::{Batch, Block, Lean, Section};

/// The sections each of the others sent of the blocks it is yet to show
/// ([`Message::Section`](super::Message::Section)).
///
/// They come on nobody's word but their sender's, so a member keeps no more
/// of each sender's than two blocks carry: the earliest go first. A block
/// whose sections are gone is asked for whole.
#[derive(Debug, Default)]
pub(in crate::dag) struct Stash(BTreeMap<NodeId, VecDeque<Section>>);

impl Stash {
    /// How many bytes of one sender's sections a member keeps.
    const LIMIT: usize = Batch::LIMIT.saturating_mul(2);

    /// Keeps `section`, which `from` sent, if that is one of `members`.
    pub(in crate::dag) fn keep(&mut self, members: &[NodeId], from: NodeId, section: Section) {
        if !members.contains(&from) {
            return;
        }
        let kept = self.0.entry(from).or_default();
        kept.push_back(section);
        let mut bytes: usize = kept.iter().map(Section::size).sum();
        while bytes > Self::LIMIT
            && let Some(first) = kept.pop_front()
        {
            bytes = bytes.saturating_sub(first.size());
        }
    }

    /// The whole block that `from` showed as `lean`, with the sections it
    /// sent before, which are kept no longer: none, if one of them is not
    /// here.
    pub(in crate::dag) fn whole(&mut self, from: NodeId, lean: Lean) -> Option<Block> {
        let kept = self.0.entry(from).or_default();
        let block = lean.whole(|name| kept.iter().find(|held| held.name() == name).cloned())?;
        let used = block.batch().sections();
        kept.retain(|held| !used.contains(held));
        Some(block)
    }

    /// Keeps the sections of none but `members`.
    pub(in crate::dag) fn only(&mut self, members: &[NodeId]) {
        self.0.retain(|from, _| members.contains(from));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::Stash;
    use crate::dag::{
        Applied, Attested, Batch, Block, BlockHeader, Claims, Command, Origin, Round,
    };
    use crate::fixture::{DOMAIN, committee, key};
    use crate::vertex::{Lean, Section};
    use crate::view::{Epoch, Time};

    const ONE: NodeId = NodeId::new(1);
    const TWO: NodeId = NodeId::new(2);

    /// A section of one command of `len` bytes, each `tag`.
    fn section(tag: u8, len: usize) -> Section {
        let command = Command::new(vec![tag; len]).unwrap();
        Batch::fill(&mut [command].into()).sections()[0].clone()
    }

    /// The block of member 1 that carries `sections`.
    fn block(sections: &[&Section]) -> Block {
        let commands = sections.iter().flat_map(|section| section.commands());
        let batch = Batch::fill(&mut commands.cloned().collect());
        let origin = Origin::new(ONE, Epoch::FIRST, Round::new(1), Time::ZERO);
        let header = BlockHeader::new(
            origin,
            &BTreeSet::new(),
            Claims::new([]),
            batch.payload(),
            Attested::new(Applied::NONE, Applied::NONE),
        );
        Block::sign(&key(1), DOMAIN, header, BTreeSet::new()).carrying(batch)
    }

    fn names(kept: &Stash, from: NodeId) -> Vec<Digest> {
        kept.0[&from].iter().map(Section::name).collect()
    }

    #[test]
    fn a_block_is_whole_with_the_sections_its_author_sent_before() {
        let mut stash = Stash::default();
        let sections = [1, 2, 3].map(|tag| section(tag, 64 * 1024));
        for each in &sections {
            stash.keep(&[ONE, TWO], ONE, each.clone());
        }
        let whole = block(&[&sections[0], &sections[1]]);
        assert_eq!(whole.batch().sections().len(), 2);
        let lean = Lean::of(&whole);
        assert_eq!(lean.vertex(), whole.vertex());
        assert_eq!(lean.header(), whole.header());
        assert_eq!(lean.check(&committee(), DOMAIN), Ok(()));
        assert_eq!(stash.whole(TWO, lean.clone()), None, "another sent them");
        assert_eq!(stash.whole(ONE, lean.clone()).as_ref(), Some(&whole));
        assert_eq!(names(&stash, ONE), [sections[2].name()], "those it used go");
        assert_eq!(stash.whole(ONE, lean), None);
        // One that lacks some of them uses up none.
        let more = Lean::of(&block(&[&sections[2], &sections[0]]));
        assert_eq!(stash.whole(ONE, more), None);
        assert_eq!(names(&stash, ONE).len(), 1);
    }

    #[test]
    fn no_block_is_whole_with_more_than_a_block_carries() {
        let mut stash = Stash::default();
        let long = section(1, Command::LIMIT);
        let whole = block(&[&long; 16]);
        stash.keep(&[ONE], ONE, long.clone());
        assert_eq!(stash.whole(ONE, Lean::of(&whole)), Some(whole));
        let over = block(&[]).carrying(Batch::over(vec![long.clone(); 17]));
        stash.keep(&[ONE], ONE, long);
        assert_eq!(stash.whole(ONE, Lean::of(&over)), None);
    }

    #[test]
    fn the_earliest_sections_beyond_two_blocks_go() {
        let mut stash = Stash::default();
        let sections: Vec<Section> = (0..33).map(|tag| section(tag, Command::LIMIT)).collect();
        for each in &sections[..32] {
            stash.keep(&[ONE], ONE, each.clone());
        }
        assert_eq!(names(&stash, ONE).len(), 32, "two blocks' worth");
        stash.keep(&[ONE], ONE, sections[32].clone());
        let last: Vec<Digest> = sections[1..].iter().map(Section::name).collect();
        assert_eq!(names(&stash, ONE), last);
    }

    #[test]
    fn only_members_sections_are_kept() {
        let mut stash = Stash::default();
        stash.keep(&[ONE], TWO, section(1, 9));
        assert!(stash.0.is_empty());
        stash.keep(&[ONE, TWO], ONE, section(1, 9));
        stash.keep(&[ONE, TWO], TWO, section(2, 9));
        stash.only(&[TWO]);
        assert_eq!(names(&stash, TWO), [section(2, 9).name()]);
        assert_eq!(stash.0.len(), 1);
    }
}
