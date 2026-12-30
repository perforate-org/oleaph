//! Which nodes of the graph of a whole a tract cut from it has copied, kept
//! in a memory of its own: with the two graphs, that is all a tract that is
//! written afresh is.
//!
//! ```text
//! turn u8 | 0 u8 * 3 | node u32 | count u32
//! at the next page: a bit for each node, set for one copied as it has many edges
//! ```
//!
//! `turn` is 0 while it looks for the nodes with many edges and 1 after, and
//! `node` the one it looks at next. A step changes the page of the first
//! line, and at most a page of the last for each node with many edges.

use std::collections::BTreeSet;

use lara_graph::NodeId;
use lara_graph::memory::{GrowFailed, Memory, PAGE_SIZE};

use crate::id::number;
use crate::partitions::sheet::Layer;

/// How far apart the parts of the memory begin at the least.
const PAGE: u64 = 4096;

/// How many bytes the first line has.
const HEAD: usize = 12;

/// The node looked at next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turn {
    /// Whether it has many edges.
    Many(u32),
    /// To be copied, if it was not as one that has many.
    Rest(u32),
}

/// Which nodes of the old graph were copied.
#[derive(Debug, Clone)]
pub(super) struct Reached<M> {
    /// The nodes there were at first, as the tract was cut: those after them
    /// have nothing to copy.
    count: u32,
    /// The nodes with many edges, which go first.
    many: BTreeSet<u32>,
    turn: Turn,
    /// All of it, as it is kept.
    kept: M,
}

impl<M: PartialEq> PartialEq for Reached<M> {
    fn eq(&self, other: &Self) -> bool {
        self.kept == other.kept
    }
}

/// How many bytes a bit for each of `count` nodes takes, in whole pages.
fn bits(count: u32) -> u64 {
    u64::from(count.div_ceil(u8::BITS)).next_multiple_of(PAGE)
}

/// How many growth units it takes for `count` nodes.
fn units(count: u32) -> u64 {
    PAGE.saturating_add(bits(count)).div_ceil(PAGE_SIZE)
}

impl<M: Memory> Reached<M> {
    /// None yet of the first `count` nodes.
    ///
    /// # Errors
    ///
    /// When its memory cannot grow to hold it.
    pub(super) fn begin(count: u32) -> Result<Self, GrowFailed>
    where
        M: Default,
    {
        let mut kept = M::default();
        let _: u64 = kept.grow(units(count))?;
        let mut reached = Self {
            count,
            many: BTreeSet::new(),
            turn: Turn::Many(0),
            kept,
        };
        reached.keep();
        Ok(reached)
    }

    /// Writes the first line.
    fn keep(&mut self) {
        let (turn, node) = match self.turn {
            Turn::Many(node) => (0, node),
            Turn::Rest(node) => (1, node),
        };
        let mut head = Vec::with_capacity(HEAD);
        head.extend_from_slice(&[turn, 0, 0, 0]);
        for number in [node, self.count] {
            head.extend_from_slice(&number.to_le_bytes());
        }
        self.kept.write(0, &head);
    }

    /// That which `kept` holds, if it holds one.
    pub(super) fn open(kept: M) -> Option<Self> {
        if kept.size() == 0 {
            return None;
        }
        let mut head = [0; HEAD];
        kept.read(0, &mut head);
        let ([turn, 0, 0, 0], numbers) = head.split_first_chunk::<4>()? else {
            return None;
        };
        let mut numbers = numbers.as_chunks::<4>().0.iter().copied();
        let mut number = || numbers.next().map(u32::from_le_bytes);
        let (node, count) = (number()?, number()?);
        let turn = match turn {
            0 => Turn::Many(node),
            1 => Turn::Rest(node),
            _ => return None,
        };
        if node > count || kept.size() != units(count) {
            return None;
        }
        let mut bytes = vec![0; usize::try_from(count.div_ceil(u8::BITS)).ok()?];
        kept.read(PAGE, &mut bytes);
        let set = |(at, byte): (u32, &u8)| (byte >> (at % u8::BITS)) & 1 == 1;
        let of = bytes.iter().flat_map(|byte| std::iter::repeat_n(byte, 8));
        let many = (0..count).zip(of).filter(|bit| set(*bit));
        let many = many.map(|(at, _)| at).collect();
        Some(Self {
            count,
            many,
            turn,
            kept,
        })
    }

    /// The memory it is kept in, if that is what `layer` is.
    pub(super) fn layer(&self, layer: Layer) -> Option<&M> {
        (layer == Layer::Reached).then_some(&self.kept)
    }

    /// How many nodes there were as the tract was cut.
    pub(super) const fn count(&self) -> u32 {
        self.count
    }

    /// The node looked at next; `None` once there is none.
    pub(super) const fn turn(&self) -> Option<Turn> {
        match self.turn {
            Turn::Rest(node) if node >= self.count => None,
            turn @ (Turn::Many(_) | Turn::Rest(_)) => Some(turn),
        }
    }

    /// Whether `node` was copied.
    pub(super) fn has(&self, node: NodeId) -> bool {
        let node = number(node);
        let turn = match self.turn {
            Turn::Many(_) => 0,
            Turn::Rest(turn) => turn,
        };
        node < turn || node >= self.count || self.is_many(node)
    }

    /// Whether `node` was copied as one that has many edges.
    pub(super) fn is_many(&self, node: u32) -> bool {
        self.many.contains(&node)
    }

    /// Has `node` be copied, as one that has many edges.
    pub(super) fn reach(&mut self, node: u32) {
        let _new: bool = self.many.insert(node);
        let at = PAGE.saturating_add(u64::from(node.div_euclid(u8::BITS)));
        let mut byte = [0];
        self.kept.read(at, &mut byte);
        let bit = 1_u8 << (node % u8::BITS);
        self.kept.write(at, &byte.map(|byte| byte | bit));
    }

    /// Goes on to the node after the one looked at.
    pub(super) fn pass(&mut self) {
        self.turn = match self.turn {
            Turn::Many(node) if node.saturating_add(1) < self.count => {
                Turn::Many(node.saturating_add(1))
            }
            Turn::Many(_) => Turn::Rest(0),
            Turn::Rest(node) => Turn::Rest(node.saturating_add(1)),
        };
        self.keep();
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::partitions::memory::SharedMemory;

    /// One of `count` nodes, with those of `many` copied and `passed` looked
    /// at.
    fn reached(count: u32, many: &[u32], passed: u32) -> Reached<SharedMemory> {
        let mut reached = Reached::begin(count).unwrap();
        for node in many {
            reached.reach(node.checked_rem(count).unwrap());
        }
        for _ in 0..passed {
            if reached.turn().is_some() {
                reached.pass();
            }
        }
        reached
    }

    proptest! {
        #[test]
        fn it_is_read_as_it_was_kept(
            count in prop_oneof![1..200_u32, 32_700..32_800_u32],
            many in proptest::collection::vec(any::<u32>(), 0..6),
            passed in 0..500_u32,
        ) {
            let was = reached(count, &many, passed);
            let is = Reached::open(was.kept.clone()).unwrap();
            prop_assert_eq!((is.count(), is.turn()), (count, was.turn()));
            prop_assert_eq!(&is.many, &was.many);
            for node in (0..count.saturating_add(70)).map(NodeId::new) {
                prop_assert_eq!(is.has(node), was.has(node), "{:?}", node);
            }
            prop_assert!(is == was);
        }
    }

    #[test]
    fn what_is_none_is_refused() {
        let kept = reached(100, &[7], 3).kept;
        assert!(Reached::open(kept.clone()).is_some());
        assert!(Reached::open(SharedMemory::default()).is_none(), "nothing");
        // Its turn, what is 0, its node, and how many there are.
        for (at, byte) in [(0, 2), (1, 1), (2, 1), (3, 1), (4, 101), (11, 1)] {
            let mut forged = kept.clone();
            forged.write(at, &[byte]);
            assert!(Reached::open(forged).is_none(), "{byte} at {at}");
        }
        let mut last = kept.clone();
        last.write(4, &[100]);
        assert!(Reached::open(last).is_some(), "one past the last is none");
        let mut longer = kept;
        assert!(longer.grow(1).is_ok());
        assert!(Reached::open(longer).is_none(), "longer");
    }

    #[test]
    fn each_node_is_looked_at_for_many_edges_and_then_again() {
        for (passed, turn) in [
            (0, Some(Turn::Many(0))),
            (1, Some(Turn::Many(1))),
            (2, Some(Turn::Rest(0))),
            (3, Some(Turn::Rest(1))),
            (4, None),
        ] {
            assert_eq!(reached(2, &[], passed).turn(), turn, "after {passed}");
        }
    }

    #[test]
    fn a_step_changes_a_page() {
        let mut half = reached(100_000, &[], 0);
        let was = half.kept.clone();
        half.pass();
        let changed = |now: &SharedMemory| now.unshared(&was).count();
        assert_eq!(changed(&half.kept), 1);
        half.reach(99_999);
        assert_eq!(changed(&half.kept), 2, "and one with the node");
    }

    #[test]
    fn two_that_got_as_far_are_the_same() {
        let [one, other] = [5, 6].map(|passed| reached(10, &[], passed));
        assert_eq!(one, one.clone());
        assert_ne!(one, other);
    }
}
