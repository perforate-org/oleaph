use std::collections::BTreeSet;

use oleaph_codec::Reader;
use oleaph_consensus::NodeId;
use oleaph_crypto::merkle::Digest;

use super::{APART, Draws, LEFT, Taken, Word};
use crate::fixture::{node, sitting};
use crate::hand::Place;
use crate::sitting::Sitting;
use crate::tree::Root;

fn root(name: u8) -> Root {
    Root::decode(&mut Reader::new(&[name; 32])).unwrap()
}

/// What the ledger says of the deals, and the height it is at.
#[derive(Debug, Clone, Default)]
struct Heights {
    draws: Draws,
    at: u64,
}

impl Heights {
    /// Passes one that `sitting` committed, in which each of `words` is said,
    /// and signed.
    fn says_in(&mut self, sitting: &Sitting, words: &[(u64, Word)]) {
        self.at = self.at.saturating_add(1);
        self.draws.sits(sitting);
        for (by, word) in words {
            let word = (node(*by), &word.encode()[..]);
            self.draws.hear(word, sitting, || true);
        }
    }

    fn says(&mut self, by: u64, word: Word) {
        self.says_in(&sitting(), &[(by, word)]);
    }

    /// Passes one that asks for a value.
    fn ask(&mut self) -> Option<Taken> {
        self.says_in(&sitting(), &[]);
        self.draws.take(self.at)
    }

    /// Those that are to deal now.
    fn dealers(&self) -> Vec<u64> {
        let deals = |id: &u64| self.draws.has_dealing(node(*id), self.at, &sitting());
        (1..=4).filter(deals).collect()
    }

    /// Has each of `dealers` deal the batch that is next, each the one it is
    /// named with, and three members hold it.
    fn deal(&mut self, dealers: &[(u64, u8)]) {
        let batch = self.draws.number();
        for (dealer, seed) in dealers {
            self.says(*dealer, Word::Deals(batch, root(*seed)));
            for holder in 1..=3 {
                self.says(holder, Word::Holds(batch, root(*seed)));
            }
        }
    }
}

fn roots(taken: &Taken) -> Vec<Root> {
    taken.batch().roots().collect()
}

#[test]
fn nobody_deals_until_a_height_asks() {
    let mut heights = Heights::default();
    heights.says_in(&sitting(), &[]);
    assert!(!heights.draws.is_dealing());
    assert!(heights.dealers().is_empty());
    assert_eq!(heights.ask(), None, "nothing is dealt yet");
    assert!(heights.draws.is_dealing());
    assert_eq!(heights.dealers(), [1, 2], "one more than may be faulty");
}

#[test]
fn a_height_that_asks_takes_the_next_place_of_deals_a_quorum_holds() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    heights.says(1, Word::Deals(0, root(1)));
    heights.says(2, Word::Deals(0, root(2)));
    let lacks: Vec<_> = heights.draws.unheld(node(4)).collect();
    assert_eq!(lacks, [(node(1), root(1)), (node(2), root(2))]);
    for (holder, of) in [(1, 1), (2, 1), (2, 1), (3, 1), (1, 2), (4, 2), (4, 2)] {
        heights.says(holder, Word::Holds(0, root(of)));
        assert_eq!(heights.clone().ask(), None, "two hold the second");
    }
    assert_eq!(heights.draws.unheld(node(4)).count(), 1);
    heights.says(3, Word::Holds(0, root(2)));
    assert!(!heights.draws.is_dealing());
    heights.says_in(&sitting(), &[]);
    for at in 0..3 {
        let taken = heights.ask().unwrap();
        assert_eq!(taken.place().get(), at);
        assert_eq!(roots(&taken), [root(1), root(2)]);
    }
}

#[test]
fn what_no_member_says_of_this_batch_counts_for_nothing() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    let word = Word::Deals(0, root(1));
    let before = heights.draws.clone();
    for (by, wrong) in [(1, Word::Deals(1, root(1))), (1, Word::Holds(0, root(1)))] {
        heights.says(by, wrong);
        assert_eq!(heights.draws, before);
    }
    for (bytes, is_signed) in [(word.encode(), false), (vec![7; 41], true)] {
        let said = (node(1), &bytes[..]);
        heights.draws.hear(said, &sitting(), || is_signed);
        assert_eq!(heights.draws, before);
    }
    heights.says(1, word);
    let one = heights.draws.clone();
    assert_ne!(one, before);
    // Neither a second deal of one member, nor one that another dealt.
    heights.says(1, Word::Deals(0, root(2)));
    heights.says(2, word);
    assert_eq!(heights.draws, one);
}

#[test]
fn what_says_nothing_new_has_no_look_at_its_signature() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    heights.says(1, Word::Deals(0, root(1)));
    heights.says(2, Word::Deals(0, root(2)));
    heights.says(3, Word::Holds(0, root(1)));
    let old = [
        (1, Word::Deals(0, root(3))),
        (3, Word::Deals(0, root(1))),
        (3, Word::Deals(1, root(3))),
        (3, Word::Holds(0, root(1))),
        (3, Word::Holds(0, root(3))),
        (4, Word::Holds(1, root(1))),
    ];
    for (by, word) in old {
        let said = (node(by), &word.encode()[..]);
        heights.draws.hear(said, &sitting(), || {
            panic!("looks at what {by} says: {word:?}")
        });
    }
}

#[test]
fn a_deal_is_taken_when_another_says_that_it_is_its_own() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    heights.says(1, Word::Deals(0, root(1)));
    let taken = |name, by| heights.draws.is_taken(root(name), node(by));
    assert!(taken(1, 2));
    assert!(!taken(1, 1), "its own");
    assert!(!taken(2, 2), "another");
}

#[test]
fn those_that_come_after_deal_once_the_first_do_not() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    let since = heights.at;
    let mut met = vec![(0, heights.dealers())];
    for _ in 0..=2 * APART {
        heights.says_in(&sitting(), &[]);
        let dealers = heights.dealers();
        if met.last().unwrap().1 != dealers {
            met.push((heights.at.saturating_sub(since), dealers));
        }
    }
    let expected = [
        (0, vec![1, 2]),
        (APART, vec![1, 2, 3]),
        (2 * APART, vec![1, 2, 3, 4]),
    ];
    assert_eq!(met, expected);
    // Whoever dealt does not again, and another batch is of others first.
    heights.deal(&[(3, 3)]);
    assert_eq!(heights.dealers(), [1, 2, 4]);
    heights.deal(&[(4, 4)]);
    assert_eq!(roots(&heights.ask().unwrap()), [root(3), root(4)]);
    for _ in 1..Place::COUNT {
        let _taken = heights.ask().unwrap();
    }
    assert_eq!(heights.ask(), None);
    assert_eq!(heights.dealers(), [1, 2, 3, 4], "long since it is needed");
}

#[test]
fn the_next_batch_is_dealt_before_the_last_place_is_taken() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    heights.deal(&[(1, 1), (2, 2)]);
    for _ in 0..Place::COUNT - LEFT - 1 {
        let _taken = heights.ask().unwrap();
        assert!(!heights.draws.is_dealing());
    }
    let _taken = heights.ask().unwrap();
    assert!(heights.draws.is_dealing());
    assert_eq!(heights.dealers(), [2, 3], "others first");
    heights.deal(&[(2, 3), (3, 4)]);
    assert_eq!(heights.draws.roots(), [1, 2, 3, 4].map(root).into());
    for at in Place::COUNT - LEFT..Place::COUNT {
        assert!(!heights.draws.is_dealing());
        let taken = heights.ask().unwrap();
        assert_eq!(
            (taken.place().get(), roots(&taken)),
            (at, vec![root(1), root(2)])
        );
    }
    let taken = heights.ask().unwrap();
    assert_eq!(
        (taken.place().get(), roots(&taken)),
        (0, vec![root(3), root(4)])
    );
    assert_eq!(heights.draws.roots(), BTreeSet::from([root(3), root(4)]));
}

#[test]
fn a_place_is_ahead_until_a_height_takes_it() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    let place = |at| Place::new(at).unwrap();
    heights.says(1, Word::Deals(0, root(1)));
    assert!(heights.draws.is_ahead(root(1), place(0)));
    assert!(!heights.draws.is_ahead(root(2), place(0)));
    for holder in 1..=3 {
        heights.says(holder, Word::Holds(0, root(1)));
    }
    heights.deal(&[(2, 2)]);
    assert!(heights.draws.is_ahead(root(1), place(0)));
    assert!(!heights.draws.is_ahead(root(3), place(0)));
    let _taken = heights.ask().unwrap();
    assert!(!heights.draws.is_ahead(root(1), place(0)));
    assert!(heights.draws.is_ahead(root(1), place(1)));
}

#[test]
fn nothing_dealt_counts_once_another_committee_decides() {
    let mut heights = Heights::default();
    let _first = heights.ask();
    heights.deal(&[(1, 1), (2, 2)]);
    assert!(heights.clone().ask().is_some());
    let members: Vec<NodeId> = (1..=4).map(node).collect();
    let later = Sitting::new(Digest::new([9; 32]), members, sitting().tolerance());
    heights.says_in(&later, &[]);
    assert_eq!(heights.draws.take(99), None);
    assert!(heights.draws.roots().is_empty());
    assert!(heights.draws.is_dealing());
}

#[test]
fn it_reads_as_it_was_written() {
    let mut heights = Heights::default();
    let mut all = vec![heights.draws.clone()];
    let _first = heights.ask();
    all.push(heights.draws.clone());
    heights.deal(&[(1, 1)]);
    all.push(heights.draws.clone());
    heights.deal(&[(2, 2)]);
    let _taken = heights.ask();
    all.push(heights.draws.clone());
    for draws in all {
        let mut bytes = Vec::new();
        draws.encode(&mut bytes).unwrap();
        let mut reader = Reader::new(&bytes);
        assert_eq!(Draws::decode(&mut reader), Ok(draws));
        reader.finish().unwrap();
        let mut short = Reader::new(&bytes[..bytes.len() - 1]);
        assert!(Draws::decode(&mut short).is_err());
    }
    let mut unknown = Reader::new(&[2]);
    assert!(Draws::decode(&mut unknown).is_err());
}
