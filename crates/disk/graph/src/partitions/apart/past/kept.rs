//! What was done to a graph, as a [`Past`](super::Past) keeps it: in few
//! bytes each, as a shard that adds many edges at once keeps hundreds of
//! thousands of them.

use std::ops::{Bound, RangeInclusive};

use oleaph_codec::Reader;
use oleaph_cow::{CowMap, HEAD, Id, Lent, Pack, Parts, Sharing, Weigh, Weight};

use super::Done;
use crate::id::GlobalVertexId;

/// How many turns a [`Block`] holds, as a power of two: a page of them.
const BLOCK: u32 = 8;

/// The place in the order of all things done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Turn(u64);

impl Turn {
    const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The block it is in, and its place there.
    fn at(self) -> (Block, usize) {
        let block = self.0 >> BLOCK;
        let within = self.0.saturating_sub(block << BLOCK);
        (Block(block), usize::try_from(within).unwrap_or(usize::MAX))
    }
}

/// Turns that are kept together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block(u64);

impl Id for Block {
    fn key(&self) -> impl AsRef<[u8]> {
        self.0.to_be_bytes()
    }

    fn of(key: &[u8]) -> Option<Self> {
        Some(Self(u64::from_be_bytes(key.try_into().ok()?)))
    }
}

/// The version a thing was done at, and the vertex it was done at.
pub(super) type When = (u64, GlobalVertexId);

/// Things done, each with its version and its vertex: they come in order, and
/// the oldest go first.
///
/// A clone costs the same however many it holds.
#[derive(Debug, Clone, Default)]
pub(super) struct Kept {
    /// What was done, by its vertex and then its turn.
    done: CowMap<Packed>,
    /// When it was, by its turn.
    order: Sharing<Block, Vec<When>>,
    /// The turn of the oldest it holds, or the next.
    first: Turn,
    /// The turn of the next thing done.
    next: Turn,
}

/// A thing done, as it is kept: the version, and what was done.
#[derive(Debug, Clone, Default)]
struct Packed {
    version: [u8; HEAD],
    done: Vec<u8>,
}

impl Weigh for Packed {
    fn weight(&self, _key: &[u8]) -> Weight {
        Weight::new(1, 0)
    }
}

impl Pack for Packed {
    fn pack(&self) -> Option<Parts<'_>> {
        Some((self.version, &self.done))
    }

    fn unpack((version, done): Parts<'_>) -> Self {
        let done = done.to_vec();
        Self { version, done }
    }

    fn weight_of(_parts: Parts<'_>, _key: &[u8]) -> Weight {
        Weight::new(1, 0)
    }
}

/// The version and what was done, as `lent` keeps them.
fn told(lent: Lent<'_, Packed>) -> Option<(u64, Done)> {
    let (version, done) = match lent {
        Lent::Packed(parts) => parts,
        Lent::Apart(packed) => packed.pack()?,
    };
    let done = Done::decode(&mut Reader::new(done)).ok()?;
    Some((u64::from_le_bytes(version), done))
}

/// Where a thing done is kept: with the others of its vertex, by its turn.
fn place(vertex: GlobalVertexId, turn: Turn) -> [u8; 16] {
    let bits = u128::from(vertex.to_bits()) << u64::BITS;
    bits.saturating_add(u128::from(turn.0)).to_be_bytes()
}

impl Kept {
    /// Keeps that `done` was done at `vertex` by `version`, the newest.
    pub(super) fn push(&mut self, version: u64, vertex: GlobalVertexId, done: &Done) {
        let turn = self.next;
        self.next = turn.next();
        self.done.update(&place(vertex, turn), |packed| {
            packed.version = version.to_le_bytes();
            done.encode(&mut packed.done);
        });
        let (block, _) = turn.at();
        let keep = |held: &mut Vec<When>| held.push((version, vertex));
        let _kept = self.order.update(&block, keep);
    }

    /// When the thing of `turn` was done, if it holds it.
    fn when(&self, turn: Turn) -> Option<When> {
        let (block, within) = turn.at();
        self.order.get(&block)?.get(within).copied()
    }

    /// The version of the newest.
    pub(super) fn newest(&self) -> Option<u64> {
        self.beyond(0)
    }

    /// The version of the newest but `most`.
    pub(super) fn beyond(&self, most: u64) -> Option<u64> {
        let turn = self.next.0.checked_sub(1)?.checked_sub(most)?;
        let held = (turn >= self.first.0).then_some(Turn(turn))?;
        self.when(held).map(|(version, _)| version)
    }

    /// Lets go of those done up to the version `horizon`.
    pub(super) fn forget(&mut self, horizon: u64) {
        while let Some((version, vertex)) = self.when(self.first) {
            if version > horizon {
                break;
            }
            let (block, _) = self.first.at();
            let _done = self.done.remove(&place(vertex, self.first));
            self.first = self.first.next();
            if self.first == self.next || self.first.at().0 != block {
                self.leave(block);
            }
        }
    }

    /// Lets go of `block`, of which it holds nothing any more.
    fn leave(&mut self, block: Block) {
        let _gone = self.order.remove(&block);
        if self.first == self.next {
            // The next thing done is the first of a block, as its place says.
            let after = block.0.saturating_add(1) << BLOCK;
            (self.first, self.next) = (Turn(after), Turn(after));
        }
    }

    /// When each was done, and its turn, the newest first.
    pub(super) fn latest(&self) -> impl Iterator<Item = (Turn, When)> {
        let turns = (self.first.0..self.next.0).rev().map(Turn);
        turns.map_while(|turn| Some((turn, self.when(turn)?)))
    }

    /// All of it, the oldest first.
    pub(super) fn all(&self) -> impl Iterator<Item = (When, Done)> {
        let turns = (self.first.0..self.next.0).map(Turn);
        turns.filter_map(|turn| {
            let when = self.when(turn)?;
            Some((when, self.done(when.1, turn)?))
        })
    }

    /// What was done at `vertex` at `turn`.
    pub(super) fn done(&self, vertex: GlobalVertexId, turn: Turn) -> Option<Done> {
        told(self.done.get(&place(vertex, turn))?).map(|(_, done)| done)
    }

    /// What was done at `vertex`, the oldest first, each with its version.
    pub(super) fn at(&self, vertex: GlobalVertexId) -> impl Iterator<Item = (u64, Done)> {
        let ends: RangeInclusive<_> = place(vertex, Turn(0))..=place(vertex, Turn(u64::MAX));
        let (first, last) = (Bound::Included(ends.start()), Bound::Included(ends.end()));
        let found = self.done.range(
            first.map(<[u8; 16]>::as_slice),
            last.map(<[u8; 16]>::as_slice),
        );
        found.filter_map(|(_, lent)| told(lent))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::super::done::tests::{done, vertex};
    use super::*;

    proptest! {
        /// It holds what a list of the same things does, as they come, and as
        /// the oldest go.
        #[test]
        fn it_holds_what_a_list_does(
            rounds in proptest::collection::vec(
                (proptest::collection::vec((vertex(), done()), 0..700), 0_u64..4),
                1..4,
            ),
        ) {
            let (mut kept, mut list, mut version) = (Kept::default(), Vec::new(), 0_u64);
            for (things, behind) in rounds {
                for (at, (vertex, done)) in things.into_iter().enumerate() {
                    version = version.saturating_add(u64::from(at.is_multiple_of(3)));
                    kept.push(version, vertex, &done);
                    list.push(((version, vertex), done));
                }
                let horizon = version.saturating_sub(behind.saturating_mul(80));
                let next = kept.next;
                kept.forget(horizon);
                prop_assert!(kept.next >= next, "a turn is given once");
                list.retain(|((by, _), _)| *by > horizon);

                prop_assert_eq!(kept.all().collect::<Vec<_>>(), list.clone());
                let newest = |most: usize| list.iter().rev().nth(most).map(|(when, _)| when.0);
                prop_assert_eq!(kept.newest(), newest(0));
                prop_assert_eq!(kept.beyond(300), newest(300));
                let latest: Vec<_> = kept
                    .latest()
                    .map(|(turn, when)| (when, kept.done(when.1, turn).unwrap()))
                    .collect();
                prop_assert!(latest.iter().eq(list.iter().rev()));
                for vertex in list.iter().map(|((_, vertex), _)| *vertex).take(9) {
                    let there = list.iter().filter(|((_, at), _)| *at == vertex);
                    let there = there.map(|((by, _), done)| (*by, *done));
                    prop_assert!(kept.at(vertex).eq(there));
                }
                prop_assert_eq!(kept.order.len(), blocks(&kept));
            }
        }
    }

    #[test]
    fn a_block_is_found_again_by_its_key() {
        let block = Block(0x0102_0304_0506);
        assert_eq!(Block::of(block.key().as_ref()), Some(block));
        assert_eq!(Block::of(&[0; 7]), None, "too short");
    }

    #[test]
    fn a_thing_done_weighs_as_much_packed_as_apart() {
        let packed = Packed::default();
        let parts = packed.pack().unwrap();
        assert_eq!(packed.weight(b"key"), Weight::new(1, 0));
        assert_eq!(Packed::weight_of(parts, b"key"), Weight::new(1, 0));
    }

    #[test]
    fn a_thing_done_is_unpacked_as_it_was_packed() {
        let packed = Packed {
            version: [7; HEAD],
            done: vec![1, 2, 3],
        };
        let again = Packed::unpack(packed.pack().unwrap());
        assert_eq!((again.version, again.done), (packed.version, packed.done));
    }

    /// How many blocks hold the turns `kept` has.
    fn blocks(kept: &Kept) -> usize {
        let mut blocks: Vec<u64> = (kept.first.0..kept.next.0)
            .map(|turn| turn >> BLOCK)
            .collect();
        blocks.dedup();
        blocks.len()
    }
}
