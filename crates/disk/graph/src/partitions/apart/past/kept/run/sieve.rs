//! A sieve that tells of most vertices that a run holds nothing of them, at the
//! cost of one look into memory: a Bloom filter whose bits for a vertex lie in
//! one word, as in Putze, Sanders and Singler, "Cache-, Hash- and
//! Space-Efficient Bloom Filters" (2007).

use std::ops::BitOr as _;

use crate::id::GlobalVertexId;

/// How many vertices share a word: about eight bits are there for each.
const SHARE: usize = 8;

/// Vertices, and a few that only seem to be among them.
#[derive(Debug)]
pub(super) struct Sieve(Vec<u64>);

impl Sieve {
    /// One with room for `count` vertices, which holds none yet.
    pub(super) fn of(count: usize) -> Self {
        Self(vec![0; count.div_ceil(SHARE)])
    }

    /// Adds `vertex`.
    pub(super) fn add(&mut self, vertex: GlobalVertexId) {
        let (word, bits) = self.place(vertex);
        if let Some(word) = self.0.get_mut(word) {
            *word |= bits;
        }
    }

    /// Whether `vertex` may be one it holds; it is none if not.
    pub(super) fn may_hold(&self, vertex: GlobalVertexId) -> bool {
        let (word, bits) = self.place(vertex);
        self.0.get(word).is_some_and(|word| word & bits == bits)
    }

    /// The bytes it takes.
    pub(super) const fn size(&self) -> usize {
        size_of_val(self.0.as_slice())
    }

    /// The word that tells of `vertex`, and its bits there.
    fn place(&self, vertex: GlobalVertexId) -> (usize, u64) {
        // Ids that are close come out far apart: the first product carries what
        // tells them apart upwards, and the second, once turned, everywhere.
        let mixed = vertex.to_bits().wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mixed = mixed.swap_bytes().wrapping_mul(0x94d0_49bb_1331_11eb);
        let words = u64::try_from(self.0.len()).unwrap_or(0);
        let word = (mixed >> 32).wrapping_mul(words) >> 32;
        let [one, two, three, ..] = mixed.to_le_bytes();
        let bit = |byte: u8| 1_u64 << (byte & 63);
        let bits = [one, two, three].map(bit).into_iter().fold(0, u64::bitor);
        (usize::try_from(word).unwrap_or(usize::MAX), bits)
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;

    use super::*;
    use crate::id::Vgp;

    #[test]
    fn it_holds_what_was_added_and_little_else() {
        let vertex = |node: u32| GlobalVertexId::new(Vgp::new(node % 7), NodeId::from(node));
        let mut sieve = Sieve::of(8000);
        assert_eq!(sieve.size(), 8000);
        assert!(!sieve.may_hold(vertex(0)), "nothing yet");
        (0..8000).map(vertex).for_each(|vertex| sieve.add(vertex));
        assert!((0..8000).all(|node| sieve.may_hold(vertex(node))));
        let seeming = (8000..16_000).filter(|node| sieve.may_hold(vertex(*node)));
        let seeming = seeming.count();
        assert!(seeming < 8000 >> 4, "{seeming}");
    }
}
