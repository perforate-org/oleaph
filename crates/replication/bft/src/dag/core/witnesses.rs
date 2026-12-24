//! Who said it has applied which ledger, among the blocks a member
//! holds: what makes the [`Certificate`](crate::dag::Certificate) of
//! the highest ledger that enough members say they applied.

use std::collections::{BTreeMap, BTreeSet};

use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::merkle::Digest;

use crate::checkpoint::Height;
use crate::dag::{Applied, BlockHeader, BlockId, Certificate, Weight};

/// Who said it has applied which ledger, among the blocks a member
/// holds: what it needs to make the certificates of the highest ledger
/// that more than `f` members say they applied, and of the highest that a
/// quorum does.
#[derive(Debug, Clone)]
pub(super) struct Witnesses {
    /// For each ledger above the last a quorum certified, the first block
    /// of each author that says so.
    said: BTreeMap<(Height, [u8; 32]), BTreeMap<NodeId, BlockId>>,
    /// The heights of the last ledgers given out as certified: by more
    /// than `f` members, and by a quorum, which is no later.
    vouched: Height,
    settled: Height,
    tolerance: Tolerance,
}

impl Witnesses {
    /// No block seen yet, in a committee of whose members as many may be
    /// faulty as `tolerance` says.
    pub(super) const fn new(tolerance: Tolerance) -> Self {
        Self {
            said: BTreeMap::new(),
            vouched: Height::ZERO,
            settled: Height::ZERO,
            tolerance,
        }
    }

    /// Notes what the block `id` of `header` says its author applied.
    pub(super) fn note(&mut self, id: BlockId, header: &BlockHeader) {
        for applied in header.attested() {
            if applied.height() > self.settled {
                let _first = self
                    .said
                    .entry((applied.height(), *applied.root().as_bytes()))
                    .or_default()
                    .entry(header.author())
                    .or_insert(id);
            }
        }
    }

    /// Forgets what `blocks` say, which their holder lets go: a
    /// certificate is made of blocks it holds. A later block of the
    /// author says what it has applied by then.
    pub(super) fn forget(&mut self, blocks: &BTreeSet<BlockId>) {
        if blocks.is_empty() {
            return;
        }
        for authors in self.said.values_mut() {
            authors.retain(|_, id| !blocks.contains(id));
        }
        self.said.retain(|_, authors| !authors.is_empty());
    }

    /// The highest ledger above the last given out that as many members
    /// as `weight` asks for say they applied, with their blocks: once, and
    /// no lower one after it.
    pub(super) fn ripe(&mut self, weight: Weight) -> Option<(Applied, Vec<BlockId>)> {
        let need = weight.of(self.tolerance);
        let (height, root, blocks) = self
            .said
            .iter()
            .rfind(|(_, authors)| authors.len() >= need)
            .map(|((height, root), authors)| {
                (*height, *root, authors.values().copied().collect())
            })?;
        match weight {
            // A quorum has yet to say so, of this one or an earlier.
            Weight::OneHonest if height <= self.vouched => return None,
            Weight::OneHonest => self.vouched = height,
            Weight::Quorum => {
                self.settled = height;
                // What is said of the ledgers above it stays.
                self.said = height
                    .next()
                    .map_or_else(BTreeMap::new, |next| self.said.split_off(&(next, [0; 32])));
            }
        }
        Some((Applied::new(height, Digest::new(root)), blocks))
    }
}

/// The committee's word for the ledgers its members applied last: of the
/// highest that more than `f` of them say, and of the highest that a quorum
/// does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words {
    vouched: Option<Certificate>,
    settled: Option<Certificate>,
}

impl Words {
    /// Those of `vouched`, more than `f` members, and of `settled`, a
    /// quorum, where there are such.
    #[must_use]
    pub const fn new(vouched: Option<Certificate>, settled: Option<Certificate>) -> Self {
        Self { vouched, settled }
    }

    /// The one of as many members as `weight` asks for.
    #[must_use]
    pub const fn of(&self, weight: Weight) -> Option<&Certificate> {
        match weight {
            Weight::OneHonest => self.vouched.as_ref(),
            Weight::Quorum => self.settled.as_ref(),
        }
    }

    /// Goes by those of `later`, where it has any.
    pub(crate) fn learn(&mut self, later: &Self) {
        if let Some(vouched) = &later.vouched {
            self.vouched = Some(vouched.clone());
        }
        if let Some(settled) = &later.settled {
            self.settled = Some(settled.clone());
        }
    }

    /// The ledgers they are of.
    pub(crate) fn applied(&self) -> [Option<Applied>; 2] {
        [&self.vouched, &self.settled].map(|word| word.as_ref().map(Certificate::applied))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_consensus::NodeId;
    use oleaph_crypto::merkle::Digest;

    use super::{Certificate, Witnesses, Words};
    use crate::checkpoint::Height;
    use crate::dag::{
        Applied, Attested, Block, BlockHeader, Claims, Origin, Payload, Round, Weight,
    };
    use crate::fixture::{DOMAIN, committee, key};
    use crate::view::{Epoch, Time};

    fn applied(height: u64) -> Applied {
        Applied::new(Height::new(height), Digest::new([7; 32]))
    }

    /// A block of `author`, made at `at`, that says it applied `latest`
    /// last and `pinned` with the others.
    fn block(author: u64, at: u64, latest: Applied, pinned: Applied) -> Block {
        let refs = BTreeSet::new();
        let header = BlockHeader::new(
            Origin::new(
                NodeId::new(author),
                Epoch::FIRST,
                Round::new(3),
                Time::new(at),
            ),
            &refs,
            Claims::NONE,
            Payload::Empty,
            Attested::new(latest, pinned),
        );
        Block::sign(&key(author), DOMAIN, header, refs)
    }

    #[test]
    fn the_highest_ledger_that_two_members_say_is_given_out_once() {
        let mut witnesses = Witnesses::new(committee().tolerance());
        let note = |tally: &mut Witnesses, block: &Block| {
            let id = block.header().id();
            tally.note(id, block.header());
            id
        };
        let one = note(&mut witnesses, &block(1, 1, applied(9), applied(8)));
        assert_eq!(witnesses.ripe(Weight::OneHonest), None, "one member's word");
        let again = block(1, 2, applied(9), applied(8));
        let _twice = note(&mut witnesses, &again);
        assert_eq!(
            witnesses.ripe(Weight::OneHonest),
            None,
            "the same member's again"
        );
        let two = note(&mut witnesses, &block(2, 3, applied(10), applied(9)));
        assert_eq!(
            witnesses.ripe(Weight::OneHonest),
            Some((applied(9), vec![one, two]))
        );
        assert_eq!(witnesses.ripe(Weight::OneHonest), None, "once");
        // Nothing at or below it after: what members say of 8 and 9 now
        // is not noted. What was said of 10 before counts.
        let _late = note(&mut witnesses, &block(3, 4, applied(9), applied(8)));
        let _later = note(&mut witnesses, &block(4, 5, applied(9), applied(8)));
        assert_eq!(witnesses.ripe(Weight::OneHonest), None, "certified already");
        let three = note(&mut witnesses, &block(3, 6, applied(10), applied(9)));
        assert_eq!(
            witnesses.ripe(Weight::OneHonest),
            Some((applied(10), vec![two, three]))
        );
        // Of two ledgers with enough, the higher: the lower is passed.
        let low = [
            block(1, 7, applied(11), applied(11)),
            block(2, 7, applied(11), applied(11)),
        ];
        let high = [
            block(3, 6, applied(12), applied(11)),
            block(4, 6, applied(12), applied(11)),
        ];
        for block in &low {
            let _id = note(&mut witnesses, block);
        }
        let ids: Vec<_> = high
            .iter()
            .map(|block| note(&mut witnesses, block))
            .collect();
        assert_eq!(witnesses.ripe(Weight::OneHonest), Some((applied(12), ids)));
        assert_eq!(witnesses.ripe(Weight::OneHonest), None);
        // Another root at a height is another ledger.
        let other = Applied::new(Height::new(13), Digest::new([8; 32]));
        let _one = note(&mut witnesses, &block(1, 7, applied(13), applied(12)));
        let _two = note(&mut witnesses, &block(2, 7, other, applied(12)));
        assert_eq!(witnesses.ripe(Weight::OneHonest), None);
    }

    #[test]
    fn a_quorum_s_word_comes_apart_from_that_of_one_honest_member() {
        let mut witnesses = Witnesses::new(committee().tolerance());
        let note = |tally: &mut Witnesses, block: &Block| {
            let id = block.header().id();
            tally.note(id, block.header());
            id
        };
        let one = note(&mut witnesses, &block(1, 1, applied(9), applied(9)));
        let two = note(&mut witnesses, &block(2, 1, applied(9), applied(9)));
        assert_eq!(witnesses.ripe(Weight::Quorum), None, "two of four");
        let first = Some((applied(9), vec![one, two]));
        assert_eq!(witnesses.ripe(Weight::OneHonest), first);
        // Two go on, and the third says so of the ledger they left.
        let up =
            [1, 2].map(|author| note(&mut witnesses, &block(author, 2, applied(10), applied(9))));
        let three = note(&mut witnesses, &block(3, 2, applied(9), applied(9)));
        let second = Some((applied(10), up.to_vec()));
        assert_eq!(witnesses.ripe(Weight::OneHonest), second);
        assert_eq!(witnesses.ripe(Weight::OneHonest), None, "once");
        let quorum = Some((applied(9), vec![one, two, three]));
        assert_eq!(witnesses.ripe(Weight::Quorum), quorum, "an earlier one");
        assert_eq!(witnesses.ripe(Weight::Quorum), None, "once");
        assert_eq!(witnesses.ripe(Weight::OneHonest), None, "nothing new");
        let last = note(&mut witnesses, &block(4, 3, applied(10), applied(9)));
        let higher = Some((applied(10), vec![up[0], up[1], last]));
        assert_eq!(witnesses.ripe(Weight::Quorum), higher, "what stayed counts");
    }

    #[test]
    fn the_committees_words_are_told_apart_by_the_ledgers_they_are_of() {
        let word = |height| Certificate::of(applied(height), []);
        let mut words = Words::new(Some(word(10)), Some(word(9)));
        assert_eq!(words.applied(), [Some(applied(10)), Some(applied(9))]);
        // Of the one it learns nothing of, it keeps the last.
        words.learn(&Words::new(None, Some(word(10))));
        assert_eq!(words.applied(), [Some(applied(10)); 2]);
        assert_eq!(Words::default().applied(), [None; 2]);
    }

    #[test]
    fn what_a_block_let_go_says_counts_no_more() {
        let mut witnesses = Witnesses::new(committee().tolerance());
        let note = |tally: &mut Witnesses, block: &Block| {
            let id = block.header().id();
            tally.note(id, block.header());
            id
        };
        let old = note(&mut witnesses, &block(1, 1, applied(9), applied(8)));
        witnesses.forget(&BTreeSet::from([old]));
        let two = note(&mut witnesses, &block(2, 3, applied(9), applied(8)));
        // What the others say stays, as one more is let go.
        let three = note(&mut witnesses, &block(3, 3, applied(10), applied(10)));
        witnesses.forget(&BTreeSet::from([three]));
        assert_eq!(
            witnesses.ripe(Weight::OneHonest),
            None,
            "one member's word is left"
        );
        // Its author says so again with a block its holder keeps.
        let again = note(&mut witnesses, &block(1, 4, applied(9), applied(8)));
        witnesses.forget(&BTreeSet::new());
        assert_eq!(
            witnesses.ripe(Weight::OneHonest),
            Some((applied(9), vec![again, two]))
        );
    }
}
