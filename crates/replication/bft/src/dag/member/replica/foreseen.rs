//! What a replica checked ahead of taking it in.

use std::collections::{BTreeSet, VecDeque};

use oleaph_consensus::NodeId;

use crate::dag::{BlockId, Message};

/// Messages whose signatures a replica checked before it takes them in.
///
/// They are as [`Replica::foresee`](super::Replica::foresee) was given
/// them, each with its sender, in the order they came. It says nothing of whether they are good: the
/// member asks for each signature again, and finds the good ones done.
#[derive(Debug)]
pub struct Foreseen(Vec<(NodeId, Message)>);

impl Foreseen {
    pub(super) const fn new(messages: Vec<(NodeId, Message)>) -> Self {
        Self(messages)
    }

    pub(super) fn into_messages(self) -> Vec<(NodeId, Message)> {
        self.0
    }
}

/// The whole blocks a replica checked ahead lately.
///
/// It holds the last [`Sighted::MOST`]. One forgotten, or one of the same name with another
/// signature, costs a check more under the hold or before it, no more.
#[derive(Debug, Default)]
pub(super) struct Sighted {
    ids: BTreeSet<BlockId>,
    /// The same, the first that came first.
    came: VecDeque<BlockId>,
}

impl Sighted {
    /// Enough for some bursts from each of a committee's members.
    const MOST: usize = 4096;

    /// Those of `named` that it holds.
    pub(super) fn among(&self, named: &BTreeSet<BlockId>) -> BTreeSet<BlockId> {
        named.intersection(&self.ids).copied().collect()
    }

    /// Holds `ids` too, and lets the oldest go for them.
    pub(super) fn add(&mut self, ids: BTreeSet<BlockId>) {
        for id in ids {
            if self.ids.insert(id) {
                self.came.push_back(id);
            }
        }
        let over = self.came.len().saturating_sub(Self::MOST);
        for id in self.came.drain(..over) {
            let _held = self.ids.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BTreeSet, BlockId, Sighted};

    fn ids(numbers: impl IntoIterator<Item = usize>) -> BTreeSet<BlockId> {
        let id = |number: usize| {
            let mut bytes = [0; 32];
            for (to, from) in bytes.iter_mut().zip(number.to_be_bytes()) {
                *to = from;
            }
            BlockId::new(bytes)
        };
        numbers.into_iter().map(id).collect()
    }

    #[test]
    fn the_last_blocks_sighted_are_known_and_older_ones_forgotten() {
        let mut sighted = Sighted::default();
        assert_eq!(sighted.among(&ids(0..3)), ids([]));
        sighted.add(ids(0..2));
        assert_eq!(sighted.among(&ids(1..3)), ids([1]), "of those asked for");
        sighted.add(ids(1..Sighted::MOST));
        assert_eq!(sighted.among(&ids([0])), ids([0]), "as many as it holds");
        sighted.add(ids([Sighted::MOST]));
        assert_eq!(sighted.among(&ids([0])), ids([]), "the first to come goes");
        let rest = ids(1..=Sighted::MOST);
        assert_eq!(sighted.among(&rest), rest);
    }
}
